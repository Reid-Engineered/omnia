//! Level 0 declarative content bundle loaders and registry (`E1.3`, `ED1`, `ED8`, `ED12`,
//! `ETC-bundle-load`).
//!
//! Pure data validated against strict schemas with zero code execution (`ED2`) and zero GPUI
//! dependencies (`EINV1`):
//! - Part libraries (`.olib` / `.opart`) mounted into [`omnia_parts::Catalog`],
//! - Namespaced `omnia-theme` colour themes (`<plugin_id>:<theme_id>`), token-validated with zero
//!   invalid colours and protected from overwriting built-in themes (`ED12`),
//! - Schematic `.omnia` templates validated via [`omnia_doc::Doc::load`] and
//!   [`omnia_symbols::SymbolLibrary::check_doc`],
//! - Opt-in keymap presets with deterministic `UINV4` / `ED12` conflict resolution.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Cursor, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use omnia_doc::{Doc, SymbolId};
use omnia_parts::{Catalog, LibraryError, LibrarySource};
use omnia_symbols::SymbolLibrary;
use omnia_theme::{GRAPHITE, GRAY, Rgba, Theme};
use serde::{Deserialize, Serialize};

use crate::archive::{LoadOptions, PluginSource};
use crate::error::PluginError;
use crate::manifest::{Capability, LocalId, PluginId, PluginManifest};
use crate::registry::{PluginHost, PluginRecord};

/// Supported `schema` version for Level 0 theme and keymap TOML files.
pub const BUNDLE_ASSET_SCHEMA_VERSION: i64 = 1;

/// Maximum byte size of a single Level 0 theme TOML asset (`256 KiB`).
pub const MAX_THEME_TOML_BYTES: usize = 256 * 1024;

/// Maximum byte size of a single Level 0 keymap TOML asset (`256 KiB`).
pub const MAX_KEYMAP_TOML_BYTES: usize = 256 * 1024;

/// Maximum byte size of a single Level 0 schematic `.omnia` template (`4 MiB`).
pub const MAX_TEMPLATE_OMNIA_BYTES: usize = 4 * 1024 * 1024;

/// Maximum number of bindings allowed in a single Level 0 keymap preset.
pub const MAX_KEYMAP_BINDINGS: usize = 512;

/// Maximum number of keystrokes in a single key chord (`"ctrl-k ctrl-c"`).
pub const MAX_KEY_CHORD_LEN: usize = 4;

const MAX_DISPLAY_NAME_BYTES: usize = 128;
const MAX_DESCRIPTION_BYTES: usize = 2048;
const MAX_ACTION_ID_BYTES: usize = 128;

/// Error returned while validating, loading, mounting, or selecting Level 0 bundle assets.
#[derive(Debug)]
pub enum BundleError {
    Plugin(PluginError),
    Library(LibraryError),
    Io(io::Error),
    Toml {
        path: String,
        error: toml::de::Error,
    },
    UnsupportedSchema {
        path: String,
        version: i64,
    },
    InvalidAsset {
        path: String,
        reason: String,
    },
    InvalidColor {
        path: String,
        token: String,
        value: String,
    },
    UnknownToken {
        path: String,
        token: String,
    },
    TokenCycle {
        path: String,
        cycle: Vec<String>,
    },
    ReservedThemeName {
        path: String,
        name: String,
    },
    InvalidTemplate {
        path: String,
        reason: String,
    },
    UnknownTemplateSymbol {
        path: String,
        symbol: SymbolId,
    },
    InvalidKeystroke {
        path: String,
        keys: String,
        reason: String,
    },
    InvalidKeyContext {
        path: String,
        context: String,
    },
    DuplicateAssetId {
        kind: &'static str,
        id: String,
    },
    ThemeNotFound(String),
    KeymapNotFound(String),
    PluginNotRunnable {
        plugin_id: String,
        state: String,
    },
    SourceMismatch {
        plugin_id: String,
        reason: String,
    },
}

impl fmt::Display for BundleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plugin(err) => err.fmt(f),
            Self::Library(err) => err.fmt(f),
            Self::Io(err) => err.fmt(f),
            Self::Toml { path, error } => write!(f, "{path}: {error}"),
            Self::UnsupportedSchema { path, version } => write!(
                f,
                "{path}: unsupported asset schema version {version}; expected {BUNDLE_ASSET_SCHEMA_VERSION}"
            ),
            Self::InvalidAsset { path, reason } => write!(f, "{path}: {reason}"),
            Self::InvalidColor { path, token, value } => {
                write!(f, "{path}: invalid colour {value:?} for token {token:?}")
            }
            Self::UnknownToken { path, token } => {
                write!(f, "{path}: unknown omnia-theme token {token:?}")
            }
            Self::TokenCycle { path, cycle } => {
                write!(
                    f,
                    "{path}: theme token reference cycle: {}",
                    cycle.join(" -> ")
                )
            }
            Self::ReservedThemeName { path, name } => {
                write!(
                    f,
                    "{path}: theme name {name:?} conflicts with a built-in theme (ED12)"
                )
            }
            Self::InvalidTemplate { path, reason } => {
                write!(f, "{path}: invalid schematic template: {reason}")
            }
            Self::UnknownTemplateSymbol { path, symbol } => {
                write!(
                    f,
                    "{path}: template references unknown built-in symbol {}",
                    symbol.raw()
                )
            }
            Self::InvalidKeystroke { path, keys, reason } => {
                write!(f, "{path}: invalid key binding {keys:?}: {reason}")
            }
            Self::InvalidKeyContext { path, context } => {
                write!(f, "{path}: unknown key context {context:?}")
            }
            Self::DuplicateAssetId { kind, id } => {
                write!(f, "duplicate {kind} id {id:?}")
            }
            Self::ThemeNotFound(id) => write!(f, "plugin theme {id:?} is not registered"),
            Self::KeymapNotFound(id) => write!(f, "plugin keymap preset {id:?} is not registered"),
            Self::PluginNotRunnable { plugin_id, state } => write!(
                f,
                "plugin {plugin_id:?} cannot mount Level 0 bundles while in state {state}"
            ),
            Self::SourceMismatch { plugin_id, reason } => write!(
                f,
                "plugin {plugin_id:?} changed on disk after discovery: {reason}"
            ),
        }
    }
}

impl std::error::Error for BundleError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Plugin(err) => Some(err),
            Self::Library(err) => Some(err),
            Self::Io(err) => Some(err),
            Self::Toml { error, .. } => Some(error),
            _ => None,
        }
    }
}

impl From<PluginError> for BundleError {
    fn from(err: PluginError) -> Self {
        Self::Plugin(err)
    }
}

impl From<LibraryError> for BundleError {
    fn from(err: LibraryError) -> Self {
        Self::Library(err)
    }
}

impl From<io::Error> for BundleError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Kind of part pack carried in a Level 0 bundle (`ED8`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PartPackKind {
    Olib,
    Opart,
}

impl PartPackKind {
    fn from_path(path: &str) -> Result<Self, BundleError> {
        if path.ends_with(".olib") {
            Ok(Self::Olib)
        } else if path.ends_with(".opart") {
            Ok(Self::Opart)
        } else {
            Err(BundleError::InvalidAsset {
                path: path.to_owned(),
                reason: "part bundle entry must end with \".olib\" or \".opart\"".to_owned(),
            })
        }
    }

    const fn extension(self) -> &'static str {
        match self {
            Self::Olib => "olib",
            Self::Opart => "opart",
        }
    }
}

/// Raw validated `.olib` or `.opart` bytes extracted from a [`PluginSource`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartPackBytes {
    pub source_path: String,
    pub kind: PartPackKind,
    pub bytes: Arc<[u8]>,
}

/// Summary of one part pack mounted into [`Catalog`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountedPartPack {
    pub source_path: String,
    pub kind: PartPackKind,
    pub source_ids: Vec<String>,
}

struct TempPackFile {
    dir: PathBuf,
    file_path: PathBuf,
}

impl TempPackFile {
    fn create(kind: PartPackKind, bytes: &[u8]) -> Result<Self, BundleError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = fs::DirBuilder::new();
            builder.mode(0o700);
            builder
        };
        #[cfg(not(unix))]
        let builder = fs::DirBuilder::new();
        let dir = loop {
            let candidate = std::env::temp_dir().join(format!(
                "omnia-tier0-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match builder.create(&candidate) {
                Ok(()) => break candidate,
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err.into()),
            }
        };
        let file_path = dir.join(format!("pack.{}", kind.extension()));
        let write_result = (|| -> io::Result<()> {
            let mut file = File::create_new(&file_path)?;
            file.write_all(bytes)?;
            file.flush()?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = fs::remove_dir_all(&dir);
            return Err(err.into());
        }
        Ok(Self { dir, file_path })
    }

    fn path(&self) -> &std::path::Path {
        &self.file_path
    }
}

impl Drop for TempPackFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.file_path);
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn read_part_packs(source: &PluginSource) -> Result<Vec<PartPackBytes>, BundleError> {
    let manifest = source.manifest();
    let paths = &manifest.contributions.bundles.parts;
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    require_bundle_capability(
        manifest,
        Capability::BundleParts,
        "contributions.bundles.parts",
    )?;
    let mut packs = Vec::with_capacity(paths.len());
    for path in paths {
        let kind = PartPackKind::from_path(path)?;
        let bytes = source.read(path)?;
        packs.push(PartPackBytes {
            source_path: path.clone(),
            kind,
            bytes: Arc::from(bytes),
        });
    }
    Ok(packs)
}

