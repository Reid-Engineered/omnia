//! Plugin trust store (`plugin-trust.ron`), capability consent state, upgrade re-consent
//! evaluation, and immutable content-addressed Level 2 sidecar binary staging (`EK4`, `EK11`,
//! `ED7`, `EINV8`, `EINV9`, `EQ4`, `ETC-consent-gate`, `ETC-sidecar-trust`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};

use crate::archive::{
    MAX_PATH_DEPTH, PluginSource, Sha256Digest, check_relative_path, hash_directory_tree,
};
use crate::error::PluginError;
use crate::manifest::{
    Capability, DEFAULT_WASM_MEMORY_MIB, MAX_WASM_MEMORY_MIB, PluginId, PluginLevel,
    PluginManifest, SignatureDecl,
};

/// Supported `plugin-trust.ron` schema version (`EK11`, `ED7`).
pub const TRUST_STORE_SCHEMA_VERSION: u32 = 1;

/// Canonical filename of the persisted trust store inside `<config_dir>` (`EK11`).
pub const TRUST_STORE_FILENAME: &str = "plugin-trust.ron";

/// Maximum allowed on-disk byte size for `plugin-trust.ron` before refusing to allocate (4 MiB).
pub const MAX_TRUST_STORE_BYTES: u64 = 4 * 1024 * 1024;

/// Mandatory plain-language warning surfaced before granting Level 2 native executable trust
/// (`ED7`, `EINV8`).
pub const NATIVE_EXEC_WARNING: &str = "This Level 2 sidecar plugin is a native executable that runs with your full OS user rights (not OS-sandboxed). Manifest capabilities restrict only Omnia Host IPC APIs. Approve only if you trust the publisher and verified binary tree SHA-256.";

const TREE_HASH_DOMAIN: &[u8] = b"omnia-plugin-tree-v1\0";
const MAX_HOSTNAME_BYTES: usize = 253;

/// Returns the canonical `<os>-<arch>` host target identifier used for Level 2 `bin/<os>-<arch>/`
/// sidecar lookup (for example `"linux-x86_64"` or `"windows-x86_64"`).
pub fn current_host_target() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Standard Omnia plugin directories mirroring `UD10` and `EK11`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginDirs {
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl PluginDirs {
    /// Creates a `PluginDirs` rooted at explicit configuration and cache directories.
    pub fn new(config_dir: impl Into<PathBuf>, cache_dir: impl Into<PathBuf>) -> Self {
        Self {
            config_dir: config_dir.into(),
            cache_dir: cache_dir.into(),
        }
    }

    /// Resolves per-user plugin directories from standard environment variables (`UD10`, `EK11`)
    /// without adding an external directory crate.
    ///
    /// - Windows: `%APPDATA%\Omnia` (`config_dir`) and `%LOCALAPPDATA%` (`cache_dir`)
    /// - Linux/Unix: `$XDG_CONFIG_HOME/omnia` (fallback `$HOME/.config/omnia`) and
    ///   `$XDG_CACHE_HOME` (fallback `$HOME/.cache`)
    pub fn from_env() -> Option<Self> {
        #[cfg(windows)]
        {
            let appdata = non_empty_env("APPDATA")?;
            let local_appdata = non_empty_env("LOCALAPPDATA")?;
            Some(Self {
                config_dir: PathBuf::from(appdata).join("Omnia"),
                cache_dir: PathBuf::from(local_appdata),
            })
        }
        #[cfg(not(windows))]
        {
            let config_base = match non_empty_env("XDG_CONFIG_HOME") {
                Some(dir) => PathBuf::from(dir),
                None => PathBuf::from(non_empty_env("HOME")?).join(".config"),
            };
            let cache_dir = match non_empty_env("XDG_CACHE_HOME") {
                Some(dir) => PathBuf::from(dir),
                None => PathBuf::from(non_empty_env("HOME")?).join(".cache"),
            };
            Some(Self {
                config_dir: config_base.join("omnia"),
                cache_dir,
            })
        }
    }

    /// User-global plugins directory (`<config_dir>/plugins/`, `EK11`).
    pub fn user_plugins_dir(&self) -> PathBuf {
        self.config_dir.join("plugins")
    }

    /// Persisted trust store file path (`<config_dir>/plugin-trust.ron`, `EK11`).
    pub fn trust_store_path(&self) -> PathBuf {
        self.config_dir.join(TRUST_STORE_FILENAME)
    }

    /// Root directory for immutable content-addressed Level 2 trusted binaries
    /// (`<cache_dir>/omnia/trusted-bin/`, `EK11`).
    pub fn trusted_bin_root(&self) -> PathBuf {
        trusted_bin_root(&self.cache_dir)
    }

    /// Content-addressed staging directory for one Level 2 `bin/<os>-<arch>/` digest
    /// (`<cache_dir>/omnia/trusted-bin/<sha256>/`, `EK11`).
    pub fn trusted_bin_dir(&self, digest: Sha256Digest) -> PathBuf {
        trusted_bin_dir(&self.cache_dir, digest)
    }

    /// Compiled Level 1 Wasm cache directory (`<cache_dir>/omnia/wasm-cache/`, `EK11`, `EQ1`).
    pub fn wasm_cache_dir(&self) -> PathBuf {
        self.cache_dir.join("omnia").join("wasm-cache")
    }

    /// Workspace-local plugins directory (`<workspace>/.omnia/plugins/`, `EK11`).
    pub fn workspace_plugins_dir(workspace_root: &Path) -> PathBuf {
        workspace_root.join(".omnia").join("plugins")
    }
}

/// Returns `<cache_dir>/omnia/trusted-bin/` (`EK11`).
pub fn trusted_bin_root(cache_dir: &Path) -> PathBuf {
    cache_dir.join("omnia").join("trusted-bin")
}

/// Returns `<cache_dir>/omnia/trusted-bin/<sha256>/` (`EK11`).
pub fn trusted_bin_dir(cache_dir: &Path, digest: Sha256Digest) -> PathBuf {
    trusted_bin_root(cache_dir).join(digest.to_hex())
}

/// Normalizes a workspace root path into a stable, canonical string key for `TrustStore`.
pub fn normalize_workspace_key(path: &Path) -> Result<String, PluginError> {
    let resolved = match fs::canonicalize(path) {
        Ok(canon) => canon,
        Err(err) if err.kind() == io::ErrorKind::NotFound => std::path::absolute(path)?,
        Err(err) => return Err(PluginError::Io(err)),
    };
    let text = resolved
        .to_str()
        .ok_or_else(|| PluginError::UnsafePath(resolved.display().to_string()))?;
    if text.contains('\0') {
        return Err(PluginError::UnsafePath(text.to_owned()));
    }
    Ok(clean_workspace_key_str(text))
}

fn clean_workspace_key_str(raw: &str) -> String {
    #[cfg(windows)]
    {
        // Strip the `\\?\` verbatim prefix only for standard drive paths (`\\?\C:\...`),
        // keeping UNC verbatim paths intact.
        let stripped = match raw.strip_prefix(r"\\?\") {
            Some(rest) if is_windows_drive_prefix(rest) => rest,
            _ => raw,
        };
        let mut s = stripped.to_owned();
        while s.len() > 3 && (s.ends_with('\\') || s.ends_with('/')) {
            s.pop();
        }
        s
    }
    #[cfg(not(windows))]
    {
        let mut s = raw.to_owned();
        while s.len() > 1 && s.ends_with('/') {
            s.pop();
        }
        s
    }
}

#[cfg(windows)]
fn is_windows_drive_prefix(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

#[cfg(windows)]
fn trim_trailing_windows_separators(wide: &mut Vec<u16>) {
    let is_sep = |u: u16| u == b'\\' as u16 || u == b'/' as u16;
    let is_ascii_alpha = |u: u16| {
        (b'A' as u16..=b'Z' as u16).contains(&u) || (b'a' as u16..=b'z' as u16).contains(&u)
    };
    let is_drive_root = |buf: &[u16]| -> bool {
        if buf.len() == 3 && is_ascii_alpha(buf[0]) && buf[1] == b':' as u16 && is_sep(buf[2]) {
            return true;
        }
        if buf.len() == 7
            && buf[0] == b'\\' as u16
            && buf[1] == b'\\' as u16
            && (buf[2] == b'?' as u16 || buf[2] == b'.' as u16)
            && buf[3] == b'\\' as u16
            && is_ascii_alpha(buf[4])
            && buf[5] == b':' as u16
            && is_sep(buf[6])
        {
            return true;
        }
        false
    };
    while wide.len() > 1 && wide.last().copied().is_some_and(is_sep) && !is_drive_root(wide) {
        wide.pop();
    }
}

/// Scope isolating trust grants so workspace-local plugins cannot inherit user-global consent
/// (`ED7`, `EINV8`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TrustScope {
    /// User-global install directory (`<config_dir>/plugins/`).
    UserGlobal,
    /// Explicitly configured local developer folder (`plugin_dev_dirs`).
    DevDir,
    /// Workspace-local install directory (`<workspace>/.omnia/plugins/`), keyed by normalized
    /// workspace path.
    Workspace(String),
}

impl TrustScope {
    /// Constructs a workspace scope by normalizing `workspace_root`.
    pub fn workspace(workspace_root: &Path) -> Result<Self, PluginError> {
        Ok(Self::Workspace(normalize_workspace_key(workspace_root)?))
    }
}

/// Optional publisher Ed25519 signature metadata stored in `plugin-trust.ron` (`EQ4`).
///
/// v1 mandates directory-tree SHA-256 pinning (`ED7`) and records optional Ed25519 signature
/// metadata without requiring a central signing authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedSignature {
    pub algorithm: String,
    pub key_id: String,
    pub value: String,
    pub verified: bool,
}

