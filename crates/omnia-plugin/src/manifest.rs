//! Plugin manifest schema (`schema = 1`), identifiers, levels, capabilities and contributions
//! (`EK1`, `EK2`, `EK4`, `EK5`, `EK12`, `ED8`, `ED12`, `EQ4`, `EQ5`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::archive::{ArchiveLimits, MAX_PATH_DEPTH, check_relative_path};
use crate::error::PluginError;

/// Supported `plugin.toml` schema version (`EK1`).
pub const SCHEMA_VERSION: i64 = 1;

/// Host WIT / IPC API version advertised by this build (`EK12`).
pub const HOST_API_VERSION: (u32, u32, u32) = (0, 1, 0);

/// Default Level 1 Wasm linear memory cap in MiB (`EK5`).
pub const DEFAULT_WASM_MEMORY_MIB: u32 = 64;

/// Maximum Level 1 Wasm linear memory a manifest may request in MiB (`EK5`).
pub const MAX_WASM_MEMORY_MIB: u32 = 256;

/// Default relative path of the Wasm component inside a Level 1 plugin (`ED8`).
pub const DEFAULT_WASM_MODULE: &str = "wasm/plugin.wasm";

const MAX_PLUGIN_ID_BYTES: usize = 128;
const MIN_PLUGIN_ID_BYTES: usize = 3;
const MAX_ID_SEGMENT_BYTES: usize = 32;
const MIN_ID_SEGMENTS: usize = 2;
const MAX_ID_SEGMENTS: usize = 6;
const MAX_LOCAL_ID_BYTES: usize = 64;
const MAX_NAME_BYTES: usize = 128;
const MAX_VERSION_BYTES: usize = 64;
const MAX_DESCRIPTION_BYTES: usize = 2048;
const MAX_METADATA_STRING_BYTES: usize = 256;
const MAX_CATEGORIES: usize = 16;
const MAX_CATEGORY_BYTES: usize = 32;
const MAX_NET_HOSTS: usize = 64;
const MAX_HOSTNAME_BYTES: usize = 253;
const MAX_CONTRIBUTIONS_PER_KIND: usize = 128;

/// Validated reverse-DNS plugin identifier (`EK2`).
///
/// Grammar: `^[a-z][a-z0-9-]{0,31}(\.[a-z][a-z0-9-]{0,31}){1,5}$`, total length `3..=128`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PluginId(Arc<str>);

