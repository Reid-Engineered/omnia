//! GPUI-free core crate for Omnia's plugin and workbench extension system (`E1.1`).
//!
//! Provides the `plugin.toml` manifest schema (`EK1`–`EK4`), hardened `.oplugin` ZIP and directory
//! loading (`EK3`, `EINV10`), canonical SHA-256 archive and directory-tree digests (`ED7`,
//! `EINV8`), and deterministic `.oplugin` packing (`EINV9`).

pub mod archive;
pub mod error;
pub mod manifest;

pub use archive::{
    ArchiveLimits, LoadOptions, MANIFEST_PATH, MAX_ARCHIVE_SIDECAR, MAX_ARCHIVE_STANDARD,
    MAX_ENTRIES, MAX_ENTRY_SIDECAR, MAX_ENTRY_STANDARD, MAX_MANIFEST_BYTES, MAX_PATH_BYTES,
    MAX_PATH_DEPTH, MAX_RATIO, MAX_TOTAL_PATH_BYTES, MAX_TOTAL_SIDECAR, MAX_TOTAL_STANDARD,
    PackSummary, PluginSource, PluginSourceKind, Sha256Digest, hash_directory_tree, pack_oplugin,
    pack_oplugin_bytes, pack_oplugin_with_options, sha256_bytes,
};
pub use error::PluginError;
pub use manifest::{
    ApiRequirement, BundleContributions, Capability, CommandDecl, ContributionDecl,
    DEFAULT_WASM_MEMORY_MIB, DEFAULT_WASM_MODULE, ErcRuleDecl, ExporterDecl, HOST_API_VERSION,
    LocalId, MAX_WASM_MEMORY_MIB, ManifestOptions, OverlayDecl, PanelDecl, PermissionsDecl,
    PluginId, PluginLevel, PluginManifest, SCHEMA_VERSION, SidecarEntryDecl, SignatureDecl,
    WasmEntryDecl, WorkbenchDecl,
};