impl From<&SignatureDecl> for TrustedSignature {
    fn from(sig: &SignatureDecl) -> Self {
        Self {
            algorithm: sig.algorithm.clone(),
            key_id: sig.key_id.clone(),
            value: sig.value.clone(),
            verified: false,
        }
    }
}

/// Persisted trust, consent, and Level 2 hash-pin state for one plugin within one [`TrustScope`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginTrustRecord {
    /// Whether the plugin is enabled by the user.
    pub enabled: bool,
    /// Execution level for which consent was recorded.
    pub granted_level: PluginLevel,
    /// Whether explicit user consent was granted (required for Level 1 and Level 2, `ED7`).
    pub consent_granted: bool,
    /// Whether the user explicitly accepted the Level 2 "Trust Native Executable" warning (`ED7`).
    pub native_exec_trusted: bool,
    /// Capabilities explicitly granted to this plugin (`EK4`).
    #[serde(default, deserialize_with = "deserialize_unique_set")]
    pub granted_capabilities: BTreeSet<Capability>,
    /// HTTPS hostnames explicitly granted for `net.hosts` (`EK4`).
    #[serde(default, deserialize_with = "deserialize_unique_set")]
    pub granted_net_hosts: BTreeSet<String>,
    /// Approved Level 1 Wasm linear memory cap in MiB (`EK5`); `None` means the 64 MiB default.
    #[serde(default)]
    pub granted_memory_mib: Option<u32>,
    /// Pinned Level 2 `bin/<os>-<arch>/` directory-tree SHA-256 digests keyed by target (`ED7`).
    #[serde(default, deserialize_with = "deserialize_unique_map")]
    pub sidecar_pins: BTreeMap<String, Sha256Digest>,
    /// Optional publisher Ed25519 signature metadata slot (`EQ4`).
    #[serde(default)]
    pub signature: Option<TrustedSignature>,
}

/// Persisted workspace-level trust approval and workspace-scoped plugin grants (`ED7`, `EINV8`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceTrustRecord {
    /// Whether the user explicitly trusted this workspace to allow plugin enablement.
    pub trusted: bool,
    /// Per-plugin grants scoped strictly to this workspace.
    #[serde(default, deserialize_with = "deserialize_unique_map")]
    pub plugins: BTreeMap<PluginId, PluginTrustRecord>,
}

/// Specific reason(s) a plugin requires user consent or upgrade re-consent (`ED7`, `EINV8`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ConsentReason {
    /// First-time enablement of a Level 1 Wasm or Level 2 Sidecar plugin.
    InitialConsent,
    /// Plugin upgraded or changed its execution level (for example `Bundle` -> `Wasm` or
    /// `Wasm` -> `Sidecar`).
    LevelUpgrade,
    /// Plugin requested one or more capabilities not in its previously granted set.
    CapabilityUpgrade,
    /// Plugin requested one or more `net.hosts` entries not in its previously granted set.
    NetHostUpgrade,
    /// Level 1 Wasm plugin requested a higher linear memory limit than previously approved.
    MemoryLimitUpgrade,
    /// Level 2 sidecar requires explicit "Trust Native Executable" consent.
    NativeExecTrustRequired,
    /// Level 2 sidecar `bin/<os>-<arch>/` directory tree has no pinned SHA-256 yet.
    SidecarDigestUnpinned,
    /// Level 2 sidecar `bin/<os>-<arch>/` directory-tree SHA-256 changed from its pinned digest.
    SidecarDigestChanged,
}

impl fmt::Display for ConsentReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InitialConsent => f.write_str("initial capability consent required"),
            Self::LevelUpgrade => f.write_str("execution level changed"),
            Self::CapabilityUpgrade => f.write_str("new capabilities requested"),
            Self::NetHostUpgrade => f.write_str("new net.hosts allow-list entries requested"),
            Self::MemoryLimitUpgrade => f.write_str("higher Wasm linear memory limit requested"),
            Self::NativeExecTrustRequired => {
                f.write_str("explicit \"Trust Native Executable\" consent required")
            }
            Self::SidecarDigestUnpinned => f.write_str("sidecar binary tree SHA-256 is not pinned"),
            Self::SidecarDigestChanged => {
                f.write_str("sidecar binary tree SHA-256 changed from pinned digest")
            }
        }
    }
}

/// Structured consent prompt payload produced whenever a plugin requires initial consent or
/// upgrade re-consent (`ED7`, `EINV8`, `ETC-consent-gate`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsentRequest {
    pub plugin_id: PluginId,
    pub level: PluginLevel,
    pub reasons: BTreeSet<ConsentReason>,
    pub requested_capabilities: BTreeSet<Capability>,
    pub new_capabilities: BTreeSet<Capability>,
    pub requested_net_hosts: BTreeSet<String>,
    pub new_net_hosts: BTreeSet<String>,
    pub requested_memory_mib: Option<u32>,
    pub previous_level: Option<PluginLevel>,
    pub native_exec_warning: Option<&'static str>,
    pub sidecar_target: Option<String>,
    pub sidecar_digest: Option<Sha256Digest>,
    pub previous_sidecar_digest: Option<Sha256Digest>,
    pub signature: Option<SignatureDecl>,
}

impl ConsentRequest {
    /// Returns a concise, deterministic human-readable summary of why consent is required.
    pub fn summary(&self) -> String {
        let reasons: Vec<String> = self.reasons.iter().map(ToString::to_string).collect();
        reasons.join("; ")
    }
}

/// Explicit user approval submitted to [`TrustStore::record_consent`] or `PluginHost::grant_consent`.
///
/// The approval records the exact level, capabilities, `net.hosts`, memory cap, and (for Level 2)
/// native-executable acknowledgement plus pinned `bin/<os>-<arch>/` SHA-256 that the user saw and
/// approved, preventing approval-to-apply TOCTOU escalations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsentApproval {
    pub approved_level: PluginLevel,
    pub approved_capabilities: BTreeSet<Capability>,
    pub approved_net_hosts: BTreeSet<String>,
    pub approved_memory_mib: Option<u32>,
    pub native_exec_trusted: bool,
    pub sidecar_pin: Option<(String, Sha256Digest)>,
    pub signature: Option<TrustedSignature>,
}

impl ConsentApproval {
    /// Builds an approval covering a Level 1 Wasm manifest's declared permissions.
    pub fn for_wasm(manifest: &PluginManifest) -> Self {
        Self {
            approved_level: manifest.level,
            approved_capabilities: manifest.permissions.capabilities.clone(),
            approved_net_hosts: manifest.permissions.net_hosts.clone(),
            approved_memory_mib: manifest.wasm_memory_mib(),
            native_exec_trusted: false,
            sidecar_pin: None,
            signature: manifest.signature.as_ref().map(TrustedSignature::from),
        }
    }

    /// Builds an explicit "Trust Native Executable" approval covering a Level 2 sidecar manifest
    /// and pinning its verified `bin/<target>/` directory-tree SHA-256 digest (`ED7`).
    pub fn for_sidecar(
        manifest: &PluginManifest,
        target: impl Into<String>,
        digest: Sha256Digest,
    ) -> Self {
        Self {
            approved_level: manifest.level,
            approved_capabilities: manifest.permissions.capabilities.clone(),
            approved_net_hosts: manifest.permissions.net_hosts.clone(),
            approved_memory_mib: None,
            native_exec_trusted: true,
            sidecar_pin: Some((target.into(), digest)),
            signature: manifest.signature.as_ref().map(TrustedSignature::from),
        }
    }

    /// Builds an explicit approval matching a [`ConsentRequest`] previously displayed to the user.
    pub fn from_request(request: &ConsentRequest) -> Self {
        let sidecar_pin = match (&request.sidecar_target, request.sidecar_digest) {
            (Some(target), Some(digest)) => Some((target.clone(), digest)),
            _ => None,
        };
        Self {
            approved_level: request.level,
            approved_capabilities: request.requested_capabilities.clone(),
            approved_net_hosts: request.requested_net_hosts.clone(),
            approved_memory_mib: request.requested_memory_mib,
            native_exec_trusted: request.level == PluginLevel::Sidecar,
            sidecar_pin,
            signature: request.signature.as_ref().map(TrustedSignature::from),
        }
    }
}