impl PluginId {
    /// Parses and validates a canonical `EK2` plugin identifier.
    pub fn parse(text: &str) -> Result<Self, PluginError> {
        if !(MIN_PLUGIN_ID_BYTES..=MAX_PLUGIN_ID_BYTES).contains(&text.len()) || !text.is_ascii() {
            return Err(PluginError::InvalidPluginId(text.to_owned()));
        }
        let mut segment_count = 0usize;
        for segment in text.split('.') {
            segment_count += 1;
            if segment_count > MAX_ID_SEGMENTS {
                return Err(PluginError::InvalidPluginId(text.to_owned()));
            }
            let bytes = segment.as_bytes();
            if bytes.is_empty() || bytes.len() > MAX_ID_SEGMENT_BYTES {
                return Err(PluginError::InvalidPluginId(text.to_owned()));
            }
            if !bytes[0].is_ascii_lowercase() {
                return Err(PluginError::InvalidPluginId(text.to_owned()));
            }
            if !bytes[1..]
                .iter()
                .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            {
                return Err(PluginError::InvalidPluginId(text.to_owned()));
            }
        }
        if segment_count < MIN_ID_SEGMENTS {
            return Err(PluginError::InvalidPluginId(text.to_owned()));
        }
        Ok(Self(text.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns `true` when this id uses the reserved `omnia.*` or `org.omnia.*` prefix (`EK2`).
    ///
    /// Example and test fixtures use `example.omnia.*`, which is not reserved.
    pub fn is_reserved(&self) -> bool {
        self.0.starts_with("omnia.") || self.0.starts_with("org.omnia.")
    }

    /// Rejects reserved prefixes for non-bundled plugins (`EK2`).
    pub fn check_not_reserved(&self) -> Result<(), PluginError> {
        if self.is_reserved() {
            return Err(PluginError::ReservedPluginId(self.0.to_string()));
        }
        Ok(())
    }
}

impl FromStr for PluginId {
    type Err = PluginError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for PluginId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for PluginId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for PluginId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(de::Error::custom)
    }
}

/// Plugin-local identifier for a command, ERC rule, exporter, panel, overlay or workbench (`ED12`).
///
/// Grammar: `^[a-z][a-z0-9_-]{0,63}$`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocalId(Arc<str>);

impl LocalId {
    pub fn parse(text: &str) -> Result<Self, PluginError> {
        let bytes = text.as_bytes();
        if bytes.is_empty()
            || bytes.len() > MAX_LOCAL_ID_BYTES
            || !bytes[0].is_ascii_lowercase()
            || !bytes[1..]
                .iter()
                .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
        {
            return Err(PluginError::InvalidField {
                field: "id".into(),
                reason: format!("invalid local id {text:?}: expected [a-z][a-z0-9_-]{{0,63}}"),
            });
        }
        Ok(Self(text.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for LocalId {
    type Err = PluginError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for LocalId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for LocalId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for LocalId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(de::Error::custom)
    }
}

/// Plugin execution level (`ED1`, `ED2`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginLevel {
    /// Level 0: pure declarative content bundle (zero code execution).
    Bundle,
    /// Level 1: sandboxed WebAssembly Component Model plugin.
    Wasm,
    /// Level 2: out-of-process native sidecar workbench.
    Sidecar,
}

impl PluginLevel {
    /// Numeric level (`0`, `1`, or `2`).
    pub const fn level_number(self) -> u8 {
        match self {
            Self::Bundle => 0,
            Self::Wasm => 1,
            Self::Sidecar => 2,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bundle => "bundle",
            Self::Wasm => "wasm",
            Self::Sidecar => "sidecar",
        }
    }

    /// Archive safety limits applicable to this execution level (`EK3`).
    pub const fn archive_limits(self) -> ArchiveLimits {
        match self {
            Self::Bundle | Self::Wasm => ArchiveLimits::STANDARD,
            Self::Sidecar => ArchiveLimits::SIDECAR,
        }
    }
}

impl fmt::Display for PluginLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Finite capability vocabulary declared under `[permissions]` (`EK4`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Capability {
    BundleParts,
    BundleThemes,
    BundleTemplates,
    BundleKeymaps,
    DocRead,
    DocWrite,
    DocExtWrite,
    CircuitRead,
    ErcContribute,
    SimRead,
    UiActions,
    UiPanel,
    UiOverlay,
    UiWorkbench,
    FsWorkspaceRead,
    FsWorkspaceWrite,
    FsExport,
    NetHosts,
    SidecarExec,
    SidecarSurface,
}

impl Capability {
    /// All `EK4` capabilities in canonical declaration order.
    pub const ALL: &'static [Self] = &[
        Self::BundleParts,
        Self::BundleThemes,
        Self::BundleTemplates,
        Self::BundleKeymaps,
        Self::DocRead,
        Self::DocWrite,
        Self::DocExtWrite,
        Self::CircuitRead,
        Self::ErcContribute,
        Self::SimRead,
        Self::UiActions,
        Self::UiPanel,
        Self::UiOverlay,
        Self::UiWorkbench,
        Self::FsWorkspaceRead,
        Self::FsWorkspaceWrite,
        Self::FsExport,
        Self::NetHosts,
        Self::SidecarExec,
        Self::SidecarSurface,
    ];

    /// Canonical dotted identifier used in `plugin.toml` (`EK4`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BundleParts => "bundle.parts",
            Self::BundleThemes => "bundle.themes",
            Self::BundleTemplates => "bundle.templates",
            Self::BundleKeymaps => "bundle.keymaps",
            Self::DocRead => "doc.read",
            Self::DocWrite => "doc.write",
            Self::DocExtWrite => "doc.ext.write",
            Self::CircuitRead => "circuit.read",
            Self::ErcContribute => "erc.contribute",
            Self::SimRead => "sim.read",
            Self::UiActions => "ui.actions",
            Self::UiPanel => "ui.panel",
            Self::UiOverlay => "ui.overlay",
            Self::UiWorkbench => "ui.workbench",
            Self::FsWorkspaceRead => "fs.workspace.read",
            Self::FsWorkspaceWrite => "fs.workspace.write",
            Self::FsExport => "fs.export",
            Self::NetHosts => "net.hosts",
            Self::SidecarExec => "sidecar.exec",
            Self::SidecarSurface => "sidecar.surface",
        }
    }

    /// Returns `true` for Level 0 declarative bundle capabilities.
    pub const fn is_bundle_capability(self) -> bool {
        matches!(
            self,
            Self::BundleParts | Self::BundleThemes | Self::BundleTemplates | Self::BundleKeymaps
        )
    }

    /// Returns `true` for Level 2 sidecar-only capabilities (`EK4`).
    pub const fn is_sidecar_only(self) -> bool {
        matches!(self, Self::SidecarExec | Self::SidecarSurface)
    }
}

impl FromStr for Capability {
    type Err = PluginError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "bundle.parts" => Ok(Self::BundleParts),
            "bundle.themes" => Ok(Self::BundleThemes),
            "bundle.templates" => Ok(Self::BundleTemplates),
            "bundle.keymaps" => Ok(Self::BundleKeymaps),
            "doc.read" => Ok(Self::DocRead),
            "doc.write" => Ok(Self::DocWrite),
            "doc.ext.write" => Ok(Self::DocExtWrite),
            "circuit.read" => Ok(Self::CircuitRead),
            "erc.contribute" => Ok(Self::ErcContribute),
            "sim.read" => Ok(Self::SimRead),
            "ui.actions" => Ok(Self::UiActions),
            "ui.panel" => Ok(Self::UiPanel),
            "ui.overlay" => Ok(Self::UiOverlay),
            "ui.workbench" => Ok(Self::UiWorkbench),
            "fs.workspace.read" => Ok(Self::FsWorkspaceRead),
            "fs.workspace.write" => Ok(Self::FsWorkspaceWrite),
            "fs.export" => Ok(Self::FsExport),
            "net.hosts" => Ok(Self::NetHosts),
            "sidecar.exec" => Ok(Self::SidecarExec),
            "sidecar.surface" => Ok(Self::SidecarSurface),
            _ => Err(PluginError::InvalidField {
                field: "permissions.capabilities".into(),
                reason: format!("unknown capability {s:?}"),
            }),
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for Capability {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Capability {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::from_str(&raw).map_err(de::Error::custom)
    }
}

/// Parsed host API requirement from `plugin.toml` (`EK12`), e.g. `"^0.1"` or `"0.1.0"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ApiRequirement {
    pub caret: bool,
    pub major: u32,
    pub minor: u32,
    pub patch: Option<u32>,
}

impl ApiRequirement {
    /// Parses an `api` version requirement (`^M.m`, `^M.m.p`, `M.m`, or `M.m.p`).
    pub fn parse(text: &str) -> Result<Self, PluginError> {
        let (caret, rest) = match text.strip_prefix('^') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let parts: Vec<&str> = rest.split('.').collect();
        if !(2..=3).contains(&parts.len()) {
            return Err(invalid(
                "api",
                format!("invalid API requirement {text:?}; expected e.g. \"^0.1\""),
            ));
        }
        let parse_num = |s: &str| -> Result<u32, PluginError> {
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid(
                    "api",
                    format!("invalid API version number in {text:?}"),
                ));
            }
            s.parse::<u32>()
                .map_err(|_| invalid("api", format!("API version overflow in {text:?}")))
        };
        let major = parse_num(parts[0])?;
        let minor = parse_num(parts[1])?;
        let patch = match parts.get(2) {
            Some(p) => Some(parse_num(p)?),
            None => None,
        };
        Ok(Self {
            caret,
            major,
            minor,
            patch,
        })
    }

