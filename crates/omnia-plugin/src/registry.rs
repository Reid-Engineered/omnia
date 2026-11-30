//! Deterministic plugin discovery, scope shadowing, host API version checks, and lifecycle state
//! machine (`EK11`, `EK12`, `ED7`, `ED8`, `ED12`, `ED13`, `EINV8`, `EINV9`, `ETC-consent-gate`,
//! `ETC-sidecar-trust`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::archive::{LoadOptions, MANIFEST_PATH, PluginSource, PluginSourceKind, Sha256Digest};
use crate::error::PluginError;
use crate::manifest::{HOST_API_VERSION, PluginId, PluginLevel, PluginManifest};
use crate::trust::{
    ConsentApproval, ConsentRequest, PluginDirs, StagedSidecar, TrustScope, TrustStore,
    current_host_target, is_symlink_or_reparse, normalize_workspace_key, validate_target_triple,
};

/// Maximum number of plugin candidates allowed in a single discovery container directory (`EINV9`).
pub const MAX_DISCOVERY_ENTRIES: usize = 1_024;

/// Hard upper bound on total raw directory entries scanned in a single discovery container
/// directory before refusing it deterministically.
const MAX_RAW_DISCOVERY_SCAN: usize = 65_536;

/// Discovery scope of a plugin (`EK11`, `ED8`, `ED12`).
///
/// Cross-scope shadowing precedence increases in declaration order:
/// `UserGlobal < Workspace < DevDir`:
/// - `Workspace` shadows `UserGlobal` for that workspace (`ED8`, `ED12`).
/// - `DevDir` (explicitly listed in `prefs.ron` `plugin_dev_dirs`, `EK11`) shadows both
///   `UserGlobal` and `Workspace` for local plugin development.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PluginScope {
    /// Per-user global directory (`<config_dir>/plugins/`).
    UserGlobal,
    /// Workspace-local directory (`<workspace>/.omnia/plugins/`).
    Workspace,
    /// Explicitly configured local developer folder (`plugin_dev_dirs`).
    DevDir,
}

impl PluginScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UserGlobal => "user_global",
            Self::Workspace => "workspace",
            Self::DevDir => "dev_dir",
        }
    }
}

impl fmt::Display for PluginScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Configuration for deterministic plugin discovery (`EK11`, `EK12`, `ED8`, `ED12`, `ED13`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveryConfig {
    /// Optional user-global plugins directory (`<config_dir>/plugins/`).
    pub user_plugins_dir: Option<PathBuf>,
    /// Optional workspace root whose `<workspace>/.omnia/plugins/` directory is scanned.
    pub workspace_root: Option<PathBuf>,
    /// Explicitly configured developer plugin folders or container directories
    /// (`plugin_dev_dirs`). Input order never affects discovery results (`EINV9`).
    pub dev_dirs: Vec<PathBuf>,
    /// Host WIT/IPC API version `(major, minor, patch)` enforced via `EK12`.
    pub host_api_version: (u32, u32, u32),
    /// Current host `<os>-<arch>` target used for Level 2 sidecar target & SHA-256 verification.
    pub host_target: String,
    /// Archive limits and manifest validation options (`EK2`, `EK3`).
    pub load_options: LoadOptions,
    /// Safe mode (`--safe-mode`, `ED13`): keeps all discovered plugins disabled.
    pub safe_mode: bool,
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self {
            user_plugins_dir: None,
            workspace_root: None,
            dev_dirs: Vec::new(),
            host_api_version: HOST_API_VERSION,
            host_target: current_host_target(),
            load_options: LoadOptions::default(),
            safe_mode: false,
        }
    }
}

impl DiscoveryConfig {
    /// Builds a `DiscoveryConfig` wired to `dirs.user_plugins_dir()`.
    pub fn from_dirs(dirs: &PluginDirs) -> Self {
        Self {
            user_plugins_dir: Some(dirs.user_plugins_dir()),
            ..Self::default()
        }
    }

    pub fn with_user_plugins_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.user_plugins_dir = Some(dir.into());
        self
    }

    pub fn with_workspace_root(mut self, workspace_root: impl Into<PathBuf>) -> Self {
        self.workspace_root = Some(workspace_root.into());
        self
    }

    pub fn with_dev_dirs(mut self, dev_dirs: impl IntoIterator<Item = PathBuf>) -> Self {
        self.dev_dirs = dev_dirs.into_iter().collect();
        self
    }

    pub const fn with_host_api_version(mut self, version: (u32, u32, u32)) -> Self {
        self.host_api_version = version;
        self
    }

    pub fn with_host_target(mut self, target: impl Into<String>) -> Self {
        self.host_target = target.into();
        self
    }

    pub const fn with_load_options(mut self, options: LoadOptions) -> Self {
        self.load_options = options;
        self
    }

    pub const fn with_safe_mode(mut self, safe_mode: bool) -> Self {
        self.safe_mode = safe_mode;
        self
    }
}

/// Lifecycle state of a discovered plugin (`ED7`, `ED12`, `ED13`, `EK12`, `EINV8`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginState {
    /// Container and manifest validated prior to trust/policy evaluation.
    Discovered,
    /// Workspace-local plugin whose workspace is not explicitly trusted (`ED7`, `EINV8`).
    UntrustedWorkspace,
    /// Waiting for user consent (initial enable, capability/net-host/memory/level upgrade, or
    /// Level 2 native executable trust / changed binary-tree SHA-256) (`ED7`, `EINV8`).
    PendingConsent(Box<ConsentRequest>),
    /// Validated, API-compatible, trusted/consented, and ready to activate (`Enabled`).
    Ready,
    /// Running / mounted in the active host runtime.
    Active,
    /// Explicitly disabled by the user in `TrustStore` or by `--safe-mode` (`ED13`).
    Disabled,
    /// Quarantined after a runtime fault (trap, OOM, timeout, or sidecar crash, `ED13`).
    Faulted { reason: String },
    /// Refused due to incompatible host API version (`EK12`) or missing host sidecar target.
    Incompatible { reason: String },
    /// Refused due to missing declared layout files or duplicate `plugin_id` in the same scope
    /// (`ED12`).
    Failed { reason: String },
}