/// Verified, immutable Level 2 sidecar staged under `<cache_dir>/omnia/trusted-bin/<sha256>/`
/// (`ED7`, `EK11`, `EINV8`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedSidecar {
    pub plugin_id: PluginId,
    pub target: String,
    pub digest: Sha256Digest,
    pub cache_dir: PathBuf,
    pub executable: PathBuf,
}

/// Persisted plugin trust store backed by `<config_dir>/plugin-trust.ron` (`ED7`, `EK11`, `EQ4`,
/// `EINV8`, `EINV9`).
///
/// All collections use `BTreeMap` and `BTreeSet` so RON serialization is 100% canonical and
/// deterministic across runs and platforms.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename = "PluginTrustStore", deny_unknown_fields)]
pub struct TrustStore {
    pub schema: u32,
    #[serde(default, deserialize_with = "deserialize_unique_map")]
    pub global_plugins: BTreeMap<PluginId, PluginTrustRecord>,
    #[serde(default, deserialize_with = "deserialize_unique_map")]
    pub dev_plugins: BTreeMap<PluginId, PluginTrustRecord>,
    #[serde(default, deserialize_with = "deserialize_unique_map")]
    pub workspaces: BTreeMap<String, WorkspaceTrustRecord>,
}

impl Default for TrustStore {
    fn default() -> Self {
        Self::new()
    }
}

impl TrustStore {
    /// Creates an empty default-deny trust store (`schema = 1`).
    pub fn new() -> Self {
        Self {
            schema: TRUST_STORE_SCHEMA_VERSION,
            global_plugins: BTreeMap::new(),
            dev_plugins: BTreeMap::new(),
            workspaces: BTreeMap::new(),
        }
    }

    /// Parses and validates a `TrustStore` from canonical RON text.
    pub fn from_ron_str(text: &str) -> Result<Self, PluginError> {
        #[derive(Deserialize)]
        #[serde(rename = "PluginTrustStore")]
        struct SchemaHeader {
            schema: u32,
        }

        match ron::from_str::<Self>(text) {
            Ok(store) => {
                if store.schema != TRUST_STORE_SCHEMA_VERSION {
                    return Err(PluginError::UnsupportedTrustSchemaVersion(store.schema));
                }
                store.validate()?;
                Ok(store)
            }
            Err(error) => {
                if let Ok(header) = ron::from_str::<SchemaHeader>(text)
                    && header.schema != TRUST_STORE_SCHEMA_VERSION
                {
                    return Err(PluginError::UnsupportedTrustSchemaVersion(header.schema));
                }
                Err(PluginError::TrustStoreCorrupt(error.to_string()))
            }
        }
    }

    /// Serializes this `TrustStore` into canonical, deterministic RON text (`EINV9`).
    pub fn to_ron_string(&self) -> Result<String, PluginError> {
        self.validate()?;
        let config = ron::ser::PrettyConfig::new()
            .struct_names(true)
            .new_line("\n");
        let mut text = ron::ser::to_string_pretty(self, config)
            .map_err(|err| PluginError::TrustStoreCorrupt(err.to_string()))?;
        text.push('\n');
        Ok(text)
    }

    /// Loads `plugin-trust.ron` strictly without following symlinks/reparse points and enforcing
    /// [`MAX_TRUST_STORE_BYTES`].
    pub fn load(path: &Path) -> Result<Self, PluginError> {
        let mut file = open_regular_file_nofollow(path)?;
        let len = file.metadata()?.len();
        if len > MAX_TRUST_STORE_BYTES {
            return Err(PluginError::TrustStoreCorrupt(format!(
                "trust store exceeds maximum size of {MAX_TRUST_STORE_BYTES} bytes (got {len})"
            )));
        }
        let mut bytes = Vec::new();
        let mut limited = (&mut file).take(MAX_TRUST_STORE_BYTES.saturating_add(1));
        limited.read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_TRUST_STORE_BYTES {
            return Err(PluginError::TrustStoreCorrupt(format!(
                "trust store exceeds maximum size of {MAX_TRUST_STORE_BYTES} bytes"
            )));
        }
        let text = std::str::from_utf8(&bytes).map_err(|err| PluginError::NotUtf8 {
            path: path.display().to_string(),
            offset: err.valid_up_to(),
        })?;
        Self::from_ron_str(text)
    }

    /// Loads `plugin-trust.ron`, returning an empty default-deny [`TrustStore`] only when the file
    /// does not exist yet. Corrupt, wrong-schema, or symlinked files always return `Err`.
    pub fn load_or_default(path: &Path) -> Result<Self, PluginError> {
        match Self::load(path) {
            Ok(store) => Ok(store),
            Err(PluginError::Io(err)) if err.kind() == io::ErrorKind::NotFound => Ok(Self::new()),
            Err(err) => Err(err),
        }
    }

    /// Atomically saves `plugin-trust.ron` via exclusive temp file + `sync_all` + rename (`EK11`,
    /// `UD10`), refusing to overwrite a symlink/reparse point or directory.
    pub fn save(&self, path: &Path) -> Result<(), PluginError> {
        let content = self.to_ron_string()?;
        if content.len() as u64 > MAX_TRUST_STORE_BYTES {
            return Err(PluginError::TrustStoreCorrupt(format!(
                "serialized trust store exceeds maximum size of {MAX_TRUST_STORE_BYTES} bytes"
            )));
        }

        let path = std::path::absolute(path)?;
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err(PluginError::Link(path.display().to_string()));
                }
                if meta.is_dir() {
                    return Err(PluginError::InvalidContainer(
                        "trust store path is a directory",
                    ));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(PluginError::Io(err)),
        }

        let parent = path
            .parent()
            .ok_or_else(|| PluginError::UnsafePath(path.display().to_string()))?;
        fs::create_dir_all(parent)?;
        let parent_meta = fs::symlink_metadata(parent)?;
        if is_symlink_or_reparse(&parent_meta) {
            return Err(PluginError::Link(parent.display().to_string()));
        }

        let (temp_path, mut temp_file) = create_exclusive_temp_file(parent, ".plugin-trust")?;
        let write_result = (|| -> io::Result<()> {
            temp_file.write_all(content.as_bytes())?;
            temp_file.flush()?;
            temp_file.sync_all()?;
            Ok(())
        })();
        drop(temp_file);

        if let Err(err) = write_result {
            let _ = fs::remove_file(&temp_path);
            return Err(PluginError::Io(err));
        }

        // Re-check destination right before atomic rename so a symlink swapped in mid-write is
        // rejected before rename.
        if let Ok(meta) = fs::symlink_metadata(&path)
            && (is_symlink_or_reparse(&meta) || meta.is_dir())
        {
            let _ = fs::remove_file(&temp_path);
            return Err(if meta.is_dir() {
                PluginError::InvalidContainer("trust store path is a directory")
            } else {
                PluginError::Link(path.display().to_string())
            });
        }