fn mount_part_pack_into(
    pack: &PartPackBytes,
    catalog: &mut Catalog,
) -> Result<MountedPartPack, BundleError> {
    let staged = TempPackFile::create(pack.kind, &pack.bytes)?;
    let source_ids = match pack.kind {
        PartPackKind::Olib => {
            let lib_src = LibrarySource::from_zip(Cursor::new(pack.bytes.as_ref()))?;
            let lib_manifest = lib_src.manifest()?;
            let mut ids = Vec::new();
            for part_path in lib_src.paths().filter(|p| is_olib_part_path(p)) {
                let part = lib_src.part(part_path)?;
                ids.push(format!("{}/{}", lib_manifest.id, part.id));
            }
            if ids.is_empty() {
                return Err(BundleError::InvalidAsset {
                    path: pack.source_path.clone(),
                    reason: ".olib pack contains no parts under parts/<category>/<id>.toml"
                        .to_owned(),
                });
            }
            catalog.mount_olib(staged.path())?;
            for source_id in &ids {
                catalog.resolve(source_id)?;
            }
            ids
        }
        PartPackKind::Opart => {
            let slug = catalog.mount_opart(staged.path())?;
            let source_id = format!("custom:{slug}");
            catalog.resolve(&source_id)?;
            vec![source_id]
        }
    };
    Ok(MountedPartPack {
        source_path: pack.source_path.clone(),
        kind: pack.kind,
        source_ids,
    })
}

fn is_olib_part_path(path: &str) -> bool {
    let mut components = path.split('/');
    matches!(
        (
            components.next(),
            components.next(),
            components.next(),
            components.next()
        ),
        (Some("parts"), Some(_), Some(file), None) if file.ends_with(".toml")
    )
}

/// Validates and atomically mounts every `.olib` and `.opart` asset declared by `source` into
/// `catalog` (`E1.3`, `ETC-bundle-load`).
///
/// On error, `catalog` is left untouched.
pub fn mount_bundle_parts(
    source: &PluginSource,
    catalog: &mut Catalog,
) -> Result<Vec<MountedPartPack>, BundleError> {
    let packs = read_part_packs(source)?;
    if packs.is_empty() {
        return Ok(Vec::new());
    }
    let mut scratch = catalog.clone();
    let mut mounted = Vec::with_capacity(packs.len());
    for pack in &packs {
        mounted.push(mount_part_pack_into(pack, &mut scratch)?);
    }
    *catalog = scratch;
    Ok(mounted)
}

// ============================================================================
// Level 0 Themes (`omnia-theme`)
// ============================================================================

/// Built-in base theme inherited by a Level 0 theme variant (`ED12`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeBase {
    #[default]
    Graphite,
    Gray,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ThemeAppearance {
    Dark,
    Light,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawThemeFile {
    schema: i64,
    id: String,
    name: String,
    appearance: Option<ThemeAppearance>,
    base: Option<ThemeBase>,
    tokens: Option<BTreeMap<String, String>>,
    dark: Option<RawThemeVariant>,
    light: Option<RawThemeVariant>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawThemeVariant {
    base: Option<ThemeBase>,
    #[serde(default)]
    tokens: BTreeMap<String, String>,
}

/// Validated, namespaced `omnia-theme` theme bundle (`<plugin_id>:<theme_id>`, `ED12`).
#[derive(Clone, Debug, PartialEq)]
pub struct RegisteredTheme {
    pub namespaced_id: String,
    pub plugin_id: PluginId,
    pub local_id: LocalId,
    pub name: String,
    pub dark: Option<Theme>,
    pub light: Option<Theme>,
}

impl RegisteredTheme {
    /// Returns the dark or light [`Theme`] variant, falling back to the available variant if only
    /// one mode was defined.
    pub fn resolve(&self, prefer_dark: bool) -> &Theme {
        if prefer_dark {
            self.dark
                .as_ref()
                .or(self.light.as_ref())
                .expect("RegisteredTheme always carries at least one variant")
        } else {
            self.light
                .as_ref()
                .or(self.dark.as_ref())
                .expect("RegisteredTheme always carries at least one variant")
        }
    }

    pub const fn has_dark(&self) -> bool {
        self.dark.is_some()
    }

    pub const fn has_light(&self) -> bool {
        self.light.is_some()
    }
}

/// Returns `true` if every one of the `Theme::TOKEN_COUNT` tokens on `theme` has finite `Rgba` channels within
/// `0.0..=1.0`.
pub fn validate_theme_colors(theme: &Theme) -> bool {
    theme.tokens().into_iter().all(|(_, c)| {
        [c.r, c.g, c.b, c.a]
            .into_iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(&v))
    })
}

/// Loads and validates every theme declared under `[contributions.bundles.themes]` (`ED12`).
pub fn load_bundle_themes(source: &PluginSource) -> Result<Vec<RegisteredTheme>, BundleError> {
    let manifest = source.manifest();
    let paths = &manifest.contributions.bundles.themes;
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    require_bundle_capability(
        manifest,
        Capability::BundleThemes,
        "contributions.bundles.themes",
    )?;
    let mut seen_ids = BTreeSet::new();
    let mut themes = Vec::with_capacity(paths.len());
    for path in paths {
        if !path.ends_with(".toml") {
            return Err(BundleError::InvalidAsset {
                path: path.clone(),
                reason: "theme bundle entry must end with \".toml\"".to_owned(),
            });
        }
        let bytes = read_bounded_entry(source, path, MAX_THEME_TOML_BYTES)?;
        let text = utf8_str(path, &bytes)?;
        let theme = parse_theme_toml(&manifest.id, path, text)?;
        if !seen_ids.insert(theme.local_id.clone()) {
            return Err(BundleError::DuplicateAssetId {
                kind: "theme",
                id: theme.local_id.to_string(),
            });
        }
        themes.push(theme);
    }
    Ok(themes)
}

fn parse_theme_toml(
    plugin_id: &PluginId,
    path: &str,
    text: &str,
) -> Result<RegisteredTheme, BundleError> {
    #[derive(Deserialize)]
    struct Header {
        schema: i64,
    }
    let raw: RawThemeFile = match toml::from_str::<RawThemeFile>(text) {
        Ok(parsed) => {
            if parsed.schema != BUNDLE_ASSET_SCHEMA_VERSION {
                return Err(BundleError::UnsupportedSchema {
                    path: path.to_owned(),
                    version: parsed.schema,
                });
            }
            parsed
        }
        Err(error) => {
            if let Ok(header) = toml::from_str::<Header>(text)
                && header.schema != BUNDLE_ASSET_SCHEMA_VERSION
            {
                return Err(BundleError::UnsupportedSchema {
                    path: path.to_owned(),
                    version: header.schema,
                });
            }
            return Err(BundleError::Toml {
                path: path.to_owned(),
                error,
            });
        }
    };

    let local_id = LocalId::parse(&raw.id).map_err(|err| BundleError::InvalidAsset {
        path: path.to_owned(),
        reason: err.to_string(),
    })?;
    validate_display_text(path, "name", &raw.name, MAX_DISPLAY_NAME_BYTES)?;
    if is_builtin_theme_name(&raw.name) {
        return Err(BundleError::ReservedThemeName {
            path: path.to_owned(),
            name: raw.name,
        });
    }

    let namespaced_id = format!("{plugin_id}:{local_id}");
    if is_builtin_theme_name(&namespaced_id) {
        return Err(BundleError::ReservedThemeName {
            path: path.to_owned(),
            name: namespaced_id,
        });
    }

    let has_split = raw.dark.is_some() || raw.light.is_some();
    let has_single = raw.tokens.is_some() || raw.appearance.is_some() || raw.base.is_some();
    if has_split && has_single {
        return Err(BundleError::InvalidAsset {
            path: path.to_owned(),
            reason: "cannot combine [dark]/[light] tables with top-level base/appearance/tokens"
                .to_owned(),
        });
    }

    let (dark, light) = if has_split {
        let dark = match raw.dark {
            Some(variant) => Some(build_theme_variant(
                path,
                variant.base.unwrap_or(ThemeBase::Graphite),
                &variant.tokens,
            )?),
            None => None,
        };
        let light = match raw.light {
            Some(variant) => Some(build_theme_variant(
                path,
                variant.base.unwrap_or(ThemeBase::Gray),
                &variant.tokens,
            )?),
            None => None,
        };
        (dark, light)
    } else if let Some(tokens) = raw.tokens {
        let base = raw.base.unwrap_or(match raw.appearance {
            Some(ThemeAppearance::Light) => ThemeBase::Gray,
            Some(ThemeAppearance::Dark) | None => ThemeBase::Graphite,
        });
        let appearance = raw.appearance.unwrap_or(match base {
            ThemeBase::Gray => ThemeAppearance::Light,
            ThemeBase::Graphite | ThemeBase::None => ThemeAppearance::Dark,
        });
        let built = build_theme_variant(path, base, &tokens)?;
        match appearance {
            ThemeAppearance::Dark => (Some(built), None),
            ThemeAppearance::Light => (None, Some(built)),
        }
    } else {
        return Err(BundleError::InvalidAsset {
            path: path.to_owned(),
            reason: "theme must define [dark], [light], or [tokens]".to_owned(),
        });
    };

    Ok(RegisteredTheme {
        namespaced_id,
        plugin_id: plugin_id.clone(),
        local_id,
        name: raw.name,
        dark,
        light,
    })
}

fn is_builtin_theme_name(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "graphite" | "gray" | "system" | "match system" | "match_system"
    )
}