impl PluginState {
    /// Returns `true` only when the plugin is allowed to execute or remain mounted (`Ready` or
    /// `Active`). Never returns `true` for `UntrustedWorkspace` or `PendingConsent` (`EINV8`).
    pub const fn is_runnable(&self) -> bool {
        matches!(self, Self::Ready | Self::Active)
    }

    pub const fn is_active(&self) -> bool {
        matches!(self, Self::Active)
    }

    pub const fn is_pending_consent(&self) -> bool {
        matches!(self, Self::PendingConsent(_))
    }

    pub const fn is_untrusted_workspace(&self) -> bool {
        matches!(self, Self::UntrustedWorkspace)
    }

    pub const fn label(&self) -> &'static str {
        match self {
            Self::Discovered => "discovered",
            Self::UntrustedWorkspace => "untrusted_workspace",
            Self::PendingConsent(_) => "pending_consent",
            Self::Ready => "ready",
            Self::Active => "active",
            Self::Disabled => "disabled",
            Self::Faulted { .. } => "faulted",
            Self::Incompatible { .. } => "incompatible",
            Self::Failed { .. } => "failed",
        }
    }
}

/// Lower-precedence plugin shadowed by a winning scope (`ED8`, `ED12`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowedPlugin {
    pub scope: PluginScope,
    pub path: PathBuf,
    pub source_kind: PluginSourceKind,
    pub version: String,
    pub tree_digest: Sha256Digest,
}

/// Non-fatal diagnostic recorded during discovery (for example corrupt archives, symlinks,
/// invalid manifests, or duplicate `plugin_id`s in the same scope).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DiscoveryDiagnostic {
    pub scope: PluginScope,
    pub path: PathBuf,
    pub plugin_id: Option<PluginId>,
    pub message: String,
}

/// Indexed plugin record in [`PluginHost`], stored in deterministic lexicographical `PluginId`
/// order (`ED12`, `EINV9`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginRecord {
    pub id: PluginId,
    pub manifest: PluginManifest,
    pub scope: PluginScope,
    pub trust_scope: TrustScope,
    pub path: PathBuf,
    pub source_kind: PluginSourceKind,
    pub tree_digest: Sha256Digest,
    pub archive_digest: Option<Sha256Digest>,
    pub sidecar_digest: Option<Sha256Digest>,
    pub state: PluginState,
    pub shadowed: Vec<ShadowedPlugin>,
}

impl PluginRecord {
    /// Returns `true` when this plugin overrides a lower-precedence copy (`ED8`).
    pub fn is_shadowing(&self) -> bool {
        !self.shadowed.is_empty()
    }
}

/// Internal candidate evaluated during one discovery pass before lifecycle policy assignment.
struct LoadedCandidate {
    scope: PluginScope,
    trust_scope: TrustScope,
    path: PathBuf,
    source_kind: PluginSourceKind,
    manifest: PluginManifest,
    tree_digest: Sha256Digest,
    archive_digest: Option<Sha256Digest>,
    sidecar_digest: Option<Sha256Digest>,
    failure: Option<String>,
    incompatible: Option<String>,
}

/// Lifecycle state carried across [`PluginHost::rediscover`] when a plugin's scope, path, and
/// canonical digests are unchanged (`ED13`).
enum PriorState {
    Active,
    Faulted(String),
}

struct PriorLifecycle {
    scope: PluginScope,
    path: PathBuf,
    tree_digest: Sha256Digest,
    archive_digest: Option<Sha256Digest>,
    state: PriorState,
}

/// Core GPUI-free plugin discovery and lifecycle registry (`EK11`, `EK12`, `ED7`, `ED8`, `ED12`,
/// `ED13`, `EINV8`, `EINV9`).
#[derive(Clone, Debug)]
pub struct PluginHost {
    config: DiscoveryConfig,
    workspace_key: Option<String>,
    trust_store: TrustStore,
    plugins: BTreeMap<PluginId, PluginRecord>,
    diagnostics: Vec<DiscoveryDiagnostic>,
}

impl PluginHost {
    /// Runs deterministic plugin discovery across user-global, workspace-local, and dev dirs,
    /// resolving cross-scope shadowing, `EK12` host API compatibility, workspace trust, and
    /// `TrustStore` consent states.
    pub fn discover(config: DiscoveryConfig, trust_store: TrustStore) -> Result<Self, PluginError> {
        validate_target_triple(&config.host_target)?;
        let workspace_key = match &config.workspace_root {
            Some(ws) => Some(normalize_workspace_key(ws)?),
            None => None,
        };
        let mut host = Self {
            config,
            workspace_key,
            trust_store,
            plugins: BTreeMap::new(),
            diagnostics: Vec::new(),
        };
        host.run_discovery(None)?;
        Ok(host)
    }

