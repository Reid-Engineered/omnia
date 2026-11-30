//! Error types for plugin manifest parsing, archive validation, packing, trust store, and
//! lifecycle registry (`EK1`–`EK4`, `EK11`, `EK12`, `ED7`, `EINV8`, `EINV10`).

use std::fmt;
use std::io;

use zip::result::ZipError;

use crate::manifest::SCHEMA_VERSION;
use crate::trust::TRUST_STORE_SCHEMA_VERSION;

/// Error returned while parsing a plugin manifest, loading/packing a `.oplugin` source, verifying
/// trust/consent state, or managing the plugin lifecycle registry.
#[derive(Debug)]
pub enum PluginError {
    Io(io::Error),
    Zip(ZipError),
    InvalidContainer(&'static str),
    UnsafePath(String),
    PathTooDeep {
        path: String,
        depth: usize,
        max: usize,
    },
    Link(String),
    DuplicatePath(String),
    MissingEntry(String),
    ArchiveTooLarge {
        limit: u64,
        actual: u64,
    },
    TooManyEntries {
        limit: usize,
    },
    EntryTooLarge {
        path: String,
        limit: u64,
        actual: u64,
    },
    TotalTooLarge {
        limit: u64,
        actual: u64,
    },
    ExpansionRatio {
        path: String,
        max_ratio: u64,
    },
    SizeMismatch(String),
    CorruptEntry {
        path: String,
        error: io::Error,
    },
    NotUtf8 {
        path: String,
        offset: usize,
    },
    Toml(toml::de::Error),
    UnsupportedSchemaVersion(i64),
    InvalidPluginId(String),
    ReservedPluginId(String),
    InvalidField {
        field: String,
        reason: String,
    },
    /// `plugin-trust.ron` uses an unsupported schema version (`EK11`, `ED7`).
    UnsupportedTrustSchemaVersion(u32),
    /// `plugin-trust.ron` could not be parsed or violated semantic trust invariants.
    TrustStoreCorrupt(String),
    /// Workspace-local plugin belongs to a workspace that has not been explicitly trusted (`ED7`,
    /// `EINV8`).
    UntrustedWorkspace {
        plugin_id: String,
        workspace: String,
    },
    /// Plugin requires user capability consent, upgrade re-consent, or native-executable trust
    /// before enabling or launching (`ED7`, `EINV8`, `ETC-consent-gate`).
    ConsentRequired {
        plugin_id: String,
        reason: String,
    },
    /// Level 2 sidecar `bin/<os>-<arch>/` source tree or staged cache tree failed SHA-256 pin
    /// verification (`ED7`, `EINV8`, `ETC-sidecar-trust`).
    HashMismatch {
        plugin_id: String,
        target: String,
        expected: String,
        actual: String,
    },
    /// Plugin manifest `api` requirement is incompatible with the host API version (`EK12`).
    IncompatibleApi {
        plugin_id: String,
        required: String,
        host: String,
    },
    /// Level 2 sidecar plugin does not declare an executable for the requested host `<os>-<arch>`
    /// target.
    UnsupportedTarget {
        plugin_id: String,
        target: String,
    },
    /// Requested plugin identifier is not present in the registry.
    PluginNotFound(String),
    /// Requested lifecycle transition is not valid from the plugin's current state.
    InvalidLifecycleTransition {
        plugin_id: String,
        state: String,
        action: &'static str,
    },
    /// Duplicate `plugin_id` detected within the same discovery scope (`ED12`).
    DuplicatePluginInScope {
        plugin_id: String,
        scope: String,
        paths: Vec<String>,
    },
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Zip(error) => write!(f, "{error}"),
            Self::InvalidContainer(reason) => f.write_str(reason),
            Self::UnsafePath(path) => write!(f, "unsafe plugin path {path:?}"),
            Self::PathTooDeep { path, depth, max } => {
                write!(
                    f,
                    "plugin path {path:?} has depth {depth}, exceeding limit {max}"
                )
            }
            Self::Link(path) => write!(f, "links are not allowed in plugins: {path:?}"),
            Self::DuplicatePath(path) => write!(f, "duplicate plugin path {path:?}"),
            Self::MissingEntry(path) => write!(f, "missing plugin entry {path:?}"),
            Self::ArchiveTooLarge { limit, actual } => {
                write!(
                    f,
                    "plugin archive is {actual} bytes, exceeding limit of {limit} bytes"
                )
            }
            Self::TooManyEntries { limit } => {
                write!(f, "plugin archive exceeds {limit} entries")
            }
            Self::EntryTooLarge {
                path,
                limit,
                actual,
            } => write!(
                f,
                "plugin entry {path:?} is {actual} bytes, exceeding limit of {limit} bytes"
            ),
            Self::TotalTooLarge { limit, actual } => {
                write!(
                    f,
                    "plugin uncompressed total is {actual} bytes, exceeding limit of {limit} bytes"
                )
            }
            Self::ExpansionRatio { path, max_ratio } => {
                write!(
                    f,
                    "plugin entry {path:?} exceeds the {max_ratio}:1 expansion ratio"
                )
            }
            Self::SizeMismatch(path) => {
                write!(f, "size of {path:?} differs from its indexed size")
            }
            Self::CorruptEntry { path, error } => {
                write!(f, "could not decode plugin entry {path:?}: {error}")
            }
            Self::NotUtf8 { path, offset } => {
                write!(f, "{path:?} is not valid UTF-8 at byte {offset}")
            }
            Self::Toml(error) => error.fmt(f),
            Self::UnsupportedSchemaVersion(version) => {
                write!(
                    f,
                    "unsupported plugin manifest schema version {version}; expected {SCHEMA_VERSION}"
                )
            }
            Self::InvalidPluginId(id) => write!(
                f,
                "invalid plugin id {id:?}: must match reverse-DNS lowercase ASCII grammar (EK2)"
            ),
            Self::ReservedPluginId(id) => write!(
                f,
                "plugin id {id:?} uses a reserved prefix (`omnia.*` or `org.omnia.*`)"
            ),
            Self::InvalidField { field, reason } => write!(f, "{field}: {reason}"),
            Self::UnsupportedTrustSchemaVersion(version) => write!(
                f,
                "unsupported plugin trust store schema version {version}; expected {TRUST_STORE_SCHEMA_VERSION}"
            ),
            Self::TrustStoreCorrupt(reason) => write!(f, "corrupt plugin trust store: {reason}"),
            Self::UntrustedWorkspace {
                plugin_id,
                workspace,
            } => write!(
                f,
                "plugin {plugin_id:?} in workspace {workspace:?} is disabled until the workspace is explicitly trusted (ED7, EINV8)"
            ),
            Self::ConsentRequired { plugin_id, reason } => {
                write!(f, "plugin {plugin_id:?} requires user consent: {reason}")
            }
            Self::HashMismatch {
                plugin_id,
                target,
                expected,
                actual,
            } => write!(
                f,
                "sidecar binary tree hash mismatch for plugin {plugin_id:?} ({target}): pinned {expected}, found {actual}"
            ),
            Self::IncompatibleApi {
                plugin_id,
                required,
                host,
            } => write!(
                f,
                "plugin {plugin_id:?} requires host API {required}, which is incompatible with Omnia host API {host} (EK12); install a compatible plugin version or upgrade Omnia"
            ),
            Self::UnsupportedTarget { plugin_id, target } => write!(
                f,
                "sidecar plugin {plugin_id:?} does not provide an executable for host target {target:?}"
            ),
            Self::PluginNotFound(plugin_id) => {
                write!(f, "plugin {plugin_id:?} is not registered")
            }
            Self::InvalidLifecycleTransition {
                plugin_id,
                state,
                action,
            } => write!(
                f,
                "cannot {action} plugin {plugin_id:?} while in state {state}"
            ),
            Self::DuplicatePluginInScope {
                plugin_id,
                scope,
                paths,
            } => write!(
                f,
                "duplicate plugin id {plugin_id:?} in {scope} scope: {}",
                paths.join(", ")
            ),
        }
    }
}

impl std::error::Error for PluginError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Zip(error) => Some(error),
            Self::CorruptEntry { error, .. } => Some(error),
            Self::Toml(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for PluginError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<ZipError> for PluginError {
    fn from(error: ZipError) -> Self {
        Self::Zip(error)
    }
}