fn build_theme_variant(
    path: &str,
    base: ThemeBase,
    overrides: &BTreeMap<String, String>,
) -> Result<Theme, BundleError> {
    let mut known_tokens: BTreeMap<&'static str, Rgba> = match base {
        ThemeBase::Graphite => GRAPHITE.tokens().into_iter().collect(),
        ThemeBase::Gray => GRAY.tokens().into_iter().collect(),
        ThemeBase::None => BTreeMap::new(),
    };
    let valid_names: BTreeSet<&'static str> =
        GRAPHITE.tokens().into_iter().map(|(n, _)| n).collect();

    for key in overrides.keys() {
        if !valid_names.contains(key.as_str()) {
            return Err(BundleError::UnknownToken {
                path: path.to_owned(),
                token: key.clone(),
            });
        }
    }

    if base == ThemeBase::None {
        for expected in &valid_names {
            if !overrides.contains_key(*expected) {
                return Err(BundleError::InvalidAsset {
                    path: path.to_owned(),
                    reason: format!(
                        "base = \"none\" requires all {} tokens; missing {expected:?}",
                        Theme::TOKEN_COUNT
                    ),
                });
            }
        }
    }

    let mut resolved = BTreeMap::new();
    for key in overrides.keys() {
        let mut stack = Vec::new();
        let colour = resolve_theme_token(
            path,
            key,
            overrides,
            &known_tokens,
            &valid_names,
            &mut resolved,
            &mut stack,
        )?;
        known_tokens.insert(
            valid_names
                .get(key.as_str())
                .copied()
                .expect("validated token name"),
            colour,
        );
    }

    let mut theme = match base {
        ThemeBase::Graphite | ThemeBase::None => GRAPHITE,
        ThemeBase::Gray => GRAY,
    };
    for (name, colour) in known_tokens {
        let applied = set_theme_token(&mut theme, name, colour);
        debug_assert!(applied, "all Theme token names must map cleanly");
    }

    if !validate_theme_colors(&theme) {
        return Err(BundleError::InvalidAsset {
            path: path.to_owned(),
            reason: "theme produced out-of-range or non-finite colour channel".to_owned(),
        });
    }
    Ok(theme)
}

fn resolve_theme_token(
    path: &str,
    name: &str,
    overrides: &BTreeMap<String, String>,
    base_tokens: &BTreeMap<&'static str, Rgba>,
    valid_names: &BTreeSet<&'static str>,
    cache: &mut BTreeMap<String, Rgba>,
    stack: &mut Vec<String>,
) -> Result<Rgba, BundleError> {
    if let Some(colour) = cache.get(name) {
        return Ok(*colour);
    }
    if stack.iter().any(|item| item == name) {
        let mut cycle = stack.clone();
        cycle.push(name.to_owned());
        return Err(BundleError::TokenCycle {
            path: path.to_owned(),
            cycle,
        });
    }

    let Some(raw_val) = overrides.get(name) else {
        if !valid_names.contains(name) {
            return Err(BundleError::UnknownToken {
                path: path.to_owned(),
                token: name.to_owned(),
            });
        }
        return base_tokens
            .get(name)
            .copied()
            .ok_or_else(|| BundleError::InvalidAsset {
                path: path.to_owned(),
                reason: format!("token {name:?} has no value under base = \"none\""),
            });
    };

    if let Some(hex) = raw_val.strip_prefix('#') {
        let colour = parse_hex_rgba(hex).ok_or_else(|| BundleError::InvalidColor {
            path: path.to_owned(),
            token: name.to_owned(),
            value: raw_val.clone(),
        })?;
        cache.insert(name.to_owned(), colour);
        return Ok(colour);
    }

    if !valid_names.contains(raw_val.as_str()) {
        return Err(BundleError::InvalidColor {
            path: path.to_owned(),
            token: name.to_owned(),
            value: raw_val.clone(),
        });
    }

    stack.push(name.to_owned());
    let colour = resolve_theme_token(
        path,
        raw_val,
        overrides,
        base_tokens,
        valid_names,
        cache,
        stack,
    )?;
    stack.pop();
    cache.insert(name.to_owned(), colour);
    Ok(colour)
}

fn parse_hex_rgba(hex: &str) -> Option<Rgba> {
    if !(hex.len() == 6 || hex.len() == 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    let r = byte(0)?;
    let g = byte(2)?;
    let b = byte(4)?;
    let a = if hex.len() == 8 { byte(6)? } else { 255 };
    Some(Rgba::new(
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        f32::from(a) / 255.0,
    ))
}

fn set_theme_token(theme: &mut Theme, name: &str, color: Rgba) -> bool {
    match name {
        "accent/mint" => theme.accent_mint = color,
        "bg/backdrop" => theme.bg_backdrop = color,
        "bg/card" => theme.bg_card = color,
        "bg/inset" => theme.bg_inset = color,
        "bg/panel" => theme.bg_panel = color,
        "bg/raised" => theme.bg_raised = color,
        "bg/sheet" => theme.bg_sheet = color,
        "brand/mark" => theme.brand_mark = color,
        "brand/tile" => theme.brand_tile = color,
        "button/on-primary" => theme.button_on_primary = color,
        "button/primary" => theme.button_primary = color,
        "focus/ring" => theme.focus_ring = color,
        "highlight" => theme.highlight = color,
        "instrument/screen" => theme.instrument_screen = color,
        "mark/conflict" => theme.mark_conflict = color,
        "meter/glass" => theme.meter_glass = color,
        "meter/housing" => theme.meter_housing = color,
        "meter/index" => theme.meter_index = color,
        "meter/ink" => theme.meter_ink = color,
        "meter/knob" => theme.meter_knob = color,
        "meter/label" => theme.meter_label = color,
        "meter/recess" => theme.meter_recess = color,
        "meter/segment-off" => theme.meter_segment_off = color,

        "probe/a" => theme.probe_a = color,
        "probe/b" => theme.probe_b = color,
        "rail/active" => theme.rail_active = color,
        "rail/bg" => theme.rail_bg = color,
        "rail/icon" => theme.rail_icon = color,
        "rail/icon-active" => theme.rail_icon_active = color,
        "rail/shell" => theme.rail_shell = color,
        "rule" => theme.rule = color,
        "shadow" => theme.shadow = color,
        "stage/board" => theme.stage_board = color,
        "stage/grid" => theme.stage_grid = color,
        "stage/hover" => theme.stage_hover = color,
        "stage/ink" => theme.stage_ink = color,
        "stage/ink-secondary" => theme.stage_ink_secondary = color,
        "stage/instrument-body" => theme.stage_instrument_body = color,
        "stage/net-highlight" => theme.stage_net_highlight = color,
        "stage/paper" => theme.stage_paper = color,
        "stage/select" => theme.stage_select = color,
        "stage/select-halo" => theme.stage_select_halo = color,
        "stage/snap" => theme.stage_snap = color,
        "stage/tag-bg" => theme.stage_tag_bg = color,
        "stage/tag-text" => theme.stage_tag_text = color,
        "status/warning" => theme.status_warning = color,
        "text/muted" => theme.text_muted = color,
        "text/primary" => theme.text_primary = color,
        "text/secondary" => theme.text_secondary = color,
        _ => return false,
    }
    true
}

// ============================================================================
// Level 0 Schematic Templates (`*.omnia`)
// ============================================================================

/// Validated schematic template contributed by a Level 0 bundle (`ED8`, `ETC-bundle-load`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisteredTemplate {
    pub namespaced_id: String,
    pub plugin_id: PluginId,
    pub local_id: LocalId,
    pub title: String,
    pub source_path: String,
    pub bytes: Arc<[u8]>,
    pub part_count: usize,
}

impl RegisteredTemplate {
    /// Parses this template into a fresh [`Doc`] and verifies every referenced built-in symbol
    /// (`PD8`, `PTC-unknown-symbol`).
    pub fn open_doc(&self) -> Result<Doc, BundleError> {
        parse_and_check_template(&self.source_path, &self.bytes)
    }
}

/// Loads and validates every schematic template declared under `[contributions.bundles.templates]`.
pub fn load_bundle_templates(
    source: &PluginSource,
) -> Result<Vec<RegisteredTemplate>, BundleError> {
    let manifest = source.manifest();
    let paths = &manifest.contributions.bundles.templates;
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    require_bundle_capability(
        manifest,
        Capability::BundleTemplates,
        "contributions.bundles.templates",
    )?;
    let mut seen_ids = BTreeSet::new();
    let mut templates = Vec::with_capacity(paths.len());
    for path in paths {
        let Some(file_name) = path.rsplit('/').next() else {
            return Err(BundleError::InvalidAsset {
                path: path.clone(),
                reason: "invalid template path".to_owned(),
            });
        };
        let Some(stem) = file_name.strip_suffix(".omnia") else {
            return Err(BundleError::InvalidAsset {
                path: path.clone(),
                reason: "template bundle entry must end with \".omnia\"".to_owned(),
            });
        };
        let local_id = LocalId::parse(stem).map_err(|err| BundleError::InvalidAsset {
            path: path.clone(),
            reason: format!("template filename stem {stem:?}: {err}"),
        })?;
        if !seen_ids.insert(local_id.clone()) {
            return Err(BundleError::DuplicateAssetId {
                kind: "template",
                id: local_id.to_string(),
            });
        }
        let bytes = read_bounded_entry(source, path, MAX_TEMPLATE_OMNIA_BYTES)?;
        let doc = parse_and_check_template(path, &bytes)?;
        let part_count = doc.parts().count();
        templates.push(RegisteredTemplate {
            namespaced_id: format!("{}:{local_id}", manifest.id),
            plugin_id: manifest.id.clone(),
            local_id: local_id.clone(),
            title: title_from_local_id(&local_id),
            source_path: path.clone(),
            bytes: Arc::from(bytes),
            part_count,
        });
    }
    Ok(templates)
}