    /// Returns whether a host implementing `(major, minor, patch)` satisfies this requirement.
    pub const fn matches(self, major: u32, minor: u32, patch: u32) -> bool {
        if !self.caret {
            return match self.patch {
                Some(p) => major == self.major && minor == self.minor && patch == p,
                None => major == self.major && minor == self.minor,
            };
        }
        let min_patch = match self.patch {
            Some(p) => p,
            None => 0,
        };
        if self.major > 0 {
            major == self.major
                && (minor > self.minor || (minor == self.minor && patch >= min_patch))
        } else if self.minor > 0 {
            major == 0 && minor == self.minor && patch >= min_patch
        } else {
            major == 0
                && minor == 0
                && match self.patch {
                    Some(p) => patch == p,
                    None => true,
                }
        }
    }
}

impl fmt::Display for ApiRequirement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.caret {
            f.write_str("^")?;
        }
        match self.patch {
            Some(patch) => write!(f, "{}.{}.{}", self.major, self.minor, patch),
            None => write!(f, "{}.{}", self.major, self.minor),
        }
    }
}

impl FromStr for ApiRequirement {
    type Err = PluginError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for ApiRequirement {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for ApiRequirement {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(de::Error::custom)
    }
}

/// Validated `[permissions]` block (`EK4`, `EK5`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionsDecl {
    pub capabilities: BTreeSet<Capability>,
    pub net_hosts: BTreeSet<String>,
    pub memory_mib: Option<u32>,
}

/// Level 1 Wasm entry point override (`ED8`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasmEntryDecl {
    pub module: String,
}

/// Level 2 sidecar executable table keyed by `<os>-<arch>` target (`ED8`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarEntryDecl {
    pub targets: BTreeMap<String, String>,
}

/// Reserved optional publisher signature metadata (`EQ4`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureDecl {
    pub algorithm: String,
    pub key_id: String,
    pub value: String,
}

/// Level 0 declarative content bundle paths (`ED8`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleContributions {
    pub parts: BTreeSet<String>,
    pub themes: BTreeSet<String>,
    pub templates: BTreeSet<String>,
    pub keymaps: BTreeSet<String>,
}

/// Declared user-invoked command contribution.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CommandDecl {
    pub id: LocalId,
    pub title: String,
    pub description: String,
}

/// Declared custom ERC rule contribution (`EINV13`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ErcRuleDecl {
    pub id: LocalId,
    pub title: String,
    pub description: String,
}

/// Declared exporter contribution (BOM, netlist, etc.).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ExporterDecl {
    pub id: LocalId,
    pub title: String,
    pub extension: String,
}

/// Declared declarative UI panel contribution.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PanelDecl {
    pub id: LocalId,
    pub title: String,
}