    /// Re-scans all configured discovery directories against the current [`TrustStore`].
    ///
    /// Preserves `Active` and `Faulted` quarantine states (`ED13`) when a plugin remains at the
    /// exact same scope, path, and canonical `tree_digest` / `archive_digest` (and `Ready`
    /// eligibility). Any manifest upgrade, permission change, or binary modification immediately
    /// re-evaluates the plugin from scratch (dropping `Active` into `PendingConsent`,
    /// `Incompatible`, `Disabled`, or `Failed` as required, `EINV8`, `ETC-consent-gate`).
    pub fn rediscover(&mut self) -> Result<(), PluginError> {
        let prior: BTreeMap<PluginId, PriorLifecycle> = self
            .plugins
            .iter()
            .filter_map(|(id, record)| {
                let state = match &record.state {
                    PluginState::Active => PriorState::Active,
                    PluginState::Faulted { reason } => PriorState::Faulted(reason.clone()),
                    _ => return None,
                };
                Some((
                    id.clone(),
                    PriorLifecycle {
                        scope: record.scope,
                        path: record.path.clone(),
                        tree_digest: record.tree_digest,
                        archive_digest: record.archive_digest,
                        state,
                    },
                ))
            })
            .collect();
        self.run_discovery(Some(&prior))
    }

    /// Returns all discovered plugins in strict lexicographical `PluginId` order (`ED12`, `EINV9`).
    pub fn plugins(&self) -> impl Iterator<Item = &PluginRecord> {
        self.plugins.values()
    }

    /// Returns all discovered plugin records as an ordered slice-like `Vec` in lexicographical
    /// `PluginId` order (`EINV9`).
    pub fn records(&self) -> Vec<&PluginRecord> {
        self.plugins.values().collect()
    }

    /// Returns all discovered `PluginId`s in strict lexicographical order (`ED12`, `EINV9`).
    pub fn plugin_ids(&self) -> Vec<PluginId> {
        self.plugins.keys().cloned().collect()
    }

    /// Looks up one plugin record by `id`.
    pub fn get(&self, id: &PluginId) -> Option<&PluginRecord> {
        self.plugins.get(id)
    }

    /// Returns all plugins currently in a runnable state (`Ready` or `Active`) in strict
    /// lexicographical `PluginId` order.
    pub fn runnable_plugins(&self) -> impl Iterator<Item = &PluginRecord> {
        self.plugins
            .values()
            .filter(|record| record.state.is_runnable())
    }

    /// Returns deterministic discovery diagnostics (sorted by scope, path, plugin id, message).
    pub fn diagnostics(&self) -> &[DiscoveryDiagnostic] {
        &self.diagnostics
    }

    pub fn config(&self) -> &DiscoveryConfig {
        &self.config
    }

    pub fn workspace_key(&self) -> Option<&str> {
        self.workspace_key.as_deref()
    }

    pub fn trust_store(&self) -> &TrustStore {
        &self.trust_store
    }

    pub fn trust_store_mut(&mut self) -> &mut TrustStore {
        &mut self.trust_store
    }

    /// Re-evaluates lifecycle states of all discovered plugins against the current [`TrustStore`].
    pub fn reconcile(&mut self) {
        let host_target = self.config.host_target.clone();
        let safe_mode = self.config.safe_mode;
        for record in self.plugins.values_mut() {
            if matches!(
                record.state,
                PluginState::Failed { .. }
                    | PluginState::Incompatible { .. }
                    | PluginState::Faulted { .. }
            ) {
                continue;
            }
            let was_active = record.state.is_active();
            let next = evaluate_policy_state(
                &self.trust_store,
                &record.trust_scope,
                &record.manifest,
                &host_target,
                record.sidecar_digest,
                safe_mode,
            );
            record.state = match (was_active, next) {
                (true, PluginState::Ready) => PluginState::Active,
                (_, other) => other,
            };
        }
    }

    /// Explicitly trusts the configured workspace (`ED7`) and reconciles workspace plugins.
    ///
    /// Note that trusting a workspace unlocks Level 0 bundles in that workspace and moves
    /// Level 1/2 workspace plugins from `UntrustedWorkspace` to `PendingConsent` — it NEVER
    /// silently grants unconsented Level 1/2 capabilities (`EINV8`).
    pub fn trust_workspace(&mut self) -> Result<(), PluginError> {
        let key = self
            .workspace_key
            .clone()
            .ok_or_else(|| PluginError::InvalidField {
                field: "workspace_root".into(),
                reason: "no workspace is configured on this PluginHost".into(),
            })?;
        self.trust_store.trust_workspace_key(key);
        self.reconcile();
        Ok(())
    }

    /// Revokes trust for the configured workspace (`ED7`), immediately demoting all workspace
    /// plugins back to `UntrustedWorkspace`.
    pub fn revoke_workspace(&mut self) -> Result<(), PluginError> {
        let key = self
            .workspace_key
            .clone()
            .ok_or_else(|| PluginError::InvalidField {
                field: "workspace_root".into(),
                reason: "no workspace is configured on this PluginHost".into(),
            })?;
        self.trust_store.revoke_workspace_key(&key);
        self.reconcile();
        Ok(())
    }