        if let Err(err) = fs::rename(&temp_path, &path) {
            let _ = fs::remove_file(&temp_path);
            return Err(PluginError::Io(err));
        }
        #[cfg(unix)]
        {
            let parent_dir = File::open(parent)?;
            parent_dir.sync_all()?;
        }
        Ok(())
    }

    /// Validates all internal semantic invariants of this trust store.
    pub fn validate(&self) -> Result<(), PluginError> {
        if self.schema != TRUST_STORE_SCHEMA_VERSION {
            return Err(PluginError::UnsupportedTrustSchemaVersion(self.schema));
        }
        for (id, record) in &self.global_plugins {
            validate_trust_record(id, record)?;
        }
        for (id, record) in &self.dev_plugins {
            validate_trust_record(id, record)?;
        }
        for (ws_key, ws) in &self.workspaces {
            if ws_key.is_empty() || ws_key.contains('\0') {
                return Err(PluginError::TrustStoreCorrupt(format!(
                    "invalid workspace key {ws_key:?}"
                )));
            }
            for (id, record) in &ws.plugins {
                validate_trust_record(id, record)?;
            }
        }
        Ok(())
    }

    /// Marks `workspace_root` as explicitly trusted (`ED7`) and returns its normalized key.
    pub fn trust_workspace(&mut self, workspace_root: &Path) -> Result<String, PluginError> {
        let key = normalize_workspace_key(workspace_root)?;
        self.trust_workspace_key(key.clone());
        Ok(key)
    }

    /// Marks a normalized workspace key as explicitly trusted (`ED7`).
    pub fn trust_workspace_key(&mut self, workspace_key: String) {
        self.workspaces.entry(workspace_key).or_default().trusted = true;
    }

    /// Revokes trust for `workspace_root` (`ED7`) without discarding previously recorded metadata.
    pub fn revoke_workspace(&mut self, workspace_root: &Path) -> Result<String, PluginError> {
        let key = normalize_workspace_key(workspace_root)?;
        self.revoke_workspace_key(&key);
        Ok(key)
    }

    /// Revokes trust for a normalized workspace key (`ED7`).
    pub fn revoke_workspace_key(&mut self, workspace_key: &str) {
        if let Some(ws) = self.workspaces.get_mut(workspace_key) {
            ws.trusted = false;
        }
    }

    /// Returns whether a normalized workspace key is explicitly trusted (`ED7`, `EINV8`).
    pub fn is_workspace_trusted(&self, workspace_key: &str) -> bool {
        self.workspaces
            .get(workspace_key)
            .is_some_and(|ws| ws.trusted)
    }

    /// Returns whether `workspace_root` is explicitly trusted (`ED7`, `EINV8`).
    pub fn is_workspace_path_trusted(&self, workspace_root: &Path) -> Result<bool, PluginError> {
        let key = normalize_workspace_key(workspace_root)?;
        Ok(self.is_workspace_trusted(&key))
    }

    /// Looks up the persisted trust record for `(scope, id)`.
    pub fn plugin_record(&self, scope: &TrustScope, id: &PluginId) -> Option<&PluginTrustRecord> {
        match scope {
            TrustScope::UserGlobal => self.global_plugins.get(id),
            TrustScope::DevDir => self.dev_plugins.get(id),
            TrustScope::Workspace(key) => self.workspaces.get(key)?.plugins.get(id),
        }
    }

    fn plugin_record_mut(
        &mut self,
        scope: &TrustScope,
        id: &PluginId,
    ) -> Option<&mut PluginTrustRecord> {
        match scope {
            TrustScope::UserGlobal => self.global_plugins.get_mut(id),
            TrustScope::DevDir => self.dev_plugins.get_mut(id),
            TrustScope::Workspace(key) => self.workspaces.get_mut(key)?.plugins.get_mut(id),
        }
    }

    fn insert_plugin_record(
        &mut self,
        scope: &TrustScope,
        id: PluginId,
        record: PluginTrustRecord,
    ) {
        match scope {
            TrustScope::UserGlobal => {
                self.global_plugins.insert(id, record);
            }
            TrustScope::DevDir => {
                self.dev_plugins.insert(id, record);
            }
            TrustScope::Workspace(key) => {
                self.workspaces
                    .entry(key.clone())
                    .or_default()
                    .plugins
                    .insert(id, record);
            }
        }
    }

    /// Returns `true` when the user explicitly disabled `(scope, id)` in this trust store.
    pub fn is_explicitly_disabled(&self, scope: &TrustScope, id: &PluginId) -> bool {
        self.plugin_record(scope, id)
            .is_some_and(|record| !record.enabled)
    }

    /// Sets the explicit enabled/disabled preference for `(scope, id)`.
    ///
    /// For a Level 0 bundle that has no trust record yet, disabling creates a minimal disabled
    /// bundle record so the disabled preference persists across restarts.
    pub fn set_enabled(
        &mut self,
        scope: &TrustScope,
        id: &PluginId,
        level: PluginLevel,
        enabled: bool,
    ) {
        if let Some(record) = self.plugin_record_mut(scope, id) {
            record.enabled = enabled;
            return;
        }
        self.insert_plugin_record(
            scope,
            id.clone(),
            PluginTrustRecord {
                enabled,
                granted_level: level,
                consent_granted: false,
                native_exec_trusted: false,
                granted_capabilities: BTreeSet::new(),
                granted_net_hosts: BTreeSet::new(),
                granted_memory_mib: None,
                sidecar_pins: BTreeMap::new(),
                signature: None,
            },
        );
    }

    /// Revokes all stored consent and pins for `(scope, id)`.
    pub fn revoke_plugin(&mut self, scope: &TrustScope, id: &PluginId) -> bool {
        match scope {
            TrustScope::UserGlobal => self.global_plugins.remove(id).is_some(),
            TrustScope::DevDir => self.dev_plugins.remove(id).is_some(),
            TrustScope::Workspace(key) => self
                .workspaces
                .get_mut(key)
                .is_some_and(|ws| ws.plugins.remove(id).is_some()),
        }
    }

    /// Returns whether `capability` is currently granted to `(scope, id)` (`EINV8`).
    pub fn is_capability_granted(
        &self,
        scope: &TrustScope,
        id: &PluginId,
        capability: Capability,
    ) -> bool {
        if let TrustScope::Workspace(ws) = scope
            && !self.is_workspace_trusted(ws)
        {
            return false;
        }
        self.plugin_record(scope, id).is_some_and(|record| {
            record.enabled
                && (record.consent_granted || record.granted_level == PluginLevel::Bundle)
                && record.granted_capabilities.contains(&capability)
        })
    }

    /// Returns whether an HTTPS hostname is currently granted for `net.hosts` on `(scope, id)`.
    pub fn is_net_host_granted(&self, scope: &TrustScope, id: &PluginId, host: &str) -> bool {
        if let TrustScope::Workspace(ws) = scope
            && !self.is_workspace_trusted(ws)
        {
            return false;
        }
        let normalized = host.to_ascii_lowercase();
        self.plugin_record(scope, id).is_some_and(|record| {
            record.enabled
                && record.consent_granted
                && record.granted_capabilities.contains(&Capability::NetHosts)
                && record.granted_net_hosts.contains(&normalized)
        })
    }

    /// Returns the pinned `bin/<target>/` directory-tree SHA-256 for `(scope, id, target)`, if
    /// native execution consent was granted and the scope is trusted.
    pub fn pinned_sidecar_digest(
        &self,
        scope: &TrustScope,
        id: &PluginId,
        target: &str,
    ) -> Option<Sha256Digest> {
        if let TrustScope::Workspace(ws) = scope
            && !self.is_workspace_trusted(ws)
        {
            return None;
        }
        let record = self.plugin_record(scope, id)?;
        if !record.consent_granted
            || !record.native_exec_trusted
            || record.granted_level != PluginLevel::Sidecar
        {
            return None;
        }
        record.sidecar_pins.get(target).copied()
    }

    /// Evaluates whether `(scope, manifest)` is consented or requires initial consent / upgrade
    /// re-consent (`ED7`, `EINV8`, `ETC-consent-gate`).
    ///
    /// - Returns `Err(PluginError::UntrustedWorkspace)` when `scope` is an untrusted workspace.
    /// - Returns `Ok(None)` when all permissions, execution level, memory limits, and (for Level 2)
    ///   native-executable trust + binary-tree SHA-256 pin are already satisfied.
    /// - Returns `Ok(Some(ConsentRequest))` describing every missing or upgraded requirement.
    pub fn evaluate_consent(
        &self,
        scope: &TrustScope,
        manifest: &PluginManifest,
        sidecar_target: Option<&str>,
        sidecar_digest: Option<Sha256Digest>,
    ) -> Result<Option<ConsentRequest>, PluginError> {
        if let TrustScope::Workspace(ws) = scope
            && !self.is_workspace_trusted(ws)
        {
            return Err(PluginError::UntrustedWorkspace {
                plugin_id: manifest.id.to_string(),
                workspace: ws.clone(),
            });
        }

        // Level 0 declarative bundles execute zero code (`ED7`): once archive/manifest validation
        // and workspace trust (when workspace-local) pass, no interactive consent prompt is needed.
        if manifest.level == PluginLevel::Bundle {
            return Ok(None);
        }

        let existing = self.plugin_record(scope, &manifest.id);
        let mut reasons = BTreeSet::new();

        let (prev_caps, prev_hosts, prev_mem, prev_level, prev_pin) = match existing {
            Some(record) if record.consent_granted => {
                if record.granted_level != manifest.level {
                    reasons.insert(ConsentReason::LevelUpgrade);
                }
                let pin = sidecar_target.and_then(|t| record.sidecar_pins.get(t).copied());
                (
                    &record.granted_capabilities,
                    &record.granted_net_hosts,
                    record.granted_memory_mib.unwrap_or(DEFAULT_WASM_MEMORY_MIB),
                    Some(record.granted_level),
                    pin,
                )
            }
            _ => {
                reasons.insert(ConsentReason::InitialConsent);
                static EMPTY_CAPS: BTreeSet<Capability> = BTreeSet::new();
                static EMPTY_HOSTS: BTreeSet<String> = BTreeSet::new();
                (
                    &EMPTY_CAPS,
                    &EMPTY_HOSTS,
                    DEFAULT_WASM_MEMORY_MIB,
                    None,
                    None,
                )
            }
        };

        let new_capabilities: BTreeSet<Capability> = manifest
            .permissions
            .capabilities
            .difference(prev_caps)
            .copied()
            .collect();
        if !new_capabilities.is_empty() && prev_level.is_some() {
            reasons.insert(ConsentReason::CapabilityUpgrade);
        }

        let new_net_hosts: BTreeSet<String> = manifest
            .permissions
            .net_hosts
            .difference(prev_hosts)
            .cloned()
            .collect();
        if !new_net_hosts.is_empty() && prev_level.is_some() {
            reasons.insert(ConsentReason::NetHostUpgrade);
        }

        let requested_memory_mib = manifest.wasm_memory_mib();
        if let Some(req_mib) = requested_memory_mib
            && req_mib > prev_mem
            && prev_level.is_some()
        {
            reasons.insert(ConsentReason::MemoryLimitUpgrade);
        }

        let mut native_exec_warning = None;
        let mut req_target = None;
        let mut req_digest = None;
        let mut previous_sidecar_digest = None;

        if manifest.level == PluginLevel::Sidecar {
            native_exec_warning = Some(NATIVE_EXEC_WARNING);
            let target = sidecar_target.ok_or_else(|| PluginError::UnsupportedTarget {
                plugin_id: manifest.id.to_string(),
                target: current_host_target(),
            })?;
            validate_target_triple(target)?;
            let actual_digest = sidecar_digest.ok_or_else(|| PluginError::ConsentRequired {
                plugin_id: manifest.id.to_string(),
                reason: format!("missing verified binary tree digest for target {target:?}"),
            })?;
            req_target = Some(target.to_owned());
            req_digest = Some(actual_digest);

            let native_trusted =
                existing.is_some_and(|r| r.consent_granted && r.native_exec_trusted);
            if !native_trusted {
                reasons.insert(ConsentReason::NativeExecTrustRequired);
            }
            match prev_pin {
                None => {
                    reasons.insert(ConsentReason::SidecarDigestUnpinned);
                }
                Some(pinned) if pinned != actual_digest => {
                    reasons.insert(ConsentReason::SidecarDigestChanged);
                    previous_sidecar_digest = Some(pinned);
                }
                Some(_) => {}
            }
        }

        if reasons.is_empty() {
            return Ok(None);
        }

        Ok(Some(ConsentRequest {
            plugin_id: manifest.id.clone(),
            level: manifest.level,
            reasons,
            requested_capabilities: manifest.permissions.capabilities.clone(),
            new_capabilities,
            requested_net_hosts: manifest.permissions.net_hosts.clone(),
            new_net_hosts,
            requested_memory_mib,
            previous_level: prev_level,
            native_exec_warning,
            sidecar_target: req_target,
            sidecar_digest: req_digest,
            previous_sidecar_digest,
            signature: manifest.signature.clone(),
        }))
    }

    /// Records explicit user consent for `(scope, manifest)`, validating that `approval` covers
    /// every requested permission, execution level, memory cap, and (for Level 2) native-exec
    /// acknowledgement + current `bin/<os>-<arch>/` SHA-256 digest (`ED7`, `EINV8`).
    pub fn record_consent(
        &mut self,
        scope: &TrustScope,
        manifest: &PluginManifest,
        approval: ConsentApproval,
        current_sidecar: Option<(&str, Sha256Digest)>,
    ) -> Result<(), PluginError> {
        if let TrustScope::Workspace(ws) = scope
            && !self.is_workspace_trusted(ws)
        {
            return Err(PluginError::UntrustedWorkspace {
                plugin_id: manifest.id.to_string(),
                workspace: ws.clone(),
            });
        }

        if approval.approved_level != manifest.level {
            return Err(PluginError::ConsentRequired {
                plugin_id: manifest.id.to_string(),
                reason: format!(
                    "approval level {} does not match manifest level {}",
                    approval.approved_level, manifest.level
                ),
            });
        }

        if !manifest
            .permissions
            .capabilities
            .is_subset(&approval.approved_capabilities)
        {
            let missing: Vec<&str> = manifest
                .permissions
                .capabilities
                .difference(&approval.approved_capabilities)
                .map(|c| c.as_str())
                .collect();
            return Err(PluginError::ConsentRequired {
                plugin_id: manifest.id.to_string(),
                reason: format!("missing approval for capabilities: {}", missing.join(", ")),
            });
        }

        let normalized_hosts: BTreeSet<String> = approval
            .approved_net_hosts
            .iter()
            .map(|h| validate_hostname(h))
            .collect::<Result<_, _>>()?;
        if !manifest.permissions.net_hosts.is_subset(&normalized_hosts) {
            let missing: Vec<&str> = manifest
                .permissions
                .net_hosts
                .difference(&normalized_hosts)
                .map(String::as_str)
                .collect();
            return Err(PluginError::ConsentRequired {
                plugin_id: manifest.id.to_string(),
                reason: format!("missing approval for net.hosts: {}", missing.join(", ")),
            });
        }

        let granted_memory_mib = if manifest.level == PluginLevel::Wasm {
            let required = manifest
                .wasm_memory_mib()
                .unwrap_or(DEFAULT_WASM_MEMORY_MIB);
            let approved_mem = approval
                .approved_memory_mib
                .unwrap_or(DEFAULT_WASM_MEMORY_MIB);
            if approved_mem == 0 || approved_mem > MAX_WASM_MEMORY_MIB {
                return Err(PluginError::InvalidField {
                    field: "approved_memory_mib".into(),
                    reason: format!("must be in 1..={MAX_WASM_MEMORY_MIB}, got {approved_mem}"),
                });
            }
            if approved_mem < required {
                return Err(PluginError::ConsentRequired {
                    plugin_id: manifest.id.to_string(),
                    reason: format!(
                        "manifest requests {required} MiB linear memory, approval only covers {approved_mem} MiB"
                    ),
                });
            }
            Some(required)
        } else {
            None
        };

        let mut sidecar_pins = self
            .plugin_record(scope, &manifest.id)
            .map(|r| r.sidecar_pins.clone())
            .unwrap_or_default();

        if manifest.level == PluginLevel::Sidecar {
            if !approval.native_exec_trusted {
                return Err(PluginError::ConsentRequired {
                    plugin_id: manifest.id.to_string(),
                    reason: "Level 2 sidecar requires explicit \"Trust Native Executable\" consent"
                        .into(),
                });
            }
            let (expected_target, actual_digest) =
                current_sidecar.ok_or_else(|| PluginError::ConsentRequired {
                    plugin_id: manifest.id.to_string(),
                    reason: "Level 2 sidecar approval requires a verified target digest".into(),
                })?;
            validate_target_triple(expected_target)?;
            let (approved_target, approved_digest) = approval.sidecar_pin.ok_or_else(|| {
                PluginError::ConsentRequired {
                    plugin_id: manifest.id.to_string(),
                    reason: format!(
                        "Level 2 sidecar approval must pin SHA-256 for target {expected_target:?}"
                    ),
                }
            })?;
            if approved_target != expected_target {
                return Err(PluginError::ConsentRequired {
                    plugin_id: manifest.id.to_string(),
                    reason: format!(
                        "sidecar approval target {approved_target:?} does not match current target {expected_target:?}"
                    ),
                });
            }
            if approved_digest != actual_digest {
                return Err(PluginError::HashMismatch {
                    plugin_id: manifest.id.to_string(),
                    target: expected_target.to_owned(),
                    expected: approved_digest.to_hex(),
                    actual: actual_digest.to_hex(),
                });
            }
            sidecar_pins.insert(approved_target, approved_digest);
        } else {
            sidecar_pins.clear();
        }

        let signature = match approval.signature {
            Some(sig) => {
                validate_trusted_signature(&sig)?;
                Some(sig)
            }
            None => manifest.signature.as_ref().map(TrustedSignature::from),
        };

        // Record only the exact permissions declared by the manifest (least privilege).
        let record = PluginTrustRecord {
            enabled: true,
            granted_level: manifest.level,
            consent_granted: true,
            native_exec_trusted: manifest.level == PluginLevel::Sidecar
                && approval.native_exec_trusted,
            granted_capabilities: manifest.permissions.capabilities.clone(),
            granted_net_hosts: manifest.permissions.net_hosts.clone(),
            granted_memory_mib,
            sidecar_pins,
            signature,
        };
        validate_trust_record(&manifest.id, &record)?;
        self.insert_plugin_record(scope, manifest.id.clone(), record);
        Ok(())
    }

    /// Verifies a Level 2 sidecar plugin's `bin/<target>/` directory tree against the user's
    /// pinned SHA-256 in `TrustStore`, stages it safely into the immutable content-addressed cache
    /// `<cache_dir>/omnia/trusted-bin/<sha256>/`, and returns the verified executable path (`ED7`,
    /// `EK11`, `EINV8`, `ETC-sidecar-trust`).
    ///
    /// Refuses:
    /// - untrusted workspaces (`UntrustedWorkspace`)
    /// - unconsented or unpinned plugins (`ConsentRequired`)
    /// - any source or cache byte modification (`HashMismatch`)
    /// - any symlink or Windows junction in the cache or staged tree (`Link`)
    pub fn stage_sidecar(
        &self,
        scope: &TrustScope,
        source: &PluginSource,
        target: &str,
        cache_dir: &Path,
    ) -> Result<StagedSidecar, PluginError> {
        let manifest = source.manifest();
        if manifest.level != PluginLevel::Sidecar {
            return Err(PluginError::InvalidField {
                field: "level".into(),
                reason: format!(
                    "plugin {:?} is level {}, not a Level 2 sidecar",
                    manifest.id, manifest.level
                ),
            });
        }
        validate_target_triple(target)?;
        let exe_rel = manifest
            .sidecar
            .as_ref()
            .and_then(|s| s.targets.get(target))
            .ok_or_else(|| PluginError::UnsupportedTarget {
                plugin_id: manifest.id.to_string(),
                target: target.to_owned(),
            })?;
        check_relative_path(exe_rel, MAX_PATH_DEPTH)?;

        let pinned = self.require_sidecar_pin(scope, manifest, target)?;

        // Step 1: Verify source `bin/<target>/` subtree digest BEFORE touching the cache dir.
        let subtree_prefix = format!("bin/{target}");
        let source_digest = source.subtree_digest(&subtree_prefix)?;
        if source_digest != pinned {
            return Err(PluginError::HashMismatch {
                plugin_id: manifest.id.to_string(),
                target: target.to_owned(),
                expected: pinned.to_hex(),
                actual: source_digest.to_hex(),
            });
        }

        // Step 2: Ensure `<cache_dir>/omnia/trusted-bin/` exists and is not a symlink/junction.
        let cache_root = ensure_trusted_bin_root(cache_dir)?;
        let final_dir = cache_root.join(pinned.to_hex());

        // Step 3: If `<sha256>/` already exists, strictly verify it (never trust or silently
        // overwrite a tampered cache entry!).
        match fs::symlink_metadata(&final_dir) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err(PluginError::Link(final_dir.display().to_string()));
                }
                if !meta.is_dir() {
                    return Err(PluginError::InvalidContainer(
                        "trusted-bin cache entry is not a directory",
                    ));
                }
                return verify_staged_tree(&final_dir, &manifest.id, target, exe_rel, pinned);
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(PluginError::Io(err)),
        }

        // Step 4: Stage into an exclusive temporary sibling directory while hashing exact written
        // bytes (closing source-to-staging TOCTOU), set read-only + executable permissions, verify
        // on-disk tree hash, and atomically promote to `<sha256>/`.
        let staging_dir = create_exclusive_staging_dir(&cache_root)?;
        let stage_result = stage_subtree_into_dir(
            source,
            &subtree_prefix,
            exe_rel,
            &staging_dir,
            &manifest.id,
            target,
            pinned,
        );
        if let Err(err) = stage_result {
            let _ = remove_dir_all_force(&staging_dir);
            return Err(err);
        }

        match fs::rename(&staging_dir, &final_dir) {
            Ok(()) => {
                set_dir_readonly(&final_dir)?;
            }
            Err(rename_err) => {
                let _ = remove_dir_all_force(&staging_dir);
                // If another thread/process concurrently promoted `<sha256>/`, fall through to
                // strict verification of `final_dir`; otherwise propagate the rename error.
                if fs::symlink_metadata(&final_dir).is_err() {
                    return Err(PluginError::Io(rename_err));
                }
            }
        }

        verify_staged_tree(&final_dir, &manifest.id, target, exe_rel, pinned)
    }

    /// Verifies an already-staged Level 2 sidecar under `<cache_dir>/omnia/trusted-bin/<sha256>/`
    /// against `TrustStore`'s consent and pin before launching (`ED7`, `EINV8`, `ETC-sidecar-trust`).
    pub fn verify_staged_sidecar(
        &self,
        scope: &TrustScope,
        manifest: &PluginManifest,
        target: &str,
        cache_dir: &Path,
    ) -> Result<StagedSidecar, PluginError> {
        if manifest.level != PluginLevel::Sidecar {
            return Err(PluginError::InvalidField {
                field: "level".into(),
                reason: format!(
                    "plugin {:?} is level {}, not a Level 2 sidecar",
                    manifest.id, manifest.level
                ),
            });
        }
        validate_target_triple(target)?;
        let exe_rel = manifest
            .sidecar
            .as_ref()
            .and_then(|s| s.targets.get(target))
            .ok_or_else(|| PluginError::UnsupportedTarget {
                plugin_id: manifest.id.to_string(),
                target: target.to_owned(),
            })?;
        check_relative_path(exe_rel, MAX_PATH_DEPTH)?;

        let pinned = self.require_sidecar_pin(scope, manifest, target)?;
        let cache_root = verify_existing_trusted_bin_root(cache_dir)?;
        let final_dir = cache_root.join(pinned.to_hex());
        verify_staged_tree(&final_dir, &manifest.id, target, exe_rel, pinned)
    }

    fn require_sidecar_pin(
        &self,
        scope: &TrustScope,
        manifest: &PluginManifest,
        target: &str,
    ) -> Result<Sha256Digest, PluginError> {
        if let TrustScope::Workspace(ws) = scope
            && !self.is_workspace_trusted(ws)
        {
            return Err(PluginError::UntrustedWorkspace {
                plugin_id: manifest.id.to_string(),
                workspace: ws.clone(),
            });
        }
        let record = self.plugin_record(scope, &manifest.id).ok_or_else(|| {
            PluginError::ConsentRequired {
                plugin_id: manifest.id.to_string(),
                reason: "Level 2 sidecar has not been trusted by the user".into(),
            }
        })?;
        if !record.enabled {
            return Err(PluginError::ConsentRequired {
                plugin_id: manifest.id.to_string(),
                reason: "plugin is disabled".into(),
            });
        }
        if !record.consent_granted
            || !record.native_exec_trusted
            || record.granted_level != PluginLevel::Sidecar
        {
            return Err(PluginError::ConsentRequired {
                plugin_id: manifest.id.to_string(),
                reason: "Level 2 sidecar requires explicit \"Trust Native Executable\" consent"
                    .into(),
            });
        }
        if !manifest
            .permissions
            .capabilities
            .is_subset(&record.granted_capabilities)
            || !manifest
                .permissions
                .net_hosts
                .is_subset(&record.granted_net_hosts)
        {
            return Err(PluginError::ConsentRequired {
                plugin_id: manifest.id.to_string(),
                reason: "manifest requests permissions beyond those previously consented".into(),
            });
        }
        record
            .sidecar_pins
            .get(target)
            .copied()
            .ok_or_else(|| PluginError::ConsentRequired {
                plugin_id: manifest.id.to_string(),
                reason: format!("sidecar target {target:?} has no pinned directory-tree SHA-256"),
            })
    }
}