/// Declared read-only schematic 2D overlay contribution.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct OverlayDecl {
    pub id: LocalId,
    pub title: String,
}

/// Declared mode/tab workbench contribution (`ED3`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WorkbenchDecl {
    pub id: LocalId,
    pub title: String,
    pub surface: bool,
}

/// All static contributions declared by a plugin manifest (canonical sorted order, `EINV9`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContributionDecl {
    pub bundles: BundleContributions,
    pub commands: Vec<CommandDecl>,
    pub erc: Vec<ErcRuleDecl>,
    pub exporters: Vec<ExporterDecl>,
    pub panels: Vec<PanelDecl>,
    pub overlays: Vec<OverlayDecl>,
    pub workbenches: Vec<WorkbenchDecl>,
}

/// Policy options controlling manifest validation (`EK2`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ManifestOptions {
    /// Allows reserved `omnia.*` and `org.omnia.*` plugin IDs (for bundled plugins or explicit
    /// dev-mode overrides only, `EK2`). Defaults to `false`.
    pub allow_reserved_ids: bool,
}

/// Validated, canonically ordered `plugin.toml` manifest (`schema = 1`, `EK1`–`EK4`, `EINV9`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub schema: i64,
    pub id: PluginId,
    pub name: String,
    pub version: String,
    pub api: ApiRequirement,
    pub level: PluginLevel,
    pub description: String,
    pub author: Option<String>,
    pub license: Option<String>,
    pub homepage: Option<String>,
    pub repository: Option<String>,
    pub categories: BTreeSet<String>,
    pub wasm: Option<WasmEntryDecl>,
    pub sidecar: Option<SidecarEntryDecl>,
    pub signature: Option<SignatureDecl>,
    pub permissions: PermissionsDecl,
    pub contributions: ContributionDecl,
}

impl PluginManifest {
    /// Parses and validates `plugin.toml` text into a canonical `PluginManifest`, rejecting
    /// reserved `omnia.*` and `org.omnia.*` plugin IDs (`EK2`).
    pub fn parse(text: &str) -> Result<Self, PluginError> {
        Self::parse_with_options(text, ManifestOptions::default())
    }

    /// Parses and validates `plugin.toml` text under explicit [`ManifestOptions`].
    pub fn parse_with_options(text: &str, options: ManifestOptions) -> Result<Self, PluginError> {
        let raw = parse_raw_manifest(text)?;

        let id = PluginId::parse(&raw.id)?;
        if !options.allow_reserved_ids {
            id.check_not_reserved()?;
        }
        validate_display_line("name", &raw.name, MAX_NAME_BYTES, true)?;
        validate_semver("version", &raw.version)?;
        let api = ApiRequirement::parse(&raw.api)?;
        validate_display_multiline("description", &raw.description, MAX_DESCRIPTION_BYTES)?;

        if let Some(author) = &raw.author {
            validate_display_line("author", author, MAX_METADATA_STRING_BYTES, true)?;
        }
        if let Some(license) = &raw.license {
            validate_display_line("license", license, MAX_NAME_BYTES, true)?;
        }
        if let Some(homepage) = &raw.homepage {
            validate_url("homepage", homepage)?;
        }
        if let Some(repository) = &raw.repository {
            validate_url("repository", repository)?;
        }

        if raw.categories.len() > MAX_CATEGORIES {
            return Err(invalid(
                "categories",
                format!(
                    "limit is {MAX_CATEGORIES} entries, got {}",
                    raw.categories.len()
                ),
            ));
        }
        let mut categories = BTreeSet::new();
        for cat in raw.categories {
            validate_category(&cat)?;
            categories.insert(cat);
        }

        let wasm = match raw.wasm {
            Some(entry) => {
                if raw.level != PluginLevel::Wasm {
                    return Err(invalid(
                        "wasm",
                        "only level = \"wasm\" plugins may declare [wasm]",
                    ));
                }
                check_relative_path(&entry.module, MAX_PATH_DEPTH)?;
                if !entry.module.ends_with(".wasm") {
                    return Err(invalid(
                        "wasm.module",
                        "module path must end with \".wasm\"",
                    ));
                }
                Some(WasmEntryDecl {
                    module: entry.module,
                })
            }
            None => None,
        };

        let sidecar = match raw.sidecar {
            Some(entry) => {
                if raw.level != PluginLevel::Sidecar {
                    return Err(invalid(
                        "sidecar",
                        "only level = \"sidecar\" plugins may declare [sidecar]",
                    ));
                }
                if entry.targets.is_empty() {
                    return Err(invalid(
                        "sidecar.targets",
                        "sidecar plugin must declare at least one target",
                    ));
                }
                let mut targets = BTreeMap::new();
                for (target, exe) in entry.targets {
                    validate_target_triple(&target)?;
                    let full = format!("bin/{target}/{exe}");
                    check_relative_path(&full, MAX_PATH_DEPTH)?;
                    check_relative_path(&exe, MAX_PATH_DEPTH)?;
                    targets.insert(target, exe);
                }
                Some(SidecarEntryDecl { targets })
            }
            None => {
                if raw.level == PluginLevel::Sidecar {
                    return Err(invalid(
                        "sidecar",
                        "level = \"sidecar\" plugins must declare [sidecar.targets]",
                    ));
                }
                None
            }
        };

        let signature = match raw.signature {
            Some(sig) => {
                if sig.algorithm != "ed25519" {
                    return Err(invalid(
                        "signature.algorithm",
                        format!(
                            "unsupported signature algorithm {:?}; expected \"ed25519\"",
                            sig.algorithm
                        ),
                    ));
                }
                validate_display_line("signature.key_id", &sig.key_id, MAX_NAME_BYTES, true)?;
                validate_display_line(
                    "signature.value",
                    &sig.value,
                    MAX_METADATA_STRING_BYTES,
                    true,
                )?;
                Some(SignatureDecl {
                    algorithm: sig.algorithm,
                    key_id: sig.key_id,
                    value: sig.value,
                })
            }
            None => None,
        };

        let permissions = validate_permissions(raw.level, raw.permissions)?;
        let contributions = validate_contributions(raw.level, &permissions, raw.contributions)?;

        Ok(Self {
            schema: raw.schema,
            id,
            name: raw.name,
            version: raw.version,
            api,
            level: raw.level,
            description: raw.description,
            author: raw.author,
            license: raw.license,
            homepage: raw.homepage,
            repository: raw.repository,
            categories,
            wasm,
            sidecar,
            signature,
            permissions,
            contributions,
        })
    }