fn parse_and_check_template(path: &str, bytes: &[u8]) -> Result<Doc, BundleError> {
    let doc = Doc::load(bytes).map_err(|err| BundleError::InvalidTemplate {
        path: path.to_owned(),
        reason: err.to_string(),
    })?;
    SymbolLibrary::builtin()
        .check_doc(&doc)
        .map_err(|err| BundleError::UnknownTemplateSymbol {
            path: path.to_owned(),
            symbol: err.symbol,
        })?;
    Ok(doc)
}

fn title_from_local_id(id: &LocalId) -> String {
    id.as_str()
        .split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => {
                    let mut word = String::new();
                    word.push(first.to_ascii_uppercase());
                    word.push_str(chars.as_str());
                    word
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ============================================================================
// Level 0 Keymap Presets & Deterministic Conflict Resolution (`ED12`, `UINV4`)
// ============================================================================

/// Focused key context matching `omnia-app`'s `VALID_CONTEXT_STACKS` (`UD3`, `UINV4`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum KeyContextName {
    Shell,
    Workspace,
    Sheet,
    Panel,
    Dialog,
    Home,
    FirstBoot,
    TextField,
}

impl KeyContextName {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Shell => "Shell",
            Self::Workspace => "Workspace",
            Self::Sheet => "Sheet",
            Self::Panel => "Panel",
            Self::Dialog => "Dialog",
            Self::Home => "Home",
            Self::FirstBoot => "FirstBoot",
            Self::TextField => "TextField",
        }
    }

    fn parse(raw: &str, path: &str) -> Result<Self, BundleError> {
        match raw {
            "Shell" => Ok(Self::Shell),
            "Workspace" => Ok(Self::Workspace),
            "Sheet" => Ok(Self::Sheet),
            "Panel" => Ok(Self::Panel),
            "Dialog" => Ok(Self::Dialog),
            "Home" => Ok(Self::Home),
            "FirstBoot" => Ok(Self::FirstBoot),
            "TextField" => Ok(Self::TextField),
            _ => Err(BundleError::InvalidKeyContext {
                path: path.to_owned(),
                context: raw.to_owned(),
            }),
        }
    }
}

impl fmt::Display for KeyContextName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Canonical modifier set for one keystroke (`EINV1` GPUI-free).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyModifiers {
    pub fn_mod: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub platform: bool,
    pub shift: bool,
}

impl KeyModifiers {
    pub const fn has_command_modifier(self) -> bool {
        self.ctrl || self.alt || self.platform || self.fn_mod
    }

    pub const fn any(self) -> bool {
        self.fn_mod || self.ctrl || self.alt || self.platform || self.shift
    }
}

/// Normalized keystroke parsed from GPUI-style syntax (e.g. `"ctrl-shift-s"`, `"ctrl--"`, `"r"`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NormalizedKeystroke {
    pub modifiers: KeyModifiers,
    pub key: String,
}

impl NormalizedKeystroke {
    /// Parses a single keystroke string (no whitespace).
    pub fn parse(raw: &str, path: &str) -> Result<Self, BundleError> {
        if raw.is_empty()
            || raw
                .bytes()
                .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            return Err(BundleError::InvalidKeystroke {
                path: path.to_owned(),
                keys: raw.to_owned(),
                reason: "empty keystroke or invalid whitespace/control character".to_owned(),
            });
        }
        let mut modifiers = KeyModifiers::default();
        let mut rest = raw;
        loop {
            let mut matched = false;
            for (prefix, flag) in [
                ("fn-", "fn"),
                ("ctrl-", "ctrl"),
                ("alt-", "alt"),
                ("win-", "platform"),
                ("super-", "platform"),
                ("cmd-", "platform"),
                ("shift-", "shift"),
            ] {
                if let Some(next) = rest.strip_prefix(prefix) {
                    let slot = match flag {
                        "fn" => &mut modifiers.fn_mod,
                        "ctrl" => &mut modifiers.ctrl,
                        "alt" => &mut modifiers.alt,
                        "platform" => &mut modifiers.platform,
                        "shift" => &mut modifiers.shift,
                        _ => unreachable!(),
                    };
                    if *slot {
                        return Err(BundleError::InvalidKeystroke {
                            path: path.to_owned(),
                            keys: raw.to_owned(),
                            reason: format!("duplicate modifier {prefix:?}"),
                        });
                    }
                    *slot = true;
                    rest = next;
                    matched = true;
                    break;
                }
            }
            if !matched {
                break;
            }
        }

        if rest.is_empty() || is_modifier_only_key(rest) {
            return Err(BundleError::InvalidKeystroke {
                path: path.to_owned(),
                keys: raw.to_owned(),
                reason: "bare modifier key cannot be bound (WK3)".to_owned(),
            });
        }
        if !is_valid_key_name(rest) {
            return Err(BundleError::InvalidKeystroke {
                path: path.to_owned(),
                keys: raw.to_owned(),
                reason: format!(
                    "unsupported key name {rest:?}; use lowercase GPUI key syntax (e.g. \"ctrl-s\", \"f9\", \"shift-r\")"
                ),
            });
        }

        Ok(Self {
            modifiers,
            key: rest.to_owned(),
        })
    }

    pub const fn is_unmodified_letter_digit_or_space(&self) -> bool {
        if self.modifiers.has_command_modifier() {
            return false;
        }
        let bytes = self.key.as_bytes();
        matches!(bytes, b"space") || (bytes.len() == 1 && bytes[0].is_ascii_alphanumeric())
    }

    /// Canonical lowercase GPUI keystroke string (`"ctrl-shift-s"`).
    pub fn canonical_string(&self) -> String {
        let mut out = String::new();
        for (present, prefix) in [
            (self.modifiers.fn_mod, "fn-"),
            (self.modifiers.ctrl, "ctrl-"),
            (self.modifiers.alt, "alt-"),
            (self.modifiers.platform, "cmd-"),
            (self.modifiers.shift, "shift-"),
        ] {
            if present {
                out.push_str(prefix);
            }
        }
        out.push_str(&self.key);
        out
    }
}

impl fmt::Display for NormalizedKeystroke {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.canonical_string())
    }
}

/// Sequence of 1..=[`MAX_KEY_CHORD_LEN`] normalized keystrokes forming a binding trigger.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyChord(Vec<NormalizedKeystroke>);

impl KeyChord {
    /// Parses a whitespace-separated chord of keystrokes (e.g. `"ctrl-k ctrl-c"` or `"f9"`).
    pub fn parse(raw: &str, path: &str) -> Result<Self, BundleError> {
        let parts: Vec<&str> = raw.split_whitespace().collect();
        if parts.is_empty() {
            return Err(BundleError::InvalidKeystroke {
                path: path.to_owned(),
                keys: raw.to_owned(),
                reason: "key binding cannot be empty".to_owned(),
            });
        }
        if parts.len() > MAX_KEY_CHORD_LEN {
            return Err(BundleError::InvalidKeystroke {
                path: path.to_owned(),
                keys: raw.to_owned(),
                reason: format!("chord exceeds {MAX_KEY_CHORD_LEN} keystrokes"),
            });
        }
        let mut strokes = Vec::with_capacity(parts.len());
        for part in parts {
            strokes.push(NormalizedKeystroke::parse(part, path)?);
        }
        Ok(Self(strokes))
    }

    pub fn keystrokes(&self) -> &[NormalizedKeystroke] {
        &self.0
    }

    pub fn canonical_string(&self) -> String {
        self.0
            .iter()
            .map(NormalizedKeystroke::canonical_string)
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Returns `true` if `self` and `other` share a trigger or chord prefix (`UINV4`).
    pub fn overlaps(&self, other: &Self) -> bool {
        let min_len = self.0.len().min(other.0.len());
        self.0[..min_len] == other.0[..min_len]
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.canonical_string())
    }
}

fn is_modifier_only_key(key: &str) -> bool {
    matches!(
        key,
        "ctrl" | "control" | "alt" | "option" | "shift" | "cmd" | "super" | "win" | "meta" | "fn"
    )
}

fn is_valid_key_name(key: &str) -> bool {
    if key.len() == 1 {
        let b = key.as_bytes()[0];
        return b.is_ascii_lowercase()
            || b.is_ascii_digit()
            || matches!(
                b,
                b'-' | b'=' | b',' | b'.' | b'/' | b';' | b'\'' | b'[' | b']' | b'\\' | b'`'
            );
    }
    if let Some(num) = key.strip_prefix('f')
        && !num.is_empty()
        && num.bytes().all(|b| b.is_ascii_digit())
        && let Ok(n) = num.parse::<u8>()
        && (1..=24).contains(&n)
    {
        return true;
    }
    matches!(
        key,
        "space"
            | "tab"
            | "enter"
            | "escape"
            | "backspace"
            | "delete"
            | "insert"
            | "home"
            | "end"
            | "pageup"
            | "pagedown"
            | "up"
            | "down"
            | "left"
            | "right"
    )
}