    /// Records explicit user consent for `id` in `TrustStore` and reconciles its lifecycle state
    /// (`ED7`, `EINV8`, `ETC-consent-gate`).
    ///
    /// For Level 2 sidecars, re-opens the plugin source on disk and verifies the live
    /// `bin/<host_target>/` directory-tree SHA-256 matches `approval.sidecar_pin` before pinning.
    pub fn grant_consent(
        &mut self,
        id: &PluginId,
        approval: ConsentApproval,
    ) -> Result<(), PluginError> {
        let (trust_scope, manifest, path, state) = {
            let record = self
                .plugins
                .get(id)
                .ok_or_else(|| PluginError::PluginNotFound(id.to_string()))?;
            (
                record.trust_scope.clone(),
                record.manifest.clone(),
                record.path.clone(),
                record.state.clone(),
            )
        };

        match state {
            PluginState::Incompatible { reason } => {
                return Err(PluginError::InvalidLifecycleTransition {
                    plugin_id: id.to_string(),
                    state: format!("incompatible ({reason})"),
                    action: "grant consent for",
                });
            }
            PluginState::Failed { reason } => {
                return Err(PluginError::InvalidLifecycleTransition {
                    plugin_id: id.to_string(),
                    state: format!("failed ({reason})"),
                    action: "grant consent for",
                });
            }
            PluginState::UntrustedWorkspace => {
                let workspace = match &trust_scope {
                    TrustScope::Workspace(ws) => ws.clone(),
                    _ => String::new(),
                };
                return Err(PluginError::UntrustedWorkspace {
                    plugin_id: id.to_string(),
                    workspace,
                });
            }
            _ => {}
        }

        let live_source = PluginSource::open_with_options(&path, self.config.load_options)?;
        if live_source.manifest() != &manifest {
            return Err(PluginError::ConsentRequired {
                plugin_id: id.to_string(),
                reason: "plugin manifest changed on disk since discovery; rediscover and re-review permissions before approving".into(),
            });
        }
        let live_sidecar = if manifest.level == PluginLevel::Sidecar {
            let prefix = format!("bin/{}", self.config.host_target);
            let digest = live_source.subtree_digest(&prefix)?;
            Some((self.config.host_target.as_str(), digest))
        } else {
            None
        };

        self.trust_store
            .record_consent(&trust_scope, &manifest, approval, live_sidecar)?;

        if let Some((_, digest)) = live_sidecar
            && let Some(record) = self.plugins.get_mut(id)
        {
            record.sidecar_digest = Some(digest);
        }
        self.reconcile();
        Ok(())
    }

    /// Enables a previously disabled plugin if its workspace trust and capability/sidecar consent
    /// are already satisfied; never silently grants unconsented capabilities (`EINV8`).
    pub fn enable(&mut self, id: &PluginId) -> Result<(), PluginError> {
        if self.config.safe_mode {
            return Err(PluginError::InvalidLifecycleTransition {
                plugin_id: id.to_string(),
                state: "safe_mode".into(),
                action: "enable",
            });
        }
        let (trust_scope, manifest, sidecar_digest, state) = {
            let record = self
                .plugins
                .get(id)
                .ok_or_else(|| PluginError::PluginNotFound(id.to_string()))?;
            (
                record.trust_scope.clone(),
                record.manifest.clone(),
                record.sidecar_digest,
                record.state.clone(),
            )
        };

        match state {
            PluginState::Incompatible { .. }
            | PluginState::Failed { .. }
            | PluginState::Faulted { .. } => {
                return Err(PluginError::InvalidLifecycleTransition {
                    plugin_id: id.to_string(),
                    state: state.label().into(),
                    action: "enable",
                });
            }
            PluginState::UntrustedWorkspace => {
                let workspace = match &trust_scope {
                    TrustScope::Workspace(ws) => ws.clone(),
                    _ => String::new(),
                };
                return Err(PluginError::UntrustedWorkspace {
                    plugin_id: id.to_string(),
                    workspace,
                });
            }
            PluginState::Ready | PluginState::Active => return Ok(()),
            PluginState::Discovered | PluginState::PendingConsent(_) | PluginState::Disabled => {}
        }

        let target =
            (manifest.level == PluginLevel::Sidecar).then_some(self.config.host_target.as_str());
        match self
            .trust_store
            .evaluate_consent(&trust_scope, &manifest, target, sidecar_digest)?
        {
            Some(request) => {
                let reason = request.summary();
                if let Some(record) = self.plugins.get_mut(id) {
                    record.state = PluginState::PendingConsent(Box::new(request));
                }
                Err(PluginError::ConsentRequired {
                    plugin_id: id.to_string(),
                    reason,
                })
            }
            None => {
                self.trust_store
                    .set_enabled(&trust_scope, id, manifest.level, true);
                if let Some(record) = self.plugins.get_mut(id) {
                    record.state = PluginState::Ready;
                }
                Ok(())
            }
        }
    }

    /// Disables `id` in `TrustStore` and transitions it to `Disabled`.
    pub fn disable(&mut self, id: &PluginId) -> Result<(), PluginError> {
        let record = self
            .plugins
            .get_mut(id)
            .ok_or_else(|| PluginError::PluginNotFound(id.to_string()))?;
        self.trust_store
            .set_enabled(&record.trust_scope, id, record.manifest.level, false);
        if !matches!(
            record.state,
            PluginState::Incompatible { .. } | PluginState::Failed { .. }
        ) {
            record.state = PluginState::Disabled;
        }
        Ok(())
    }

    /// Transitions a `Ready` plugin into `Active` after re-verifying trust and consent (`EINV8`).
    pub fn activate(&mut self, id: &PluginId) -> Result<(), PluginError> {
        if self.config.safe_mode {
            return Err(PluginError::InvalidLifecycleTransition {
                plugin_id: id.to_string(),
                state: "safe_mode".into(),
                action: "activate",
            });
        }
        let record = self
            .plugins
            .get(id)
            .ok_or_else(|| PluginError::PluginNotFound(id.to_string()))?;

        match &record.state {
            PluginState::Active => return Ok(()),
            PluginState::Ready => {}
            PluginState::UntrustedWorkspace => {
                let workspace = match &record.trust_scope {
                    TrustScope::Workspace(ws) => ws.clone(),
                    _ => String::new(),
                };
                return Err(PluginError::UntrustedWorkspace {
                    plugin_id: id.to_string(),
                    workspace,
                });
            }
            PluginState::PendingConsent(req) => {
                return Err(PluginError::ConsentRequired {
                    plugin_id: id.to_string(),
                    reason: req.summary(),
                });
            }
            other => {
                return Err(PluginError::InvalidLifecycleTransition {
                    plugin_id: id.to_string(),
                    state: other.label().into(),
                    action: "activate",
                });
            }
        }

        let target = (record.manifest.level == PluginLevel::Sidecar)
            .then_some(self.config.host_target.as_str());
        if let Some(req) = self.trust_store.evaluate_consent(
            &record.trust_scope,
            &record.manifest,
            target,
            record.sidecar_digest,
        )? {
            let reason = req.summary();
            if let Some(rec) = self.plugins.get_mut(id) {
                rec.state = PluginState::PendingConsent(Box::new(req));
            }
            return Err(PluginError::ConsentRequired {
                plugin_id: id.to_string(),
                reason,
            });
        }

        if let Some(rec) = self.plugins.get_mut(id) {
            rec.state = PluginState::Active;
        }
        Ok(())
    }