    /// Returns the validated `EK12` API version requirement.
    pub const fn api_requirement(&self) -> ApiRequirement {
        self.api
    }

    /// Returns whether this plugin's `api` requirement matches `HOST_API_VERSION` (`EK12`).
    pub const fn is_api_compatible_with_host(&self) -> bool {
        let (major, minor, patch) = HOST_API_VERSION;
        self.api.matches(major, minor, patch)
    }

    /// Returns the relative path to the Wasm component for Level 1 plugins (`ED8`).
    pub fn wasm_module_path(&self) -> Option<&str> {
        if self.level != PluginLevel::Wasm {
            return None;
        }
        Some(
            self.wasm
                .as_ref()
                .map_or(DEFAULT_WASM_MODULE, |w| w.module.as_str()),
        )
    }

    /// Returns the relative archive path `"bin/<target>/<executable>"` for a Level 2 target (`ED8`).
    pub fn sidecar_executable_path(&self, target: &str) -> Option<String> {
        let exe = self.sidecar.as_ref()?.targets.get(target)?;
        Some(format!("bin/{target}/{exe}"))
    }

    /// Formats a conflict-free namespaced identifier `<plugin_id>:<local_id>` (`ED12`, `EINV13`).
    pub fn namespaced_id(&self, local_id: &LocalId) -> String {
        format!("{}:{}", self.id, local_id)
    }