const VALID_CONTEXT_STACKS: &[&[KeyContextName]] = &[
    &[KeyContextName::Shell],
    &[KeyContextName::Shell, KeyContextName::FirstBoot],
    &[
        KeyContextName::Shell,
        KeyContextName::FirstBoot,
        KeyContextName::Dialog,
    ],
    &[KeyContextName::Shell, KeyContextName::Home],
    &[
        KeyContextName::Shell,
        KeyContextName::Home,
        KeyContextName::TextField,
    ],
    &[
        KeyContextName::Shell,
        KeyContextName::Home,
        KeyContextName::Dialog,
    ],
    &[
        KeyContextName::Shell,
        KeyContextName::Home,
        KeyContextName::Dialog,
        KeyContextName::TextField,
    ],
    &[KeyContextName::Shell, KeyContextName::Dialog],
    &[
        KeyContextName::Shell,
        KeyContextName::Dialog,
        KeyContextName::TextField,
    ],
    &[KeyContextName::Shell, KeyContextName::Workspace],
    &[
        KeyContextName::Shell,
        KeyContextName::Workspace,
        KeyContextName::Sheet,
    ],
    &[
        KeyContextName::Shell,
        KeyContextName::Workspace,
        KeyContextName::Panel,
    ],
    &[
        KeyContextName::Shell,
        KeyContextName::Workspace,
        KeyContextName::Panel,
        KeyContextName::TextField,
    ],
    &[
        KeyContextName::Shell,
        KeyContextName::Workspace,
        KeyContextName::Dialog,
    ],
    &[
        KeyContextName::Shell,
        KeyContextName::Workspace,
        KeyContextName::Dialog,
        KeyContextName::TextField,
    ],
];

const UNMODIFIED_ALLOWED_CONTEXTS: &[KeyContextName] = &[
    KeyContextName::Sheet,
    KeyContextName::Dialog,
    KeyContextName::TextField,
];

fn context_allows_unmodified_key(context: Option<KeyContextName>) -> bool {
    let matching_stacks: Vec<usize> = VALID_CONTEXT_STACKS
        .iter()
        .enumerate()
        .filter_map(|(idx, stack)| {
            let matches = match context {
                None => true,
                Some(ctx) => stack.contains(&ctx),
            };
            matches.then_some(idx)
        })
        .collect();
    !matching_stacks.is_empty()
        && matching_stacks.iter().all(|&idx| {
            VALID_CONTEXT_STACKS[idx]
                .last()
                .is_some_and(|leaf| UNMODIFIED_ALLOWED_CONTEXTS.contains(leaf))
        })
}

fn contexts_coactive(a: Option<KeyContextName>, b: Option<KeyContextName>) -> bool {
    VALID_CONTEXT_STACKS.iter().any(|stack| {
        a.is_none_or(|ctx| stack.contains(&ctx)) && b.is_none_or(|ctx| stack.contains(&ctx))
    })
}

/// One validated key binding entry (`keys` + `action` + optional `KeyContextName`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyBindingSpec {
    pub keys: KeyChord,
    pub action: String,
    pub context: Option<KeyContextName>,
}

/// Validated, namespaced opt-in keymap preset (`<plugin_id>:<keymap_id>`, `ED12`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisteredKeymap {
    pub namespaced_id: String,
    pub plugin_id: PluginId,
    pub local_id: LocalId,
    pub name: String,
    pub description: String,
    pub bindings: Vec<KeyBindingSpec>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawKeymapFile {
    schema: i64,
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    bindings: Vec<RawKeyBinding>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawKeyBinding {
    keys: String,
    action: String,
    context: Option<String>,
}

/// Loads and validates every keymap preset declared under `[contributions.bundles.keymaps]`.
pub fn load_bundle_keymaps(source: &PluginSource) -> Result<Vec<RegisteredKeymap>, BundleError> {
    let manifest = source.manifest();
    let paths = &manifest.contributions.bundles.keymaps;
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    require_bundle_capability(
        manifest,
        Capability::BundleKeymaps,
        "contributions.bundles.keymaps",
    )?;
    let mut seen_ids = BTreeSet::new();
    let mut keymaps = Vec::with_capacity(paths.len());
    for path in paths {
        if !path.ends_with(".toml") {
            return Err(BundleError::InvalidAsset {
                path: path.clone(),
                reason: "keymap bundle entry must end with \".toml\"".to_owned(),
            });
        }
        let bytes = read_bounded_entry(source, path, MAX_KEYMAP_TOML_BYTES)?;
        let text = utf8_str(path, &bytes)?;
        let preset = parse_keymap_toml(&manifest.id, path, text)?;
        if !seen_ids.insert(preset.local_id.clone()) {
            return Err(BundleError::DuplicateAssetId {
                kind: "keymap",
                id: preset.local_id.to_string(),
            });
        }
        keymaps.push(preset);
    }
    Ok(keymaps)
}

fn parse_keymap_toml(
    plugin_id: &PluginId,
    path: &str,
    text: &str,
) -> Result<RegisteredKeymap, BundleError> {
    #[derive(Deserialize)]
    struct Header {
        schema: i64,
    }
    let raw: RawKeymapFile = match toml::from_str::<RawKeymapFile>(text) {
        Ok(parsed) => {
            if parsed.schema != BUNDLE_ASSET_SCHEMA_VERSION {
                return Err(BundleError::UnsupportedSchema {
                    path: path.to_owned(),
                    version: parsed.schema,
                });
            }
            parsed
        }
        Err(error) => {
            if let Ok(header) = toml::from_str::<Header>(text)
                && header.schema != BUNDLE_ASSET_SCHEMA_VERSION
            {
                return Err(BundleError::UnsupportedSchema {
                    path: path.to_owned(),
                    version: header.schema,
                });
            }
            return Err(BundleError::Toml {
                path: path.to_owned(),
                error,
            });
        }
    };

    let local_id = LocalId::parse(&raw.id).map_err(|err| BundleError::InvalidAsset {
        path: path.to_owned(),
        reason: err.to_string(),
    })?;
    validate_display_text(path, "name", &raw.name, MAX_DISPLAY_NAME_BYTES)?;
    validate_multiline_text(path, "description", &raw.description, MAX_DESCRIPTION_BYTES)?;
    if raw.bindings.len() > MAX_KEYMAP_BINDINGS {
        return Err(BundleError::InvalidAsset {
            path: path.to_owned(),
            reason: format!(
                "keymap exceeds {MAX_KEYMAP_BINDINGS} bindings (got {})",
                raw.bindings.len()
            ),
        });
    }

    let mut bindings = Vec::with_capacity(raw.bindings.len());
    for entry in raw.bindings {
        let keys = KeyChord::parse(&entry.keys, path)?;
        validate_action_id(path, &entry.action)?;
        let context = match entry.context {
            Some(ctx) => Some(KeyContextName::parse(&ctx, path)?),
            None => None,
        };
        bindings.push(KeyBindingSpec {
            keys,
            action: entry.action,
            context,
        });
    }

    Ok(RegisteredKeymap {
        namespaced_id: format!("{plugin_id}:{local_id}"),
        plugin_id: plugin_id.clone(),
        local_id,
        name: raw.name,
        description: raw.description,
        bindings,
    })
}

fn validate_action_id(path: &str, action: &str) -> Result<(), BundleError> {
    if action.is_empty()
        || action.len() > MAX_ACTION_ID_BYTES
        || !action.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-' | b':')
        })
    {
        return Err(BundleError::InvalidAsset {
            path: path.to_owned(),
            reason: format!("invalid action identifier {action:?}"),
        });
    }
    Ok(())
}