fn ensure_trusted_bin_root(cache_dir: &Path) -> Result<PathBuf, PluginError> {
    let cache_dir = std::path::absolute(cache_dir)?;
    fs::create_dir_all(&cache_dir)?;
    let omnia_dir = cache_dir.join("omnia");
    ensure_real_dir(&omnia_dir)?;
    let trusted_root = omnia_dir.join("trusted-bin");
    ensure_real_dir(&trusted_root)?;
    Ok(trusted_root)
}

fn verify_existing_trusted_bin_root(cache_dir: &Path) -> Result<PathBuf, PluginError> {
    let cache_dir = std::path::absolute(cache_dir)?;
    let omnia_dir = cache_dir.join("omnia");
    check_existing_real_dir(&omnia_dir)?;
    let trusted_root = omnia_dir.join("trusted-bin");
    check_existing_real_dir(&trusted_root)?;
    Ok(trusted_root)
}

fn ensure_real_dir(path: &Path) -> Result<(), PluginError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err(PluginError::Link(path.display().to_string()));
            }
            if !meta.is_dir() {
                return Err(PluginError::InvalidContainer(
                    "expected directory along trusted-bin cache path",
                ));
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            match fs::create_dir(path) {
                Ok(()) => {}
                Err(create_err) if create_err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(create_err) => return Err(PluginError::Io(create_err)),
            }
            check_existing_real_dir(path)
        }
        Err(err) => Err(PluginError::Io(err)),
    }
}