    /// Transitions an `Active` plugin back to `Ready`.
    pub fn deactivate(&mut self, id: &PluginId) -> Result<(), PluginError> {
        let record = self
            .plugins
            .get_mut(id)
            .ok_or_else(|| PluginError::PluginNotFound(id.to_string()))?;
        if !record.state.is_active() {
            return Err(PluginError::InvalidLifecycleTransition {
                plugin_id: id.to_string(),
                state: record.state.label().into(),
                action: "deactivate",
            });
        }
        record.state = PluginState::Ready;
        Ok(())
    }

    /// Quarantines a plugin into `Faulted` after a runtime trap, OOM, timeout, or sidecar crash
    /// (`ED13`). Faulted plugins never restart automatically; callers must invoke
    /// [`Self::reload_faulted`] explicitly.
    pub fn mark_faulted(
        &mut self,
        id: &PluginId,
        reason: impl Into<String>,
    ) -> Result<(), PluginError> {
        let record = self
            .plugins
            .get_mut(id)
            .ok_or_else(|| PluginError::PluginNotFound(id.to_string()))?;
        record.state = PluginState::Faulted {
            reason: reason.into(),
        };
        Ok(())
    }

    /// Explicit user reload of a quarantined `Faulted` plugin (`ED13`), re-evaluating current
    /// trust and consent policy before returning to `Ready` (or `PendingConsent` /
    /// `UntrustedWorkspace` / `Disabled`).
    pub fn reload_faulted(&mut self, id: &PluginId) -> Result<(), PluginError> {
        let record = self
            .plugins
            .get_mut(id)
            .ok_or_else(|| PluginError::PluginNotFound(id.to_string()))?;
        if !matches!(record.state, PluginState::Faulted { .. }) {
            return Err(PluginError::InvalidLifecycleTransition {
                plugin_id: id.to_string(),
                state: record.state.label().into(),
                action: "reload",
            });
        }
        record.state = evaluate_policy_state(
            &self.trust_store,
            &record.trust_scope,
            &record.manifest,
            &self.config.host_target,
            record.sidecar_digest,
            self.config.safe_mode,
        );
        Ok(())
    }

    /// Verifies and stages a trusted Level 2 sidecar plugin's `bin/<host_target>/` tree into the
    /// immutable cache `<cache_dir>/omnia/trusted-bin/<sha256>/` (`ED7`, `EINV8`,
    /// `ETC-sidecar-trust`).
    ///
    /// Always re-opens the plugin source on disk so any post-discovery modification to the binary
    /// or bundled libraries is caught immediately with [`PluginError::HashMismatch`] before
    /// staging or returning an executable path.
    pub fn stage_sidecar(
        &self,
        id: &PluginId,
        cache_dir: &Path,
    ) -> Result<StagedSidecar, PluginError> {
        let record = self
            .plugins
            .get(id)
            .ok_or_else(|| PluginError::PluginNotFound(id.to_string()))?;

        match &record.state {
            PluginState::Incompatible { .. }
            | PluginState::Failed { .. }
            | PluginState::Faulted { .. } => {
                return Err(PluginError::InvalidLifecycleTransition {
                    plugin_id: id.to_string(),
                    state: record.state.label().into(),
                    action: "stage sidecar for",
                });
            }
            PluginState::Disabled => {
                return Err(PluginError::InvalidLifecycleTransition {
                    plugin_id: id.to_string(),
                    state: "disabled".into(),
                    action: "stage sidecar for",
                });
            }
            PluginState::UntrustedWorkspace => {
                let workspace = match &record.trust_scope {
                    TrustScope::Workspace(ws) => ws.clone(),
                    _ => String::new(),
                };
                return Err(PluginError::UntrustedWorkspace {
                    plugin_id: id.to_string(),
                    workspace,
                });
            }
            PluginState::Discovered
            | PluginState::PendingConsent(_)
            | PluginState::Ready
            | PluginState::Active => {}
        }

        let source = PluginSource::open_with_options(&record.path, self.config.load_options)?;
        if source.manifest().id != *id {
            return Err(PluginError::InvalidField {
                field: "id".into(),
                reason: format!(
                    "plugin at {:?} changed id from {:?} to {:?}",
                    record.path,
                    id,
                    source.manifest().id
                ),
            });
        }
        self.trust_store.stage_sidecar(
            &record.trust_scope,
            &source,
            &self.config.host_target,
            cache_dir,
        )
    }