/// Built-in Omnia shell and canvas bindings (`UD2`, `UD3`, `UINV4`) in canonical order.
pub fn default_builtin_bindings() -> Vec<KeyBindingSpec> {
    const SPECS: &[(&str, &str, KeyContextName)] = &[
        ("ctrl-n", "file.new", KeyContextName::Shell),
        ("ctrl-o", "file.open", KeyContextName::Shell),
        ("ctrl-s", "file.save", KeyContextName::Workspace),
        ("ctrl-shift-s", "file.save_as", KeyContextName::Workspace),
        ("ctrl-w", "file.close_tab", KeyContextName::Workspace),
        ("ctrl-shift-h", "file.home", KeyContextName::Workspace),
        ("ctrl-,", "file.preferences", KeyContextName::Shell),
        ("ctrl-q", "file.quit", KeyContextName::Shell),
        ("ctrl-z", "edit.undo", KeyContextName::Workspace),
        ("ctrl-shift-z", "edit.redo", KeyContextName::Workspace),
        ("ctrl-y", "edit.redo", KeyContextName::Workspace),
        ("ctrl-x", "edit.cut", KeyContextName::Workspace),
        ("ctrl-c", "edit.copy", KeyContextName::Workspace),
        ("ctrl-v", "edit.paste", KeyContextName::Workspace),
        ("delete", "edit.delete", KeyContextName::Workspace),
        ("ctrl-a", "edit.select_all", KeyContextName::Workspace),
        ("r", "edit.rotate", KeyContextName::Sheet),
        ("x", "edit.mirror_horizontal", KeyContextName::Sheet),
        ("y", "edit.mirror_vertical", KeyContextName::Sheet),
        ("ctrl-=", "view.zoom_in", KeyContextName::Workspace),
        ("ctrl--", "view.zoom_out", KeyContextName::Workspace),
        ("ctrl-0", "view.zoom_fit", KeyContextName::Workspace),
        ("f11", "view.fullscreen", KeyContextName::Shell),
        ("ctrl-1", "view.toolbox", KeyContextName::Workspace),
        ("ctrl-2", "view.spreadsheet", KeyContextName::Workspace),
        ("ctrl-3", "view.results", KeyContextName::Workspace),
        ("ctrl-4", "view.agent", KeyContextName::Workspace),
        ("w", "place.wire", KeyContextName::Sheet),
        ("ctrl-tab", "window.next_tab", KeyContextName::Workspace),
        (
            "ctrl-shift-tab",
            "window.previous_tab",
            KeyContextName::Workspace,
        ),
        ("f1", "help.shortcuts", KeyContextName::Shell),
        ("f10", "shell.focus_menu_bar", KeyContextName::Shell),
        ("alt-f", "shell.open_menu.file", KeyContextName::Shell),
        ("alt-e", "shell.open_menu.edit", KeyContextName::Shell),
        ("alt-v", "shell.open_menu.view", KeyContextName::Shell),
        ("alt-p", "shell.open_menu.place", KeyContextName::Shell),
        ("alt-s", "shell.open_menu.simulate", KeyContextName::Shell),
        ("alt-t", "shell.open_menu.tools", KeyContextName::Shell),
        ("alt-r", "shell.open_menu.reports", KeyContextName::Shell),
        ("alt-w", "shell.open_menu.window", KeyContextName::Shell),
        ("alt-h", "shell.open_menu.help", KeyContextName::Shell),
        ("up", "shell.nav_up", KeyContextName::Shell),
        ("down", "shell.nav_down", KeyContextName::Shell),
        ("left", "shell.nav_left", KeyContextName::Shell),
        ("right", "shell.nav_right", KeyContextName::Shell),
        ("enter", "shell.nav_confirm", KeyContextName::Shell),
        ("escape", "shell.nav_cancel", KeyContextName::Shell),
        ("tab", "shell.nav_next", KeyContextName::Shell),
        ("shift-tab", "shell.nav_prev", KeyContextName::Shell),
    ];

    SPECS
        .iter()
        .map(|&(keys, action, ctx)| KeyBindingSpec {
            keys: KeyChord::parse(keys, "builtin").expect("built-in keystroke must parse"),
            action: action.to_owned(),
            context: Some(ctx),
        })
        .collect()
}

/// Precedence policy for Level 0 keymap preset resolution (`ED12`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeymapConflictPolicy {
    /// Built-in bindings always win on conflict; conflicting plugin bindings are logged and
    /// skipped deterministically.
    #[default]
    BuiltinWins,
    /// When the user explicitly selects a plugin keymap preset in Preferences, its valid bindings
    /// override conflicting built-in bindings (while still enforcing `UINV4` bare-key safety and
    /// deterministic intra-preset deduplication).
    SelectedPresetWins,
}

/// Reason a binding was skipped or superseded during deterministic keymap resolution (`ED12`,
/// `UINV4`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeymapConflictReason {
    BareKeyDisallowed,
    ConflictWithBuiltin,
    ConflictWithPresetBinding,
    OverriddenBuiltin,
}

/// Structured diagnostic log entry emitted for every skipped or overridden binding (`ED12`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeymapConflict {
    pub preset_id: String,
    pub keys: String,
    pub context: String,
    pub skipped_action: String,
    pub winning_action: String,
    pub reason: KeymapConflictReason,
}

/// Origin of an effective binding in a [`ResolvedKeymap`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindingSource {
    Builtin,
    Plugin { preset_id: String },
}

/// One admitted binding in a resolved keymap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectiveKeyBinding {
    pub source: BindingSource,
    pub binding: KeyBindingSpec,
}

/// Result of deterministic keymap resolution (`ED12`, `UINV4`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedKeymap {
    pub active_preset: Option<String>,
    pub bindings: Vec<EffectiveKeyBinding>,
    pub conflicts: Vec<KeymapConflict>,
}

/// Resolves an optional single opt-in keymap preset against [`default_builtin_bindings`] (`ED12`).
pub fn resolve_keymap_preset(
    preset: Option<&RegisteredKeymap>,
    policy: KeymapConflictPolicy,
) -> ResolvedKeymap {
    match preset {
        None => ResolvedKeymap {
            active_preset: None,
            bindings: default_builtin_bindings()
                .into_iter()
                .map(|binding| EffectiveKeyBinding {
                    source: BindingSource::Builtin,
                    binding,
                })
                .collect(),
            conflicts: Vec::new(),
        },
        Some(preset) => resolve_keymap_presets(&[preset], policy),
    }
}

/// Resolves one or more presets (sorted by `namespaced_id` for `ED12`/`EINV9` determinism) against
/// [`default_builtin_bindings`].
pub fn resolve_keymap_presets(
    presets: &[&RegisteredKeymap],
    policy: KeymapConflictPolicy,
) -> ResolvedKeymap {
    let mut sorted_presets: Vec<&RegisteredKeymap> = presets.to_vec();
    sorted_presets.sort_by(|a, b| a.namespaced_id.cmp(&b.namespaced_id));

    let builtins = default_builtin_bindings();
    let mut conflicts = Vec::new();
    let mut accepted_plugin: Vec<EffectiveKeyBinding> = Vec::new();

    match policy {
        KeymapConflictPolicy::BuiltinWins => {
            let mut active: Vec<EffectiveKeyBinding> = builtins
                .into_iter()
                .map(|binding| EffectiveKeyBinding {
                    source: BindingSource::Builtin,
                    binding,
                })
                .collect();

            for preset in &sorted_presets {
                for candidate in &preset.bindings {
                    if let Some(reason) = bare_key_violation(candidate) {
                        conflicts.push(KeymapConflict {
                            preset_id: preset.namespaced_id.clone(),
                            keys: candidate.keys.canonical_string(),
                            context: format_opt_context(candidate.context),
                            skipped_action: candidate.action.clone(),
                            winning_action: reason.to_owned(),
                            reason: KeymapConflictReason::BareKeyDisallowed,
                        });
                        continue;
                    }
                    if let Some(existing) = active
                        .iter()
                        .find(|other| bindings_conflict(&other.binding, candidate))
                    {
                        let reason = match existing.source {
                            BindingSource::Builtin => KeymapConflictReason::ConflictWithBuiltin,
                            BindingSource::Plugin { .. } => {
                                KeymapConflictReason::ConflictWithPresetBinding
                            }
                        };
                        conflicts.push(KeymapConflict {
                            preset_id: preset.namespaced_id.clone(),
                            keys: candidate.keys.canonical_string(),
                            context: format_opt_context(candidate.context),
                            skipped_action: candidate.action.clone(),
                            winning_action: existing.binding.action.clone(),
                            reason,
                        });
                        continue;
                    }
                    active.push(EffectiveKeyBinding {
                        source: BindingSource::Plugin {
                            preset_id: preset.namespaced_id.clone(),
                        },
                        binding: candidate.clone(),
                    });
                }
            }

            ResolvedKeymap {
                active_preset: (sorted_presets.len() == 1)
                    .then(|| sorted_presets[0].namespaced_id.clone()),
                bindings: active,
                conflicts,
            }
        }
        KeymapConflictPolicy::SelectedPresetWins => {
            for preset in &sorted_presets {
                for candidate in &preset.bindings {
                    if let Some(reason) = bare_key_violation(candidate) {
                        conflicts.push(KeymapConflict {
                            preset_id: preset.namespaced_id.clone(),
                            keys: candidate.keys.canonical_string(),
                            context: format_opt_context(candidate.context),
                            skipped_action: candidate.action.clone(),
                            winning_action: reason.to_owned(),
                            reason: KeymapConflictReason::BareKeyDisallowed,
                        });
                        continue;
                    }
                    if let Some(existing) = accepted_plugin
                        .iter()
                        .find(|other| bindings_conflict(&other.binding, candidate))
                    {
                        conflicts.push(KeymapConflict {
                            preset_id: preset.namespaced_id.clone(),
                            keys: candidate.keys.canonical_string(),
                            context: format_opt_context(candidate.context),
                            skipped_action: candidate.action.clone(),
                            winning_action: existing.binding.action.clone(),
                            reason: KeymapConflictReason::ConflictWithPresetBinding,
                        });
                        continue;
                    }
                    accepted_plugin.push(EffectiveKeyBinding {
                        source: BindingSource::Plugin {
                            preset_id: preset.namespaced_id.clone(),
                        },
                        binding: candidate.clone(),
                    });
                }
            }

            let mut active = Vec::with_capacity(builtins.len() + accepted_plugin.len());
            for builtin in builtins {
                if let Some(winner) = accepted_plugin
                    .iter()
                    .find(|other| bindings_conflict(&other.binding, &builtin))
                {
                    let preset_id = match &winner.source {
                        BindingSource::Plugin { preset_id } => preset_id.clone(),
                        BindingSource::Builtin => String::new(),
                    };
                    conflicts.push(KeymapConflict {
                        preset_id,
                        keys: builtin.keys.canonical_string(),
                        context: format_opt_context(builtin.context),
                        skipped_action: builtin.action,
                        winning_action: winner.binding.action.clone(),
                        reason: KeymapConflictReason::OverriddenBuiltin,
                    });
                } else {
                    active.push(EffectiveKeyBinding {
                        source: BindingSource::Builtin,
                        binding: builtin,
                    });
                }
            }
            active.extend(accepted_plugin);

            ResolvedKeymap {
                active_preset: (sorted_presets.len() == 1)
                    .then(|| sorted_presets[0].namespaced_id.clone()),
                bindings: active,
                conflicts,
            }
        }
    }
}

