//! GPUI-free core crate for Omnia's plugin and workbench extension system (`E1.1`, `E1.2`,
//! `E1.3`).
//!
//! Provides the `plugin.toml` manifest schema (`EK1`–`EK4`), hardened `.oplugin` ZIP and directory
//! loading (`EK3`, `EINV10`), canonical SHA-256 archive and directory-tree digests (`ED7`,
//! `EINV8`), deterministic `.oplugin` packing (`EINV9`), persisted `plugin-trust.ron` consent and
//! immutable Level 2 binary cache staging (`EK11`, `ED7`, `EQ4`), deterministic discovery and
//! lifecycle management (`EK12`, `ED8`, `ED12`, `ED13`), and Level 0 declarative content bundles
//! (`.olib`/`.opart`, `omnia-theme` themes, `.omnia` templates, and opt-in keymap presets).

pub mod archive;
pub mod error;
pub mod manifest;
pub mod registry;
pub mod tier0;
pub mod trust;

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
pub use registry::{
    DiscoveryConfig, DiscoveryDiagnostic, MAX_DISCOVERY_ENTRIES, PluginHost, PluginRecord,
    PluginScope, PluginState, ShadowedPlugin,
};
pub use tier0::{
    BUNDLE_ASSET_SCHEMA_VERSION, BindingSource, BundleError, EffectiveKeyBinding, KeyBindingSpec,
    KeyChord, KeyContextName, KeyModifiers, KeymapConflict, KeymapConflictPolicy,
    KeymapConflictReason, Level0Registry, LoadedBundle, MAX_KEY_CHORD_LEN, MAX_KEYMAP_BINDINGS,
    MAX_KEYMAP_TOML_BYTES, MAX_TEMPLATE_OMNIA_BYTES, MAX_THEME_TOML_BYTES, MountedPartPack,
    NormalizedKeystroke, PartPackBytes, PartPackKind, RegisteredKeymap, RegisteredTemplate,
    RegisteredTheme, ResolvedKeymap, ThemeBase, default_builtin_bindings, load_bundle_keymaps,
    load_bundle_templates, load_bundle_themes, mount_bundle_parts, resolve_keymap_preset,
    resolve_keymap_presets, validate_theme_colors,
};
pub use trust::{
    ConsentApproval, ConsentReason, ConsentRequest, MAX_TRUST_STORE_BYTES, NATIVE_EXEC_WARNING,
    PluginDirs, PluginTrustRecord, StagedSidecar, TRUST_STORE_FILENAME, TRUST_STORE_SCHEMA_VERSION,
    TrustScope, TrustStore, TrustedSignature, WorkspaceTrustRecord, current_host_target,
    normalize_workspace_key, trusted_bin_dir, trusted_bin_root,
};
