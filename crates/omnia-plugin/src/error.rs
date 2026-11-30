//! Error types for plugin manifest parsing, archive validation, and packing (`EK1`–`EK4`, `EINV10`).

use std::fmt;
use std::io;

use zip::result::ZipError;

use crate::manifest::SCHEMA_VERSION;

/// Error returned while parsing a plugin manifest or loading/packing a `.oplugin` source.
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