fn bare_key_violation(spec: &KeyBindingSpec) -> Option<&'static str> {
    let first = spec.keys.keystrokes().first()?;
    if first.is_unmodified_letter_digit_or_space() && !context_allows_unmodified_key(spec.context) {
        Some("unmodified letter, digit, or Space is only allowed in Sheet, Dialog, or TextField")
    } else {
        None
    }
}

fn bindings_conflict(a: &KeyBindingSpec, b: &KeyBindingSpec) -> bool {
    a.keys.overlaps(&b.keys) && contexts_coactive(a.context, b.context)
}

fn format_opt_context(ctx: Option<KeyContextName>) -> String {
    ctx.map_or_else(|| "<global>".to_owned(), |c| c.as_str().to_owned())
}

// ============================================================================
// Unified LoadedBundle & Level0Registry
// ============================================================================

/// Complete, validated Level 0 bundle payload ready for mounting and clean teardown (`E1.3`).
#[derive(Clone, Debug)]
pub struct LoadedBundle {
    pub manifest: PluginManifest,
    pub part_packs: Vec<PartPackBytes>,
    pub part_source_ids: Vec<String>,
    pub themes: Vec<RegisteredTheme>,
    pub templates: Vec<RegisteredTemplate>,
    pub keymaps: Vec<RegisteredKeymap>,
}

impl LoadedBundle {
    /// Loads and validates every declared Level 0 asset from `source` without mutating any host
    /// state (`E1.3`, `ETC-bundle-load`).
    pub fn from_source(source: &PluginSource) -> Result<Self, BundleError> {
        source.verify_layout()?;
        let manifest = source.manifest().clone();

        let part_packs = read_part_packs(source)?;
        let mut scratch = Catalog::builtin();
        let mut part_source_ids = Vec::new();
        for pack in &part_packs {
            let mounted = mount_part_pack_into(pack, &mut scratch)?;
            part_source_ids.extend(mounted.source_ids);
        }

        let themes = load_bundle_themes(source)?;
        let templates = load_bundle_templates(source)?;
        let keymaps = load_bundle_keymaps(source)?;

        Ok(Self {
            manifest,
            part_packs,
            part_source_ids,
            themes,
            templates,
            keymaps,
        })
    }
}

/// Deterministic host registry for enabled Level 0 content bundles (`E1.3`, `ED12`, `ETC-bundle-load`).
///
/// Tracks enabled plugins in lexicographical `PluginId` order (`ED12`), mounts `.olib`/`.opart`
/// packs into `omnia-parts::Catalog`, exposes namespaced `omnia-theme` themes, exposes validated
/// `.omnia` schematic templates, manages opt-in keymap presets with deterministic conflict
/// resolution, and cleanly tears down all four asset kinds when a plugin is disabled.
#[derive(Clone, Debug)]
pub struct Level0Registry {
    base_catalog: Catalog,
    catalog: Catalog,
    bundles: BTreeMap<PluginId, LoadedBundle>,
    themes: BTreeMap<String, RegisteredTheme>,
    templates: BTreeMap<String, RegisteredTemplate>,
    keymaps: BTreeMap<String, RegisteredKeymap>,
    active_theme_id: Option<String>,
    selected_keymap_id: Option<String>,
    selected_keymap_policy: KeymapConflictPolicy,
}

impl Default for Level0Registry {
    fn default() -> Self {
        Self::new()
    }
}

impl Level0Registry {
    /// Creates an empty Level 0 registry backed by [`Catalog::builtin`].
    pub fn new() -> Self {
        Self::with_base_catalog(Catalog::builtin())
    }

    /// Creates a Level 0 registry backed by a caller-supplied base [`Catalog`].
    pub fn with_base_catalog(base_catalog: Catalog) -> Self {
        Self {
            catalog: base_catalog.clone(),
            base_catalog,
            bundles: BTreeMap::new(),
            themes: BTreeMap::new(),
            templates: BTreeMap::new(),
            keymaps: BTreeMap::new(),
            active_theme_id: None,
            selected_keymap_id: None,
            selected_keymap_policy: KeymapConflictPolicy::SelectedPresetWins,
        }
    }

    /// Validates and enables all Level 0 assets from `source` atomically (`ETC-bundle-load`).
    ///
    /// Re-enabling an already-enabled `PluginId` replaces its previous bundle assets cleanly. On
    /// any validation or duplicate-part conflict, the registry stays unchanged.
    pub fn enable_from_source(&mut self, source: &PluginSource) -> Result<(), BundleError> {
        let bundle = LoadedBundle::from_source(source)?;
        let id = bundle.manifest.id.clone();

        let mut next_bundles = self.bundles.clone();
        next_bundles.insert(id, bundle);

        let next_catalog = build_catalog(&self.base_catalog, &next_bundles)?;
        let (next_themes, next_templates, next_keymaps) = build_asset_maps(&next_bundles);

        self.bundles = next_bundles;
        self.catalog = next_catalog;
        self.themes = next_themes;
        self.templates = next_templates;
        self.keymaps = next_keymaps;
        self.prune_selections();
        Ok(())
    }

    /// Validates and enables a runnable [`PluginRecord`] from [`PluginHost`] (`EINV8`),
    /// re-verifying the live source's `id`, `tree_digest`, and `archive_digest` against the
    /// discovered record before mounting.
    pub fn enable_record(
        &mut self,
        record: &PluginRecord,
        load_options: LoadOptions,
    ) -> Result<(), BundleError> {
        if !record.state.is_runnable() {
            return Err(BundleError::PluginNotRunnable {
                plugin_id: record.id.to_string(),
                state: record.state.label().to_owned(),
            });
        }
        let source = open_verified_record_source(record, load_options)?;
        self.enable_from_source(&source)
    }

    /// Disables `id` and removes all of its mounted parts, themes, templates, and keymap presets
    /// cleanly (`ETC-bundle-load`).
    ///
    /// Returns `Ok(true)` if `id` had been enabled, or `Ok(false)` if it was not present. If
    /// rebuilding the remaining catalog fails on transient I/O, `self` is left untouched and the
    /// error is returned.
    pub fn disable(&mut self, id: &PluginId) -> Result<bool, BundleError> {
        if !self.bundles.contains_key(id) {
            return Ok(false);
        }
        let mut next_bundles = self.bundles.clone();
        next_bundles.remove(id);
        let next_catalog = build_catalog(&self.base_catalog, &next_bundles)?;
        let (next_themes, next_templates, next_keymaps) = build_asset_maps(&next_bundles);
        self.bundles = next_bundles;
        self.catalog = next_catalog;
        self.themes = next_themes;
        self.templates = next_templates;
        self.keymaps = next_keymaps;
        self.prune_selections();
        Ok(true)
    }

    /// Synchronizes this Level 0 registry against every record in `host` in deterministic
    /// `PluginId` order (`ED12`, `EINV8`, `EINV9`).
    ///
    /// Non-runnable plugins (`Disabled`, `UntrustedWorkspace`, `PendingConsent`, `Faulted`, etc.)
    /// are cleanly torn down; valid runnable plugins with bundle contributions are verified against
    /// their discovered `id`, `tree_digest`, and `archive_digest` before enabling; any runnable
    /// plugin whose bundle assets fail verification or validation is skipped and its error is
    /// returned.
    pub fn sync_from_host(&mut self, host: &PluginHost) -> BTreeMap<PluginId, BundleError> {
        let mut errors = BTreeMap::new();
        let mut next_bundles = BTreeMap::new();
        let load_options = host.config().load_options;

        for record in host.runnable_plugins() {
            let bundles = &record.manifest.contributions.bundles;
            let has_bundle_assets = !bundles.parts.is_empty()
                || !bundles.themes.is_empty()
                || !bundles.templates.is_empty()
                || !bundles.keymaps.is_empty();
            if !has_bundle_assets {
                continue;
            }
            match open_verified_record_source(record, load_options)
                .and_then(|source| LoadedBundle::from_source(&source))
            {
                Ok(bundle) => {
                    next_bundles.insert(record.id.clone(), bundle);
                }
                Err(err) => {
                    errors.insert(record.id.clone(), err);
                }
            }
        }

        // Rebuild catalog incrementally so a part-id collision on a later plugin only rejects that
        // plugin without dropping earlier valid bundles.
        let mut accepted_bundles = BTreeMap::new();
        let mut catalog = self.base_catalog.clone();
        for (id, bundle) in next_bundles {
            let mut candidate = catalog.clone();
            let mut mount_err = None;
            for pack in &bundle.part_packs {
                if let Err(err) = mount_part_pack_into(pack, &mut candidate) {
                    mount_err = Some(err);
                    break;
                }
            }
            if let Some(err) = mount_err {
                errors.insert(id, err);
            } else {
                catalog = candidate;
                accepted_bundles.insert(id, bundle);
            }
        }

        let (next_themes, next_templates, next_keymaps) = build_asset_maps(&accepted_bundles);
        self.bundles = accepted_bundles;
        self.catalog = catalog;
        self.themes = next_themes;
        self.templates = next_templates;
        self.keymaps = next_keymaps;
        self.prune_selections();
        errors
    }