    fn run_discovery(
        &mut self,
        prior: Option<&BTreeMap<PluginId, PriorLifecycle>>,
    ) -> Result<(), PluginError> {
        let mut diagnostics = Vec::new();
        let mut per_scope: BTreeMap<PluginScope, BTreeMap<PluginId, Vec<LoadedCandidate>>> =
            BTreeMap::new();

        // 1. User-global plugins directory (`EK11`).
        if let Some(user_dir) = &self.config.user_plugins_dir {
            let candidates =
                collect_container_candidates(PluginScope::UserGlobal, user_dir, &mut diagnostics);
            load_scope_candidates(
                PluginScope::UserGlobal,
                TrustScope::UserGlobal,
                candidates,
                &self.config,
                &mut per_scope,
                &mut diagnostics,
            );
        }

        // 2. Workspace-local plugins directory (`<workspace>/.omnia/plugins/`, `EK11`).
        if let (Some(ws_root), Some(ws_key)) = (&self.config.workspace_root, &self.workspace_key) {
            let candidates = collect_workspace_candidates(ws_root, &mut diagnostics);
            load_scope_candidates(
                PluginScope::Workspace,
                TrustScope::Workspace(ws_key.clone()),
                candidates,
                &self.config,
                &mut per_scope,
                &mut diagnostics,
            );
        }

        // 3. Dev link directories (`plugin_dev_dirs`, `EK11`).
        let dev_candidates = collect_dev_candidates(&self.config.dev_dirs, &mut diagnostics);
        load_scope_candidates(
            PluginScope::DevDir,
            TrustScope::DevDir,
            dev_candidates,
            &self.config,
            &mut per_scope,
            &mut diagnostics,
        );

        // 4. Resolve same-scope duplicate `plugin_id`s (`ED12`) deterministically.
        let mut resolved_by_scope: BTreeMap<PluginScope, BTreeMap<PluginId, LoadedCandidate>> =
            BTreeMap::new();
        let mut all_ids = BTreeSet::new();

        for (scope, id_map) in per_scope {
            let scope_resolved = resolved_by_scope.entry(scope).or_default();
            for (id, mut group) in id_map {
                all_ids.insert(id.clone());
                // Candidates are already loaded in sorted path order; sort once more defensively
                // by path string so tie-breaking is guaranteed independent of input order.
                group.sort_by_key(|a| path_sort_key(&a.path));
                if group.len() > 1 {
                    let paths: Vec<String> =
                        group.iter().map(|c| c.path.display().to_string()).collect();
                    let conflict = PluginError::DuplicatePluginInScope {
                        plugin_id: id.to_string(),
                        scope: scope.to_string(),
                        paths,
                    };
                    let msg = conflict.to_string();
                    for cand in &group {
                        diagnostics.push(DiscoveryDiagnostic {
                            scope,
                            path: cand.path.clone(),
                            plugin_id: Some(id.clone()),
                            message: msg.clone(),
                        });
                    }
                    let mut representative = group.into_iter().next().expect("non-empty group");
                    representative.failure = Some(msg);
                    scope_resolved.insert(id, representative);
                } else if let Some(single) = group.into_iter().next() {
                    scope_resolved.insert(id, single);
                }
            }
        }

        // 5. Cross-scope shadowing (`UserGlobal < Workspace < DevDir`, `ED8`, `ED12`) and
        //    lifecycle policy evaluation in strict lexicographical `PluginId` order (`EINV9`).
        let mut plugins = BTreeMap::new();
        for id in all_ids {
            let mut scope_matches: Vec<LoadedCandidate> = Vec::new();
            for scope in [
                PluginScope::UserGlobal,
                PluginScope::Workspace,
                PluginScope::DevDir,
            ] {
                if let Some(cand) = resolved_by_scope
                    .get_mut(&scope)
                    .and_then(|map| map.remove(&id))
                {
                    scope_matches.push(cand);
                }
            }
            let Some(winner) = scope_matches.pop() else {
                continue;
            };
            let shadowed: Vec<ShadowedPlugin> = scope_matches
                .into_iter()
                .map(|c| ShadowedPlugin {
                    scope: c.scope,
                    path: c.path,
                    source_kind: c.source_kind,
                    version: c.manifest.version,
                    tree_digest: c.tree_digest,
                })
                .collect();

            let mut state = if let Some(reason) = winner.failure {
                PluginState::Failed { reason }
            } else if let Some(reason) = winner.incompatible {
                PluginState::Incompatible { reason }
            } else {
                evaluate_policy_state(
                    &self.trust_store,
                    &winner.trust_scope,
                    &winner.manifest,
                    &self.config.host_target,
                    winner.sidecar_digest,
                    self.config.safe_mode,
                )
            };

            if state == PluginState::Ready
                && let Some(prev) = prior.and_then(|map| map.get(&id))
                && prev.scope == winner.scope
                && prev.path == winner.path
                && prev.tree_digest == winner.tree_digest
                && prev.archive_digest == winner.archive_digest
            {
                state = match &prev.state {
                    PriorState::Active => PluginState::Active,
                    PriorState::Faulted(reason) => PluginState::Faulted {
                        reason: reason.clone(),
                    },
                };
            }

            plugins.insert(
                id.clone(),
                PluginRecord {
                    id,
                    manifest: winner.manifest,
                    scope: winner.scope,
                    trust_scope: winner.trust_scope,
                    path: winner.path,
                    source_kind: winner.source_kind,
                    tree_digest: winner.tree_digest,
                    archive_digest: winner.archive_digest,
                    sidecar_digest: winner.sidecar_digest,
                    state,
                    shadowed,
                },
            );
        }

        diagnostics.sort();
        diagnostics.dedup();
        self.plugins = plugins;
        self.diagnostics = diagnostics;
        Ok(())
    }
}

fn evaluate_policy_state(
    trust_store: &TrustStore,
    trust_scope: &TrustScope,
    manifest: &PluginManifest,
    host_target: &str,
    sidecar_digest: Option<Sha256Digest>,
    safe_mode: bool,
) -> PluginState {
    if safe_mode {
        return PluginState::Disabled;
    }
    if let TrustScope::Workspace(ws) = trust_scope
        && !trust_store.is_workspace_trusted(ws)
    {
        return PluginState::UntrustedWorkspace;
    }
    if trust_store.is_explicitly_disabled(trust_scope, &manifest.id) {
        return PluginState::Disabled;
    }
    let target = (manifest.level == PluginLevel::Sidecar).then_some(host_target);
    match trust_store.evaluate_consent(trust_scope, manifest, target, sidecar_digest) {
        Ok(None) => PluginState::Ready,
        Ok(Some(request)) => PluginState::PendingConsent(Box::new(request)),
        Err(PluginError::UntrustedWorkspace { .. }) => PluginState::UntrustedWorkspace,
        Err(error) => PluginState::Failed {
            reason: error.to_string(),
        },
    }
}