    /// Returns the effective Level 1 Wasm linear memory cap in MiB (`EK5`).
    pub fn wasm_memory_mib(&self) -> Option<u32> {
        if self.level != PluginLevel::Wasm {
            return None;
        }
        Some(
            self.permissions
                .memory_mib
                .unwrap_or(DEFAULT_WASM_MEMORY_MIB),
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    schema: i64,
    id: String,
    name: String,
    version: String,
    api: String,
    level: PluginLevel,
    #[serde(default)]
    description: String,
    author: Option<String>,
    license: Option<String>,
    homepage: Option<String>,
    repository: Option<String>,
    #[serde(default)]
    categories: Vec<String>,
    wasm: Option<RawWasmEntry>,
    sidecar: Option<RawSidecarEntry>,
    signature: Option<RawSignature>,
    #[serde(default)]
    permissions: RawPermissions,
    #[serde(default)]
    contributions: RawContributions,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWasmEntry {
    module: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSidecarEntry {
    targets: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSignature {
    algorithm: String,
    key_id: String,
    value: String,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPermissions {
    #[serde(default)]
    capabilities: Vec<String>,
    #[serde(default)]
    net: RawNetPermissions,
    memory_mib: Option<u32>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNetPermissions {
    #[serde(default)]
    hosts: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawContributions {
    #[serde(default)]
    bundles: RawBundleContributions,
    #[serde(default)]
    commands: Vec<RawNamedContribution>,
    #[serde(default)]
    erc: Vec<RawNamedContribution>,
    #[serde(default)]
    exporters: Vec<RawExporterContribution>,
    #[serde(default)]
    panels: Vec<RawSimpleContribution>,
    #[serde(default)]
    overlays: Vec<RawSimpleContribution>,
    #[serde(default)]
    workbenches: Vec<RawWorkbenchContribution>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBundleContributions {
    #[serde(default)]
    parts: Vec<String>,
    #[serde(default)]
    themes: Vec<String>,
    #[serde(default)]
    templates: Vec<String>,
    #[serde(default)]
    keymaps: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNamedContribution {
    id: String,
    title: String,
    #[serde(default)]
    description: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawExporterContribution {
    id: String,
    title: String,
    extension: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSimpleContribution {
    id: String,
    title: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWorkbenchContribution {
    id: String,
    title: String,
    #[serde(default)]
    surface: bool,
}

fn parse_raw_manifest(text: &str) -> Result<RawManifest, PluginError> {
    #[derive(Deserialize)]
    struct Header {
        schema: i64,
    }
    match toml::from_str::<RawManifest>(text) {
        Ok(raw) => {
            if raw.schema != SCHEMA_VERSION {
                return Err(PluginError::UnsupportedSchemaVersion(raw.schema));
            }
            Ok(raw)
        }
        Err(error) => {
            // A future schema version may contain fields unknown to schema = 1.
            if let Ok(header) = toml::from_str::<Header>(text)
                && header.schema != SCHEMA_VERSION
            {
                return Err(PluginError::UnsupportedSchemaVersion(header.schema));
            }
            Err(PluginError::Toml(error))
        }
    }
}

fn validate_permissions(
    level: PluginLevel,
    raw: RawPermissions,
) -> Result<PermissionsDecl, PluginError> {
    let mut capabilities = BTreeSet::new();
    for cap_str in raw.capabilities {
        let cap = Capability::from_str(&cap_str)?;
        capabilities.insert(cap);
    }

    if raw.net.hosts.len() > MAX_NET_HOSTS {
        return Err(invalid(
            "permissions.net.hosts",
            format!(
                "limit is {MAX_NET_HOSTS} hosts, got {}",
                raw.net.hosts.len()
            ),
        ));
    }
    let mut net_hosts = BTreeSet::new();
    for host in raw.net.hosts {
        let normalized = validate_hostname(&host)?;
        net_hosts.insert(normalized);
    }

    if !net_hosts.is_empty() {
        capabilities.insert(Capability::NetHosts);
    } else if capabilities.contains(&Capability::NetHosts) {
        return Err(invalid(
            "permissions.net.hosts",
            "capability \"net.hosts\" requires a non-empty HTTPS host allow-list",
        ));
    }

    if let Some(mib) = raw.memory_mib {
        if level != PluginLevel::Wasm {
            return Err(invalid(
                "permissions.memory_mib",
                "only level = \"wasm\" plugins may request linear memory_mib",
            ));
        }
        if mib == 0 || mib > MAX_WASM_MEMORY_MIB {
            return Err(invalid(
                "permissions.memory_mib",
                format!("must be in 1..={MAX_WASM_MEMORY_MIB}, got {mib}"),
            ));
        }
    }

    match level {
        PluginLevel::Bundle => {
            for cap in &capabilities {
                if !cap.is_bundle_capability() {
                    return Err(invalid(
                        "permissions.capabilities",
                        format!(
                            "level = \"bundle\" plugins may only declare bundle.* capabilities, not {cap:?}"
                        ),
                    ));
                }
            }
        }
        PluginLevel::Wasm => {
            for cap in &capabilities {
                if cap.is_sidecar_only() {
                    return Err(invalid(
                        "permissions.capabilities",
                        format!("capability {cap:?} is restricted to level = \"sidecar\" plugins"),
                    ));
                }
            }
        }
        PluginLevel::Sidecar => {
            if !capabilities.contains(&Capability::SidecarExec) {
                return Err(invalid(
                    "permissions.capabilities",
                    "level = \"sidecar\" plugins must declare \"sidecar.exec\"",
                ));
            }
        }
    }

    Ok(PermissionsDecl {
        capabilities,
        net_hosts,
        memory_mib: raw.memory_mib,
    })
}

fn validate_contributions(
    level: PluginLevel,
    perms: &PermissionsDecl,
    raw: RawContributions,
) -> Result<ContributionDecl, PluginError> {
    let bundles = BundleContributions {
        parts: validate_bundle_paths(
            "contributions.bundles.parts",
            raw.bundles.parts,
            perms,
            Capability::BundleParts,
        )?,
        themes: validate_bundle_paths(
            "contributions.bundles.themes",
            raw.bundles.themes,
            perms,
            Capability::BundleThemes,
        )?,
        templates: validate_bundle_paths(
            "contributions.bundles.templates",
            raw.bundles.templates,
            perms,
            Capability::BundleTemplates,
        )?,
        keymaps: validate_bundle_paths(
            "contributions.bundles.keymaps",
            raw.bundles.keymaps,
            perms,
            Capability::BundleKeymaps,
        )?,
    };

    if !raw.commands.is_empty() && level == PluginLevel::Bundle {
        return Err(invalid(
            "contributions.commands",
            "level = \"bundle\" plugins cannot declare executable commands",
        ));
    }
    let commands = collect_unique_sorted(
        "contributions.commands",
        raw.commands,
        |item| {
            let id = LocalId::parse(&item.id)?;
            validate_display_line(
                "contributions.commands.title",
                &item.title,
                MAX_NAME_BYTES,
                true,
            )?;
            validate_display_multiline(
                "contributions.commands.description",
                &item.description,
                MAX_DESCRIPTION_BYTES,
            )?;
            Ok(CommandDecl {
                id,
                title: item.title,
                description: item.description,
            })
        },
        |item| &item.id,
    )?;

    if !raw.erc.is_empty() && !perms.capabilities.contains(&Capability::ErcContribute) {
        return Err(invalid(
            "contributions.erc",
            "declaring ERC rules requires capability \"erc.contribute\"",
        ));
    }
    let erc = collect_unique_sorted(
        "contributions.erc",
        raw.erc,
        |item| {
            let id = LocalId::parse(&item.id)?;
            validate_display_line("contributions.erc.title", &item.title, MAX_NAME_BYTES, true)?;
            validate_display_multiline(
                "contributions.erc.description",
                &item.description,
                MAX_DESCRIPTION_BYTES,
            )?;
            Ok(ErcRuleDecl {
                id,
                title: item.title,
                description: item.description,
            })
        },
        |item| &item.id,
    )?;

    if !raw.exporters.is_empty() && !perms.capabilities.contains(&Capability::FsExport) {
        return Err(invalid(
            "contributions.exporters",
            "declaring exporters requires capability \"fs.export\"",
        ));
    }
    let exporters = collect_unique_sorted(
        "contributions.exporters",
        raw.exporters,
        |item| {
            let id = LocalId::parse(&item.id)?;
            validate_display_line(
                "contributions.exporters.title",
                &item.title,
                MAX_NAME_BYTES,
                true,
            )?;
            validate_extension(&item.extension)?;
            Ok(ExporterDecl {
                id,
                title: item.title,
                extension: item.extension,
            })
        },
        |item| &item.id,
    )?;

    if !raw.panels.is_empty() && !perms.capabilities.contains(&Capability::UiPanel) {
        return Err(invalid(
            "contributions.panels",
            "declaring UI panels requires capability \"ui.panel\"",
        ));
    }
    let panels = collect_unique_sorted(
        "contributions.panels",
        raw.panels,
        |item| {
            let id = LocalId::parse(&item.id)?;
            validate_display_line(
                "contributions.panels.title",
                &item.title,
                MAX_NAME_BYTES,
                true,
            )?;
            Ok(PanelDecl {
                id,
                title: item.title,
            })
        },
        |item| &item.id,
    )?;

    if !raw.overlays.is_empty() && !perms.capabilities.contains(&Capability::UiOverlay) {
        return Err(invalid(
            "contributions.overlays",
            "declaring schematic overlays requires capability \"ui.overlay\"",
        ));
    }
    let overlays = collect_unique_sorted(
        "contributions.overlays",
        raw.overlays,
        |item| {
            let id = LocalId::parse(&item.id)?;
            validate_display_line(
                "contributions.overlays.title",
                &item.title,
                MAX_NAME_BYTES,
                true,
            )?;
            Ok(OverlayDecl {
                id,
                title: item.title,
            })
        },
        |item| &item.id,
    )?;

    if !raw.workbenches.is_empty() && !perms.capabilities.contains(&Capability::UiWorkbench) {
        return Err(invalid(
            "contributions.workbenches",
            "declaring workbenches requires capability \"ui.workbench\"",
        ));
    }
    let workbenches = collect_unique_sorted(
        "contributions.workbenches",
        raw.workbenches,
        |item| {
            let id = LocalId::parse(&item.id)?;
            validate_display_line(
                "contributions.workbenches.title",
                &item.title,
                MAX_NAME_BYTES,
                true,
            )?;
            if item.surface && !perms.capabilities.contains(&Capability::SidecarSurface) {
                return Err(invalid(
                    "contributions.workbenches.surface",
                    "surface workbenches require capability \"sidecar.surface\"",
                ));
            }
            Ok(WorkbenchDecl {
                id,
                title: item.title,
                surface: item.surface,
            })
        },
        |item| &item.id,
    )?;

    Ok(ContributionDecl {
        bundles,
        commands,
        erc,
        exporters,
        panels,
        overlays,
        workbenches,
    })
}

fn validate_bundle_paths(
    field: &str,
    paths: Vec<String>,
    perms: &PermissionsDecl,
    required_cap: Capability,
) -> Result<BTreeSet<String>, PluginError> {
    if paths.is_empty() {
        return Ok(BTreeSet::new());
    }
    if !perms.capabilities.contains(&required_cap) {
        return Err(invalid(
            field,
            format!("declaring bundle assets requires capability \"{required_cap}\""),
        ));
    }
    if paths.len() > MAX_CONTRIBUTIONS_PER_KIND {
        return Err(invalid(
            field,
            format!(
                "limit is {MAX_CONTRIBUTIONS_PER_KIND} entries, got {}",
                paths.len()
            ),
        ));
    }
    let mut set = BTreeSet::new();
    for path in paths {
        check_relative_path(&path, MAX_PATH_DEPTH)?;
        if !path.starts_with("assets/") {
            return Err(invalid(
                field,
                format!("bundle path {path:?} must live under \"assets/\""),
            ));
        }
        set.insert(path);
    }
    Ok(set)
}

fn collect_unique_sorted<Raw, Out>(
    field: &str,
    raw: Vec<Raw>,
    convert: impl Fn(Raw) -> Result<Out, PluginError>,
    id_of: impl Fn(&Out) -> &LocalId,
) -> Result<Vec<Out>, PluginError>
where
    Out: Ord,
{
    if raw.len() > MAX_CONTRIBUTIONS_PER_KIND {
        return Err(invalid(
            field,
            format!(
                "limit is {MAX_CONTRIBUTIONS_PER_KIND} entries, got {}",
                raw.len()
            ),
        ));
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let converted = convert(item)?;
        let id = id_of(&converted).clone();
        if !seen.insert(id.clone()) {
            return Err(invalid(
                field,
                format!("duplicate local contribution id {id:?}"),
            ));
        }
        out.push(converted);
    }
    out.sort();
    Ok(out)
}

fn validate_display_line(
    field: &str,
    value: &str,
    max_bytes: usize,
    require_non_empty: bool,
) -> Result<(), PluginError> {
    if require_non_empty && value.trim().is_empty() {
        return Err(invalid(field, "must not be empty"));
    }
    if value.len() > max_bytes {
        return Err(invalid(
            field,
            format!("limit is {max_bytes} bytes, got {}", value.len()),
        ));
    }
    if value.chars().any(char::is_control) {
        return Err(invalid(field, "control characters are not allowed"));
    }
    Ok(())
}

fn validate_display_multiline(
    field: &str,
    value: &str,
    max_bytes: usize,
) -> Result<(), PluginError> {
    if value.len() > max_bytes {
        return Err(invalid(
            field,
            format!("limit is {max_bytes} bytes, got {}", value.len()),
        ));
    }
    if value.chars().any(|c| c.is_control() && c != '\n') {
        return Err(invalid(
            field,
            "control characters other than LF are not allowed",
        ));
    }
    Ok(())
}

fn validate_semver(field: &str, value: &str) -> Result<(), PluginError> {
    validate_display_line(field, value, MAX_VERSION_BYTES, true)?;
    let (core, _) = value.split_once('+').unwrap_or((value, ""));
    let (core, _) = core.split_once('-').unwrap_or((core, ""));
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(invalid(
            field,
            format!("invalid semantic version {value:?}; expected MAJOR.MINOR.PATCH"),
        ));
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    {
        return Err(invalid(
            field,
            format!("invalid characters in semantic version {value:?}"),
        ));
    }
    Ok(())
}

fn validate_url(field: &str, value: &str) -> Result<(), PluginError> {
    validate_display_line(field, value, MAX_METADATA_STRING_BYTES, true)?;
    if !value.starts_with("https://")
        || value.len() <= "https://".len()
        || value.contains(char::is_whitespace)
    {
        return Err(invalid(field, "must be a valid https:// URL"));
    }
    Ok(())
}

fn validate_category(cat: &str) -> Result<(), PluginError> {
    let bytes = cat.as_bytes();
    if bytes.is_empty()
        || bytes.len() > MAX_CATEGORY_BYTES
        || !bytes[0].is_ascii_lowercase()
        || !bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(invalid(
            "categories",
            format!("invalid category {cat:?}: expected [a-z][a-z0-9-]{{0,31}}"),
        ));
    }
    Ok(())
}

fn validate_target_triple(target: &str) -> Result<(), PluginError> {
    let Some((os, arch)) = target.split_once('-') else {
        return Err(invalid(
            "sidecar.targets",
            format!("invalid target {target:?}: expected <os>-<arch>"),
        ));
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
        return Err(invalid(
            "sidecar.targets",
            format!("invalid target {target:?}: expected <os>-<arch>"),
        ));
    }
    Ok(())
}

fn validate_extension(ext: &str) -> Result<(), PluginError> {
    if ext.is_empty()
        || ext.len() > 16
        || !ext
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return Err(invalid(
            "contributions.exporters.extension",
            format!("invalid file extension {ext:?}: expected lowercase ASCII alphanumerics"),
        ));
    }
    Ok(())
}

fn validate_hostname(host: &str) -> Result<String, PluginError> {
    if host.is_empty() || host.len() > MAX_HOSTNAME_BYTES || !host.is_ascii() {
        return Err(invalid(
            "permissions.net.hosts",
            format!("invalid hostname {host:?}"),
        ));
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
            return Err(invalid(
                "permissions.net.hosts",
                format!("invalid hostname {host:?}"),
            ));
        }
    }
    Ok(normalized)
}

fn invalid(field: impl Into<String>, reason: impl Into<String>) -> PluginError {
    PluginError::InvalidField {
        field: field.into(),
        reason: reason.into(),
    }
}