fn check_existing_real_dir(path: &Path) -> Result<(), PluginError> {
    let meta = fs::symlink_metadata(path)?;
    if is_symlink_or_reparse(&meta) {
        return Err(PluginError::Link(path.display().to_string()));
    }
    if !meta.is_dir() {
        return Err(PluginError::InvalidContainer(
            "expected directory along trusted-bin cache path",
        ));
    }
    Ok(())
}

fn stage_subtree_into_dir(
    source: &PluginSource,
    subtree_prefix: &str,
    exe_rel: &str,
    staging_dir: &Path,
    plugin_id: &PluginId,
    target: &str,
    pinned: Sha256Digest,
) -> Result<(), PluginError> {
    let dir_prefix = format!("{subtree_prefix}/");
    let matched: Vec<(&str, &str)> = source
        .paths()
        .filter_map(|full| {
            let rel = full.strip_prefix(&dir_prefix)?;
            Some((full, rel))
        })
        .collect();
    if matched.is_empty() {
        return Err(PluginError::MissingEntry(subtree_prefix.to_owned()));
    }

    let mut hasher = Sha256::new();
    hasher.update(TREE_HASH_DOMAIN);
    hasher.update((matched.len() as u64).to_le_bytes());

    let mut created_subdirs = BTreeSet::<PathBuf>::new();
    let mut staged_exe = false;

    for (full_path, rel_path) in matched {
        check_relative_path(rel_path, MAX_PATH_DEPTH)?;
        let bytes = source.read(full_path)?;
        hasher.update((rel_path.len() as u64).to_le_bytes());
        hasher.update(rel_path.as_bytes());
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);

        let dest = staging_dir.join(rel_path);
        if let Some(parent) = dest.parent()
            && parent != staging_dir
        {
            create_staging_subdirs(staging_dir, parent, &mut created_subdirs)?;
        }

        let is_exe = rel_path == exe_rel;
        if is_exe {
            staged_exe = true;
        }

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(if is_exe { 0o700 } else { 0o600 });
        }
        let mut file = opts.open(&dest)?;
        file.write_all(&bytes)?;
        file.flush()?;
        file.sync_all()?;
        drop(file);

        set_staged_file_permissions(&dest, is_exe)?;
    }

    if !staged_exe {
        return Err(PluginError::MissingEntry(format!(
            "{subtree_prefix}/{exe_rel}"
        )));
    }

    // Lock staged subdirectories read-only in bottom-up order (deepest first) so nested files
    // cannot be added/replaced on Unix.
    let mut subdirs_desc: Vec<PathBuf> = created_subdirs.into_iter().collect();
    subdirs_desc.sort_by_key(|a| std::cmp::Reverse(a.components().count()));
    for subdir in subdirs_desc {
        set_dir_readonly(&subdir)?;
    }

    // Verify exact written-byte digest BEFORE verifying on-disk tree.
    let written_digest = Sha256Digest(hasher.finalize().into());
    if written_digest != pinned {
        return Err(PluginError::HashMismatch {
            plugin_id: plugin_id.to_string(),
            target: target.to_owned(),
            expected: pinned.to_hex(),
            actual: written_digest.to_hex(),
        });
    }

    // Double-check the staged directory tree on disk via handle-anchored no-follow hashing.
    let disk_digest = hash_directory_tree(staging_dir)?;
    if disk_digest != pinned {
        return Err(PluginError::HashMismatch {
            plugin_id: plugin_id.to_string(),
            target: target.to_owned(),
            expected: pinned.to_hex(),
            actual: disk_digest.to_hex(),
        });
    }

    Ok(())
}