fn load_scope_candidates(
    scope: PluginScope,
    trust_scope: TrustScope,
    candidates: Vec<PathBuf>,
    config: &DiscoveryConfig,
    per_scope: &mut BTreeMap<PluginScope, BTreeMap<PluginId, Vec<LoadedCandidate>>>,
    diagnostics: &mut Vec<DiscoveryDiagnostic>,
) {
    let (host_major, host_minor, host_patch) = config.host_api_version;
    let host_api_str = format!("{host_major}.{host_minor}.{host_patch}");

    for path in candidates {
        let source = match PluginSource::open_with_options(&path, config.load_options) {
            Ok(source) => source,
            Err(error) => {
                diagnostics.push(DiscoveryDiagnostic {
                    scope,
                    path,
                    plugin_id: None,
                    message: error.to_string(),
                });
                continue;
            }
        };
        let manifest = source.manifest().clone();
        let source_kind = source.kind();
        let tree_digest = match source.tree_digest() {
            Ok(digest) => digest,
            Err(error) => {
                diagnostics.push(DiscoveryDiagnostic {
                    scope,
                    path,
                    plugin_id: Some(manifest.id.clone()),
                    message: error.to_string(),
                });
                continue;
            }
        };
        let archive_digest = match source.archive_digest() {
            Ok(digest) => digest,
            Err(error) => {
                diagnostics.push(DiscoveryDiagnostic {
                    scope,
                    path,
                    plugin_id: Some(manifest.id.clone()),
                    message: error.to_string(),
                });
                continue;
            }
        };

        let mut failure = source.verify_layout().err().map(|err| err.to_string());
        let mut incompatible = None;
        let mut sidecar_digest = None;

        if failure.is_none() {
            // `EK12`: Host API version compatibility check.
            if !manifest.api.matches(host_major, host_minor, host_patch) {
                let err = PluginError::IncompatibleApi {
                    plugin_id: manifest.id.to_string(),
                    required: manifest.api.to_string(),
                    host: host_api_str.clone(),
                };
                let msg = err.to_string();
                diagnostics.push(DiscoveryDiagnostic {
                    scope,
                    path: path.clone(),
                    plugin_id: Some(manifest.id.clone()),
                    message: msg.clone(),
                });
                incompatible = Some(msg);
            } else if manifest.level == PluginLevel::Sidecar {
                if manifest
                    .sidecar_executable_path(&config.host_target)
                    .is_none()
                {
                    let available: Vec<&str> = manifest
                        .sidecar
                        .as_ref()
                        .map(|s| s.targets.keys().map(String::as_str).collect())
                        .unwrap_or_default();
                    let base = PluginError::UnsupportedTarget {
                        plugin_id: manifest.id.to_string(),
                        target: config.host_target.clone(),
                    };
                    let msg = format!("{base} (available targets: {})", available.join(", "));
                    diagnostics.push(DiscoveryDiagnostic {
                        scope,
                        path: path.clone(),
                        plugin_id: Some(manifest.id.clone()),
                        message: msg.clone(),
                    });
                    incompatible = Some(msg);
                } else {
                    let prefix = format!("bin/{}", config.host_target);
                    match source.subtree_digest(&prefix) {
                        Ok(digest) => sidecar_digest = Some(digest),
                        Err(error) => {
                            let msg = error.to_string();
                            diagnostics.push(DiscoveryDiagnostic {
                                scope,
                                path: path.clone(),
                                plugin_id: Some(manifest.id.clone()),
                                message: msg.clone(),
                            });
                            failure = Some(msg);
                        }
                    }
                }
            }
        } else if let Some(ref msg) = failure {
            diagnostics.push(DiscoveryDiagnostic {
                scope,
                path: path.clone(),
                plugin_id: Some(manifest.id.clone()),
                message: msg.clone(),
            });
        }

        per_scope
            .entry(scope)
            .or_default()
            .entry(manifest.id.clone())
            .or_default()
            .push(LoadedCandidate {
                scope,
                trust_scope: trust_scope.clone(),
                path,
                source_kind,
                manifest,
                tree_digest,
                archive_digest,
                sidecar_digest,
                failure,
                incompatible,
            });
    }
}

fn collect_workspace_candidates(
    workspace_root: &Path,
    diagnostics: &mut Vec<DiscoveryDiagnostic>,
) -> Vec<PathBuf> {
    let omnia_dir = workspace_root.join(".omnia");
    match fs::symlink_metadata(&omnia_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                diagnostics.push(DiscoveryDiagnostic {
                    scope: PluginScope::Workspace,
                    path: omnia_dir,
                    plugin_id: None,
                    message: PluginError::Link(".omnia".into()).to_string(),
                });
                return Vec::new();
            }
            if !meta.is_dir() {
                diagnostics.push(DiscoveryDiagnostic {
                    scope: PluginScope::Workspace,
                    path: omnia_dir,
                    plugin_id: None,
                    message: "workspace .omnia entry is not a directory".into(),
                });
                return Vec::new();
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(err) => {
            diagnostics.push(DiscoveryDiagnostic {
                scope: PluginScope::Workspace,
                path: omnia_dir,
                plugin_id: None,
                message: err.to_string(),
            });
            return Vec::new();
        }
    }
    let plugins_dir = PluginDirs::workspace_plugins_dir(workspace_root);
    collect_container_candidates(PluginScope::Workspace, &plugins_dir, diagnostics)
}