    pub fn enabled_plugins(&self) -> impl Iterator<Item = &PluginId> {
        self.bundles.keys()
    }

    pub fn is_enabled(&self, id: &PluginId) -> bool {
        self.bundles.contains_key(id)
    }

    pub fn bundle(&self, id: &PluginId) -> Option<&LoadedBundle> {
        self.bundles.get(id)
    }

    pub const fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    pub const fn themes(&self) -> &BTreeMap<String, RegisteredTheme> {
        &self.themes
    }

    pub fn theme(&self, namespaced_id: &str) -> Option<&RegisteredTheme> {
        self.themes.get(namespaced_id)
    }

    /// Selects a registered namespaced plugin theme (or `None` to return to built-in themes).
    pub fn select_theme(&mut self, namespaced_id: Option<&str>) -> Result<(), BundleError> {
        match namespaced_id {
            None => {
                self.active_theme_id = None;
                Ok(())
            }
            Some(id) => {
                if !self.themes.contains_key(id) {
                    return Err(BundleError::ThemeNotFound(id.to_owned()));
                }
                self.active_theme_id = Some(id.to_owned());
                Ok(())
            }
        }
    }

    pub fn active_theme_id(&self) -> Option<&str> {
        self.active_theme_id.as_deref()
    }

    /// Resolves the currently active [`Theme`] (selected plugin theme, or built-in `GRAPHITE` /
    /// `GRAY` when none is selected).
    pub fn resolve_active_theme(&self, prefer_dark: bool) -> &Theme {
        if let Some(id) = &self.active_theme_id
            && let Some(theme) = self.themes.get(id)
        {
            return theme.resolve(prefer_dark);
        }
        if prefer_dark { &GRAPHITE } else { &GRAY }
    }

    pub const fn templates(&self) -> &BTreeMap<String, RegisteredTemplate> {
        &self.templates
    }

    pub fn template(&self, namespaced_id: &str) -> Option<&RegisteredTemplate> {
        self.templates.get(namespaced_id)
    }

    pub const fn keymaps(&self) -> &BTreeMap<String, RegisteredKeymap> {
        &self.keymaps
    }

    pub fn keymap(&self, namespaced_id: &str) -> Option<&RegisteredKeymap> {
        self.keymaps.get(namespaced_id)
    }

    /// Opts in to a registered keymap preset (or `None` to revert to the built-in keymap) and
    /// returns its deterministically resolved bindings and conflict log (`ED12`).
    pub fn select_keymap(
        &mut self,
        namespaced_id: Option<&str>,
        policy: KeymapConflictPolicy,
    ) -> Result<ResolvedKeymap, BundleError> {
        match namespaced_id {
            None => {
                self.selected_keymap_id = None;
                self.selected_keymap_policy = policy;
                Ok(resolve_keymap_preset(None, policy))
            }
            Some(id) => {
                let preset = self
                    .keymaps
                    .get(id)
                    .ok_or_else(|| BundleError::KeymapNotFound(id.to_owned()))?;
                self.selected_keymap_id = Some(id.to_owned());
                self.selected_keymap_policy = policy;
                Ok(resolve_keymap_preset(Some(preset), policy))
            }
        }
    }

    pub fn selected_keymap_id(&self) -> Option<&str> {
        self.selected_keymap_id.as_deref()
    }

    /// Returns the currently active resolved keymap (built-in only when no preset is selected).
    pub fn active_keymap(&self) -> ResolvedKeymap {
        let preset = self
            .selected_keymap_id
            .as_deref()
            .and_then(|id| self.keymaps.get(id));
        resolve_keymap_preset(preset, self.selected_keymap_policy)
    }

    fn prune_selections(&mut self) {
        if let Some(id) = &self.active_theme_id
            && !self.themes.contains_key(id)
        {
            self.active_theme_id = None;
        }
        if let Some(id) = &self.selected_keymap_id
            && !self.keymaps.contains_key(id)
        {
            self.selected_keymap_id = None;
        }
    }
}

fn open_verified_record_source(
    record: &PluginRecord,
    load_options: LoadOptions,
) -> Result<PluginSource, BundleError> {
    let source = PluginSource::open_with_options(&record.path, load_options)?;
    if source.manifest().id != record.id {
        return Err(BundleError::SourceMismatch {
            plugin_id: record.id.to_string(),
            reason: format!(
                "expected plugin id {:?}, found {:?}",
                record.id,
                source.manifest().id
            ),
        });
    }
    let tree_digest = source.tree_digest()?;
    if tree_digest != record.tree_digest {
        return Err(BundleError::SourceMismatch {
            plugin_id: record.id.to_string(),
            reason: format!(
                "tree digest mismatch (discovered {}, on disk {})",
                record.tree_digest, tree_digest
            ),
        });
    }
    let archive_digest = source.archive_digest()?;
    if archive_digest != record.archive_digest {
        return Err(BundleError::SourceMismatch {
            plugin_id: record.id.to_string(),
            reason: "archive digest mismatch against discovered record".to_owned(),
        });
    }
    Ok(source)
}

fn build_catalog(
    base: &Catalog,
    bundles: &BTreeMap<PluginId, LoadedBundle>,
) -> Result<Catalog, BundleError> {
    let mut catalog = base.clone();
    for bundle in bundles.values() {
        for pack in &bundle.part_packs {
            mount_part_pack_into(pack, &mut catalog)?;
        }
    }
    Ok(catalog)
}

type AssetMaps = (
    BTreeMap<String, RegisteredTheme>,
    BTreeMap<String, RegisteredTemplate>,
    BTreeMap<String, RegisteredKeymap>,
);

fn build_asset_maps(bundles: &BTreeMap<PluginId, LoadedBundle>) -> AssetMaps {
    let mut themes = BTreeMap::new();
    let mut templates = BTreeMap::new();
    let mut keymaps = BTreeMap::new();

    for bundle in bundles.values() {
        for theme in &bundle.themes {
            themes.insert(theme.namespaced_id.clone(), theme.clone());
        }
        for template in &bundle.templates {
            templates.insert(template.namespaced_id.clone(), template.clone());
        }
        for keymap in &bundle.keymaps {
            keymaps.insert(keymap.namespaced_id.clone(), keymap.clone());
        }
    }
    (themes, templates, keymaps)
}

// ============================================================================
// Shared validation helpers
// ============================================================================

fn require_bundle_capability(
    manifest: &PluginManifest,
    cap: Capability,
    field: &str,
) -> Result<(), BundleError> {
    if !manifest.permissions.capabilities.contains(&cap) {
        return Err(BundleError::Plugin(PluginError::InvalidField {
            field: field.to_owned(),
            reason: format!("declaring bundle assets requires capability \"{cap}\""),
        }));
    }
    Ok(())
}

fn read_bounded_entry(
    source: &PluginSource,
    path: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, BundleError> {
    if let Some(size) = source.entry_size(path)
        && size > max_bytes as u64
    {
        return Err(BundleError::Plugin(PluginError::EntryTooLarge {
            path: path.to_owned(),
            limit: max_bytes as u64,
            actual: size,
        }));
    }
    let bytes = source.read(path)?;
    if bytes.len() > max_bytes {
        return Err(BundleError::Plugin(PluginError::EntryTooLarge {
            path: path.to_owned(),
            limit: max_bytes as u64,
            actual: bytes.len() as u64,
        }));
    }
    Ok(bytes)
}

fn utf8_str<'a>(path: &str, bytes: &'a [u8]) -> Result<&'a str, BundleError> {
    std::str::from_utf8(bytes).map_err(|err| {
        BundleError::Plugin(PluginError::NotUtf8 {
            path: path.to_owned(),
            offset: err.valid_up_to(),
        })
    })
}

fn validate_display_text(
    path: &str,
    field: &str,
    value: &str,
    max_bytes: usize,
) -> Result<(), BundleError> {
    if value.trim().is_empty() {
        return Err(BundleError::InvalidAsset {
            path: path.to_owned(),
            reason: format!("{field} must not be empty"),
        });
    }
    if value.len() > max_bytes {
        return Err(BundleError::InvalidAsset {
            path: path.to_owned(),
            reason: format!("{field} exceeds {max_bytes} bytes"),
        });
    }
    if value.chars().any(char::is_control) {
        return Err(BundleError::InvalidAsset {
            path: path.to_owned(),
            reason: format!("{field} must not contain control characters"),
        });
    }
    Ok(())
}

fn validate_multiline_text(
    path: &str,
    field: &str,
    value: &str,
    max_bytes: usize,
) -> Result<(), BundleError> {
    if value.len() > max_bytes {
        return Err(BundleError::InvalidAsset {
            path: path.to_owned(),
            reason: format!("{field} exceeds {max_bytes} bytes"),
        });
    }
    if value.chars().any(|c| c.is_control() && c != '\n') {
        return Err(BundleError::InvalidAsset {
            path: path.to_owned(),
            reason: format!("{field} must not contain control characters other than LF"),
        });
    }
    Ok(())
}