fn create_staging_subdirs(
    staging_root: &Path,
    target_parent: &Path,
    created: &mut BTreeSet<PathBuf>,
) -> Result<(), PluginError> {
    let rel = target_parent
        .strip_prefix(staging_root)
        .map_err(|_| PluginError::UnsafePath(target_parent.display().to_string()))?;
    let mut cur = staging_root.to_path_buf();
    for component in rel.components() {
        cur.push(component);
        if !created.contains(&cur) {
            match fs::symlink_metadata(&cur) {
                Ok(meta) => {
                    if is_symlink_or_reparse(&meta) {
                        return Err(PluginError::Link(cur.display().to_string()));
                    }
                    if !meta.is_dir() {
                        return Err(PluginError::UnsafePath(cur.display().to_string()));
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir(&cur)?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        fs::set_permissions(&cur, fs::Permissions::from_mode(0o700))?;
                    }
                }
                Err(err) => return Err(PluginError::Io(err)),
            }
            created.insert(cur.clone());
        }
    }
    Ok(())
}

fn verify_staged_tree(
    final_dir: &Path,
    plugin_id: &PluginId,
    target: &str,
    exe_rel: &str,
    pinned: Sha256Digest,
) -> Result<StagedSidecar, PluginError> {
    let actual_digest = hash_directory_tree(final_dir)?;
    if actual_digest != pinned {
        return Err(PluginError::HashMismatch {
            plugin_id: plugin_id.to_string(),
            target: target.to_owned(),
            expected: pinned.to_hex(),
            actual: actual_digest.to_hex(),
        });
    }

    let executable = final_dir.join(exe_rel);
    let exe_meta = fs::symlink_metadata(&executable)?;
    if is_symlink_or_reparse(&exe_meta) {
        return Err(PluginError::Link(executable.display().to_string()));
    }
    if !exe_meta.is_file() {
        return Err(PluginError::MissingEntry(exe_rel.to_owned()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = exe_meta.permissions().mode();
        if mode & 0o100 == 0 {
            return Err(PluginError::InvalidContainer(
                "staged sidecar executable is missing execute permission",
            ));
        }
    }

    Ok(StagedSidecar {
        plugin_id: plugin_id.clone(),
        target: target.to_owned(),
        digest: pinned,
        cache_dir: final_dir.to_path_buf(),
        executable,
    })
}

fn set_staged_file_permissions(path: &Path, is_exe: bool) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if is_exe { 0o555 } else { 0o444 };
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = is_exe;
        let mut perms = fs::metadata(path)?.permissions();
        perms.set_readonly(true);
        fs::set_permissions(path, perms)
    }
}

fn set_dir_readonly(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o555))
    }
    #[cfg(not(unix))]
    {
        // On Windows, `FILE_ATTRIBUTE_READONLY` on directories is a shell hint rather than an ACL
        // write block and can interfere with cleanup; individual staged files are already marked
        // read-only above.
        let _ = path;
        Ok(())
    }
}

fn create_exclusive_staging_dir(cache_root: &Path) -> Result<PathBuf, PluginError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    for _ in 0..1024 {
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let candidate = cache_root.join(format!(".stage-{pid}-{seq}"));
        match fs::create_dir(&candidate) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&candidate, fs::Permissions::from_mode(0o700))?;
                }
                return Ok(candidate);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(PluginError::Io(err)),
        }
    }
    Err(PluginError::Io(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "failed to allocate unique sidecar staging directory",
    )))
}

fn create_exclusive_temp_file(parent: &Path, prefix: &str) -> Result<(PathBuf, File), PluginError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    for _ in 0..1024 {
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!("{prefix}-{pid}-{seq}.tmp"));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(PluginError::Io(err)),
        }
    }
    Err(PluginError::Io(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "failed to allocate unique temporary trust store file",
    )))
}

fn remove_dir_all_force(path: &Path) -> io::Result<()> {
    fn clear_readonly_recursive(path: &Path) -> io::Result<()> {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        if meta.file_type().is_symlink() {
            return Ok(());
        }
        if meta.is_dir() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
            }
            for entry in fs::read_dir(path)? {
                let entry = entry?;
                clear_readonly_recursive(&entry.path())?;
            }
        } else {
            clear_file_readonly(path);
        }
        Ok(())
    }
    clear_readonly_recursive(path)?;
    fs::remove_dir_all(path)
}

fn clear_file_readonly(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_READONLY, GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
            SetFileAttributesW,
        };
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        wide.push(0);
        // SAFETY: `wide` is NUL-terminated UTF-16.
        let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
        if attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_READONLY != 0) {
            // SAFETY: `wide` is NUL-terminated UTF-16 and clears only `FILE_ATTRIBUTE_READONLY`.
            let _ = unsafe { SetFileAttributesW(wide.as_ptr(), attrs & !FILE_ATTRIBUTE_READONLY) };
        }
    }
}

pub(crate) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn open_regular_file_nofollow(path: &Path) -> Result<File, PluginError> {
    let path = std::path::absolute(path)?;
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};

        let mut bytes = path.as_os_str().as_bytes();
        while bytes.len() > 1 && bytes.last() == Some(&b'/') {
            bytes = &bytes[..bytes.len() - 1];
        }
        let cpath =
            CString::new(bytes).map_err(|_| PluginError::UnsafePath(path.display().to_string()))?;
        // SAFETY: `cpath` is a valid NUL-terminated path.
        let raw = unsafe {
            libc::open(
                cpath.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
                0,
            )
        };
        if raw < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ELOOP) {
                return Err(PluginError::Link(path.display().to_string()));
            }
            return Err(PluginError::Io(err));
        }
        // SAFETY: `raw` is a newly opened owned descriptor.
        let owned = unsafe { OwnedFd::from_raw_fd(raw) };
        let mut stat = std::mem::MaybeUninit::<libc::stat>::zeroed();
        // SAFETY: `owned` is valid and `stat` is writable.
        if unsafe { libc::fstat(owned.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
            return Err(PluginError::Io(io::Error::last_os_error()));
        }
        // SAFETY: `fstat` succeeded.
        let st = unsafe { stat.assume_init() };
        if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
            return Err(PluginError::InvalidContainer(
                "trust store path must be a regular file",
            ));
        }
        // Clear `O_NONBLOCK` after confirming regular file.
        // SAFETY: `owned` is a verified regular-file descriptor.
        let flags = unsafe { libc::fcntl(owned.as_raw_fd(), libc::F_GETFL) };
        if flags < 0 {
            return Err(PluginError::Io(io::Error::last_os_error()));
        }
        // SAFETY: clearing `O_NONBLOCK` on a verified regular-file descriptor.
        if unsafe { libc::fcntl(owned.as_raw_fd(), libc::F_SETFL, flags & !libc::O_NONBLOCK) } < 0 {
            return Err(PluginError::Io(io::Error::last_os_error()));
        }
        Ok(File::from(owned))
    }
    #[cfg(windows)]
    {
        use std::mem::zeroed;
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use std::ptr::{null, null_mut};

        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, FILE_TYPE_DISK, GetFileInformationByHandle, GetFileType,
            OPEN_EXISTING, SYNCHRONIZE,
        };

        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(PluginError::UnsafePath(path.display().to_string()));
        }
        trim_trailing_windows_separators(&mut wide);
        wide.push(0);
        // SAFETY: `wide` is NUL-terminated UTF-16.
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(PluginError::Io(io::Error::last_os_error()));
        }
        // SAFETY: `raw` is a newly created valid handle.
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        // SAFETY: zero-initializing POD `BY_HANDLE_FILE_INFORMATION`.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
        // SAFETY: `handle` is live and `info` is writable.
        if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0 {
            return Err(PluginError::Io(io::Error::last_os_error()));
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(PluginError::Link(path.display().to_string()));
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            return Err(PluginError::InvalidContainer(
                "trust store path must be a regular file",
            ));
        }
        // SAFETY: `handle` is live.
        if unsafe { GetFileType(handle.as_raw_handle()) } != FILE_TYPE_DISK {
            return Err(PluginError::InvalidContainer(
                "trust store path must be a regular disk file",
            ));
        }
        Ok(File::from(handle))
    }
}