fn collect_dev_candidates(
    dev_dirs: &[PathBuf],
    diagnostics: &mut Vec<DiscoveryDiagnostic>,
) -> Vec<PathBuf> {
    // Lexically normalize `.` / `..`, sort, and deduplicate input paths (without following leaf
    // symlinks) so shuffled or aliased `dev_dirs` yield identical output (`EINV9`).
    let mut normalized: Vec<PathBuf> = dev_dirs
        .iter()
        .map(|p| lexically_normalize_path(p))
        .collect();
    normalized.sort_by_key(|a| path_sort_key(a));
    normalized.dedup_by(|a, b| path_sort_key(a) == path_sort_key(b));

    let mut candidates = Vec::new();
    for path in normalized {
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) => {
                diagnostics.push(DiscoveryDiagnostic {
                    scope: PluginScope::DevDir,
                    path,
                    plugin_id: None,
                    message: err.to_string(),
                });
                continue;
            }
        };
        if is_symlink_or_reparse(&meta) {
            diagnostics.push(DiscoveryDiagnostic {
                scope: PluginScope::DevDir,
                path: path.clone(),
                plugin_id: None,
                message: PluginError::Link(path.display().to_string()).to_string(),
            });
            continue;
        }
        if meta.is_file() {
            candidates.push(path);
            continue;
        }
        if meta.is_dir() {
            // If `plugin.toml` lives at the root of the dev dir, treat it as an unpacked plugin
            // folder directly (`EK11`); otherwise treat it as a container dir of dev plugins.
            let manifest_probe = path.join(MANIFEST_PATH);
            match fs::symlink_metadata(&manifest_probe) {
                Ok(_) => candidates.push(path),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    candidates.extend(collect_container_candidates(
                        PluginScope::DevDir,
                        &path,
                        diagnostics,
                    ));
                }
                Err(err) => {
                    diagnostics.push(DiscoveryDiagnostic {
                        scope: PluginScope::DevDir,
                        path,
                        plugin_id: None,
                        message: err.to_string(),
                    });
                }
            }
        }
    }

    candidates.sort_by_key(|a| path_sort_key(a));
    candidates.dedup_by(|a, b| path_sort_key(a) == path_sort_key(b));
    candidates
}

fn collect_container_candidates(
    scope: PluginScope,
    dir: &Path,
    diagnostics: &mut Vec<DiscoveryDiagnostic>,
) -> Vec<PathBuf> {
    let dir = lexically_normalize_path(dir);
    match fs::symlink_metadata(&dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                diagnostics.push(DiscoveryDiagnostic {
                    scope,
                    path: dir.clone(),
                    plugin_id: None,
                    message: PluginError::Link(dir.display().to_string()).to_string(),
                });
                return Vec::new();
            }
            if !meta.is_dir() {
                diagnostics.push(DiscoveryDiagnostic {
                    scope,
                    path: dir,
                    plugin_id: None,
                    message: "plugins directory path is not a directory".into(),
                });
                return Vec::new();
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(err) => {
            diagnostics.push(DiscoveryDiagnostic {
                scope,
                path: dir,
                plugin_id: None,
                message: err.to_string(),
            });
            return Vec::new();
        }
    }

    let read_dir = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(err) => {
            diagnostics.push(DiscoveryDiagnostic {
                scope,
                path: dir,
                plugin_id: None,
                message: err.to_string(),
            });
            return Vec::new();
        }
    };

    // Buffer per-entry diagnostics so that if the directory exceeds `MAX_DISCOVERY_ENTRIES` or
    // `MAX_RAW_DISCOVERY_SCAN`, the entire directory is refused deterministically without leaking
    // filesystem-enumeration-order-dependent partial results or diagnostics (`EINV9`).
    let mut entries = Vec::new();
    let mut dir_diagnostics = Vec::new();
    for (raw_seen, entry_res) in read_dir.enumerate() {
        if raw_seen >= MAX_RAW_DISCOVERY_SCAN {
            diagnostics.push(DiscoveryDiagnostic {
                scope,
                path: dir,
                plugin_id: None,
                message: PluginError::TooManyEntries {
                    limit: MAX_RAW_DISCOVERY_SCAN,
                }
                .to_string(),
            });
            return Vec::new();
        }
        let entry = match entry_res {
            Ok(entry) => entry,
            Err(err) => {
                dir_diagnostics.push(DiscoveryDiagnostic {
                    scope,
                    path: dir.clone(),
                    plugin_id: None,
                    message: err.to_string(),
                });
                continue;
            }
        };
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) => {
                dir_diagnostics.push(DiscoveryDiagnostic {
                    scope,
                    path,
                    plugin_id: None,
                    message: err.to_string(),
                });
                continue;
            }
        };
        // Count only actual plugin candidates (directories, `.oplugin` archives, and symlinks so
        // `PluginSource::open` rejects links cleanly); ignore unrelated regular files.
        let is_oplugin_file =
            meta.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("oplugin");
        if is_symlink_or_reparse(&meta) || meta.is_dir() || is_oplugin_file {
            if entries.len() >= MAX_DISCOVERY_ENTRIES {
                diagnostics.push(DiscoveryDiagnostic {
                    scope,
                    path: dir,
                    plugin_id: None,
                    message: PluginError::TooManyEntries {
                        limit: MAX_DISCOVERY_ENTRIES,
                    }
                    .to_string(),
                });
                return Vec::new();
            }
            entries.push(path);
        }
    }

    diagnostics.extend(dir_diagnostics);
    entries.sort_by_key(|a| path_sort_key(a));
    entries
}

fn lexically_normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;

    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

fn path_sort_key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