fn validate_trust_record(id: &PluginId, record: &PluginTrustRecord) -> Result<(), PluginError> {
    if let Some(mib) = record.granted_memory_mib {
        if record.granted_level != PluginLevel::Wasm {
            return Err(PluginError::TrustStoreCorrupt(format!(
                "plugin {id:?} has granted_memory_mib set for non-Wasm level {}",
                record.granted_level
            )));
        }
        if mib == 0 || mib > MAX_WASM_MEMORY_MIB {
            return Err(PluginError::TrustStoreCorrupt(format!(
                "plugin {id:?} granted_memory_mib {mib} outside 1..={MAX_WASM_MEMORY_MIB}"
            )));
        }
    }
    for cap in &record.granted_capabilities {
        match record.granted_level {
            PluginLevel::Bundle if !cap.is_bundle_capability() => {
                return Err(PluginError::TrustStoreCorrupt(format!(
                    "plugin {id:?} has non-bundle capability {cap:?} on level bundle"
                )));
            }
            PluginLevel::Wasm if cap.is_sidecar_only() => {
                return Err(PluginError::TrustStoreCorrupt(format!(
                    "plugin {id:?} has sidecar-only capability {cap:?} on level wasm"
                )));
            }
            _ => {}
        }
    }
    for host in &record.granted_net_hosts {
        let normalized = validate_hostname(host)
            .map_err(|err| PluginError::TrustStoreCorrupt(format!("plugin {id:?}: {err}")))?;
        if normalized != *host {
            return Err(PluginError::TrustStoreCorrupt(format!(
                "plugin {id:?} granted_net_hosts entry {host:?} must be lowercase"
            )));
        }
    }
    if !record.granted_net_hosts.is_empty()
        && !record.granted_capabilities.contains(&Capability::NetHosts)
    {
        return Err(PluginError::TrustStoreCorrupt(format!(
            "plugin {id:?} grants net_hosts without \"net.hosts\" capability"
        )));
    }
    if record.granted_level != PluginLevel::Sidecar {
        if record.native_exec_trusted {
            return Err(PluginError::TrustStoreCorrupt(format!(
                "plugin {id:?} has native_exec_trusted set on non-sidecar level {}",
                record.granted_level
            )));
        }
        if !record.sidecar_pins.is_empty() {
            return Err(PluginError::TrustStoreCorrupt(format!(
                "plugin {id:?} has sidecar_pins set on non-sidecar level {}",
                record.granted_level
            )));
        }
    } else if record.consent_granted && !record.native_exec_trusted {
        return Err(PluginError::TrustStoreCorrupt(format!(
            "plugin {id:?} has sidecar consent_granted without native_exec_trusted"
        )));
    }
    for target in record.sidecar_pins.keys() {
        validate_target_triple(target)
            .map_err(|err| PluginError::TrustStoreCorrupt(format!("plugin {id:?}: {err}")))?;
    }
    if let Some(sig) = &record.signature {
        validate_trusted_signature(sig)
            .map_err(|err| PluginError::TrustStoreCorrupt(format!("plugin {id:?}: {err}")))?;
    }
    Ok(())
}

fn validate_trusted_signature(sig: &TrustedSignature) -> Result<(), PluginError> {
    if sig.algorithm != "ed25519" {
        return Err(PluginError::InvalidField {
            field: "signature.algorithm".into(),
            reason: format!(
                "unsupported signature algorithm {:?}; expected \"ed25519\"",
                sig.algorithm
            ),
        });
    }
    if sig.key_id.trim().is_empty() || sig.key_id.chars().any(char::is_control) {
        return Err(PluginError::InvalidField {
            field: "signature.key_id".into(),
            reason: "invalid signature key_id".into(),
        });
    }
    if sig.value.trim().is_empty() || sig.value.chars().any(char::is_control) {
        return Err(PluginError::InvalidField {
            field: "signature.value".into(),
            reason: "invalid signature value".into(),
        });
    }
    if sig.verified {
        return Err(PluginError::InvalidField {
            field: "signature.verified".into(),
            reason: "signature.verified cannot be true before cryptographic Ed25519 verification is implemented (EQ4)".into(),
        });
    }
    Ok(())
}

pub(crate) fn validate_target_triple(target: &str) -> Result<(), PluginError> {
    let Some((os, arch)) = target.split_once('-') else {
        return Err(PluginError::InvalidField {
            field: "sidecar.target".into(),
            reason: format!("invalid target {target:?}: expected <os>-<arch>"),
        });
    };
    let ok_os = !os.is_empty()
        && os.len() <= 32
        && os
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let ok_arch = !arch.is_empty()
        && arch.len() <= 32
        && arch
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if !ok_os || !ok_arch {
        return Err(PluginError::InvalidField {
            field: "sidecar.target".into(),
            reason: format!("invalid target {target:?}: expected <os>-<arch>"),
        });
    }
    Ok(())
}

fn validate_hostname(host: &str) -> Result<String, PluginError> {
    if host.is_empty() || host.len() > MAX_HOSTNAME_BYTES || !host.is_ascii() {
        return Err(PluginError::InvalidField {
            field: "net.hosts".into(),
            reason: format!("invalid hostname {host:?}"),
        });
    }
    let normalized = host.to_ascii_lowercase();
    for label in normalized.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty()
            || bytes.len() > 63
            || bytes[0] == b'-'
            || bytes[bytes.len() - 1] == b'-'
            || !bytes
                .iter()
                .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(PluginError::InvalidField {
                field: "net.hosts".into(),
                reason: format!("invalid hostname {host:?}"),
            });
        }
    }
    Ok(normalized)
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn deserialize_unique_map<'de, D, K, V>(deserializer: D) -> Result<BTreeMap<K, V>, D::Error>
where
    D: Deserializer<'de>,
    K: Ord + fmt::Debug + Deserialize<'de>,
    V: Deserialize<'de>,
{
    struct UniqueMapVisitor<K, V>(std::marker::PhantomData<(K, V)>);

    impl<'de, K, V> Visitor<'de> for UniqueMapVisitor<K, V>
    where
        K: Ord + fmt::Debug + Deserialize<'de>,
        V: Deserialize<'de>,
    {
        type Value = BTreeMap<K, V>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a map with unique keys")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<K, V>()? {
                if out.contains_key(&key) {
                    return Err(de::Error::custom(format!("duplicate map key {key:?}")));
                }
                out.insert(key, value);
            }
            Ok(out)
        }
    }

    deserializer.deserialize_map(UniqueMapVisitor(std::marker::PhantomData))
}

fn deserialize_unique_set<'de, D, T>(deserializer: D) -> Result<BTreeSet<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Ord + fmt::Debug + Deserialize<'de>,
{
    struct UniqueSetVisitor<T>(std::marker::PhantomData<T>);

    impl<'de, T> Visitor<'de> for UniqueSetVisitor<T>
    where
        T: Ord + fmt::Debug + Deserialize<'de>,
    {
        type Value = BTreeSet<T>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a set with unique elements")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = BTreeSet::new();
            while let Some(item) = seq.next_element::<T>()? {
                if !out.insert(item) {
                    return Err(de::Error::custom("duplicate set element"));
                }
            }
            Ok(out)
        }
    }

    deserializer.deserialize_seq(UniqueSetVisitor(std::marker::PhantomData))
}
