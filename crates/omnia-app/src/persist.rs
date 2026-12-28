//! Preferences, recent files and window state on disk (UD10, UD14, UINV10, UK13, UK14, WD12,
//! WK10).
//!
//! - Preferences live in `prefs.ron` inside the per-user configuration directory (`%APPDATA%\Omnia`
//!   on Windows, `$XDG_CONFIG_HOME/omnia` or `~/.config/omnia` on Linux).
//! - State (`recent.ron`, `projects.ron`, `window.ron`, `recovery/`) lives inside the per-user state directory
//!   (`%LOCALAPPDATA%\Omnia` on Windows, `$XDG_STATE_HOME/omnia` or `~/.local/state/omnia` on
//!   Linux).
//! - Writes go through [`write_atomic`] (exclusive temp file in the destination directory,
//!   flush/sync, close, rename) so a failure leaves any existing file untouched and no temp file
//!   behind.
//! - Serialization uses canonical RON with `\n` line endings and fixed struct field ordering so
//!   every file round-trips byte for byte (`UINV10`).
//! - Wiring preferences serialize via the plain mirror [`WiringPrefsFile`] and validate through
//!   [`WiringPrefs::new`], rejecting and reporting invalid thresholds such as `0` (`UD14`,
//!   `WD12`).

use crate::actions::EngineChoice;
use crate::chrome::title_bar::{DEFAULT_WINDOW_SIZE, MIN_WINDOW_SIZE};
use crate::home::preview::PreviewSummary;
use crate::theme::ThemeChoice;
use gpui::{App, Bounds, DisplayId, Global, Pixels, Size, Window, WindowBounds, point, px, size};
use omnia_canvas::{Camera, LayerVisibility};
use omnia_doc::Pt;
use omnia_doc::prefs::{InvalidFollowThreshold, SelectMode, WiringPrefs};
use omnia_sim::{EmitError, SolverOptions};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Preference file name (`UK14`).
pub const PREFS_FILE_NAME: &str = "prefs.ron";
/// Recent files state file name (`UK14`).
pub const RECENT_FILE_NAME: &str = "recent.ron";
/// Saved project folders state file name (`UK14`, `UD26`).
pub const PROJECTS_FILE_NAME: &str = "projects.ron";
/// Window state file name (`UK14`).
pub const WINDOW_FILE_NAME: &str = "window.ron";
/// Recovery directory name under the state directory (`UK14`).
pub const RECOVERY_DIR_NAME: &str = "recovery";
/// Maximum number of recent files kept (`UK13`).
pub const RECENT_FILES_MAX: usize = 20;

const APP_DIR_WINDOWS: &str = "Omnia";
const APP_DIR_UNIX: &str = "omnia";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Errors returned when loading, validating or saving persisted shell files (`UD10`, `UD14`).
#[derive(Debug)]
pub enum PersistError {
    Io(io::Error),
    Format(String),
    InvalidWiring(InvalidFollowThreshold),
    InvalidSimulator(EmitError),
    InvalidRecent(String),
    InvalidProject(String),
    InvalidWindow(String),
}

impl fmt::Display for PersistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "I/O error: {err}"),
            Self::Format(msg) => write!(f, "invalid file format: {msg}"),
            Self::InvalidWiring(err) => write!(f, "invalid wiring preference: {err}"),
            Self::InvalidSimulator(err) => write!(f, "invalid simulator preference: {err}"),
            Self::InvalidRecent(msg) => write!(f, "invalid recent file entry: {msg}"),
            Self::InvalidProject(msg) => write!(f, "invalid project folder: {msg}"),
            Self::InvalidWindow(msg) => write!(f, "invalid window state: {msg}"),
        }
    }
}

impl std::error::Error for PersistError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::InvalidWiring(err) => Some(err),
            Self::InvalidSimulator(err) => Some(err),
            Self::Format(_)
            | Self::InvalidRecent(_)
            | Self::InvalidProject(_)
            | Self::InvalidWindow(_) => None,
        }
    }
}

impl From<io::Error> for PersistError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<InvalidFollowThreshold> for PersistError {
    fn from(err: InvalidFollowThreshold) -> Self {
        Self::InvalidWiring(err)
    }
}

/// Startup outcome when reading a shell state or preference file (`UD10`).
#[derive(Debug)]
pub enum LoadOutcome<T> {
    /// The file existed, parsed cleanly and passed validation.
    Loaded(T),
    /// The file was not found; defaults are returned and nothing is written to disk.
    Missing(T),
    /// The file could not be read, could not be parsed, or failed validation; defaults are
    /// returned in memory and the existing file is left untouched.
    Unreadable { fallback: T, error: PersistError },
}

impl<T> LoadOutcome<T> {
    /// Returns the loaded value or fallback default.
    pub fn value(&self) -> &T {
        match self {
            Self::Loaded(v) | Self::Missing(v) | Self::Unreadable { fallback: v, .. } => v,
        }
    }

    /// Consumes the outcome and returns the loaded value or fallback default.
    pub fn into_value(self) -> T {
        match self {
            Self::Loaded(v) | Self::Missing(v) | Self::Unreadable { fallback: v, .. } => v,
        }
    }

    /// Returns the error if the file existed but could not be read or validated.
    pub fn error(&self) -> Option<&PersistError> {
        match self {
            Self::Loaded(_) | Self::Missing(_) => None,
            Self::Unreadable { error, .. } => Some(error),
        }
    }

    /// Whether the file was absent on disk (for `prefs.ron`, indicates first run per `UD10`).
    pub fn is_missing(&self) -> bool {
        matches!(self, Self::Missing(_))
    }
}

/// Per-user configuration and state directories resolved from environment variables (`UD10`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dirs {
    pub config: PathBuf,
    pub state: PathBuf,
}

impl Dirs {
    /// Resolves `config` and `state` from the current process environment (`UD10`).
    ///
    /// Returns `None` if the required environment variables are unset or empty.
    pub fn from_env() -> Option<Self> {
        Self::from_env_for_platform(cfg!(target_os = "windows"), &mut |key| {
            std::env::var_os(key)
        })
    }

    fn from_env_for_platform(
        is_windows: bool,
        get: &mut dyn FnMut(&str) -> Option<OsString>,
    ) -> Option<Self> {
        if is_windows {
            Self::from_env_windows(get)
        } else {
            Self::from_env_unix(get)
        }
    }

    fn from_env_windows(get: &mut dyn FnMut(&str) -> Option<OsString>) -> Option<Self> {
        let appdata = abs_windows_env(get("APPDATA"))?;
        let local_appdata = abs_windows_env(get("LOCALAPPDATA"))?;
        Some(Self {
            config: PathBuf::from(appdata).join(APP_DIR_WINDOWS),
            state: PathBuf::from(local_appdata).join(APP_DIR_WINDOWS),
        })
    }

    fn from_env_unix(get: &mut dyn FnMut(&str) -> Option<OsString>) -> Option<Self> {
        let config_base = match abs_unix_env(get("XDG_CONFIG_HOME")) {
            Some(dir) => PathBuf::from(dir),
            None => PathBuf::from(abs_unix_env(get("HOME"))?).join(".config"),
        };
        let state_base = match abs_unix_env(get("XDG_STATE_HOME")) {
            Some(dir) => PathBuf::from(dir),
            None => PathBuf::from(abs_unix_env(get("HOME"))?)
                .join(".local")
                .join("state"),
        };
        Some(Self {
            config: config_base.join(APP_DIR_UNIX),
            state: state_base.join(APP_DIR_UNIX),
        })
    }

    /// Path to `prefs.ron` inside `config` (`UK14`).
    pub fn prefs_path(&self) -> PathBuf {
        self.config.join(PREFS_FILE_NAME)
    }

    /// Path to `recent.ron` inside `state` (`UK14`).
    pub fn recent_path(&self) -> PathBuf {
        self.state.join(RECENT_FILE_NAME)
    }

    /// Path to `projects.ron` inside `state` (`UK14`, `UD26`).
    pub fn projects_path(&self) -> PathBuf {
        self.state.join(PROJECTS_FILE_NAME)
    }

    /// Path to `window.ron` inside `state` (`UK14`).
    pub fn window_path(&self) -> PathBuf {
        self.state.join(WINDOW_FILE_NAME)
    }

    /// Path to `recovery/` inside `state` (`UK14`).
    pub fn recovery_dir(&self) -> PathBuf {
        self.state.join(RECOVERY_DIR_NAME)
    }
}

fn abs_windows_env(value: Option<OsString>) -> Option<OsString> {
    value.filter(|v| is_windows_absolute(v))
}

fn abs_unix_env(value: Option<OsString>) -> Option<OsString> {
    value.filter(|v| is_unix_absolute(v))
}

fn is_windows_absolute(path: &OsStr) -> bool {
    let bytes = path.as_encoded_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    let unc = bytes.starts_with(b"\\\\") || bytes.starts_with(b"//");
    drive || unc
}

fn is_unix_absolute(path: &OsStr) -> bool {
    path.as_encoded_bytes().starts_with(b"/")
}

/// Writes `bytes` to `path` via an exclusive temporary file in the same directory, flushing and
/// syncing before closing and renaming over `path` (`UD10`).
///
/// On any failure, any temporary file created is removed and any existing `path` is left untouched.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_with(path, |file| file.write_all(bytes))
}

fn write_atomic_with(
    path: &Path,
    write_fn: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent)?;

    let stem = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("omnia");
    let (temp_path, mut temp_file) = create_exclusive_temp_file(parent, stem)?;

    let write_res = (|| -> io::Result<()> {
        write_fn(&mut temp_file)?;
        temp_file.flush()?;
        temp_file.sync_all()?;
        Ok(())
    })();
    // Close the file handle before renaming or removing (required on Windows).
    drop(temp_file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }

    #[cfg(unix)]
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }

    Ok(())
}

fn create_exclusive_temp_file(parent: &Path, stem: &str) -> io::Result<(PathBuf, File)> {
    let pid = std::process::id();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    for _ in 0..1024 {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{stem}.{pid}-{stamp}-{seq}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "failed to allocate unique temporary file",
    ))
}

fn ron_config() -> ron::ser::PrettyConfig {
    ron::ser::PrettyConfig::new()
        .struct_names(true)
        .new_line("\n")
}

fn to_ron_bytes<T: Serialize>(value: &T) -> Result<String, PersistError> {
    let mut text = ron::ser::to_string_pretty(value, ron_config())
        .map_err(|err| PersistError::Format(err.to_string()))?;
    text.push('\n');
    Ok(text)
}

fn read_utf8(path: &Path) -> Result<String, PersistError> {
    let bytes = fs::read(path)?;
    String::from_utf8(bytes).map_err(|err| PersistError::Format(format!("invalid UTF-8: {err}")))
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "ThemeChoice")]
enum ThemeChoiceSerde {
    Graphite,
    Gray,
    System,
}

/// Schematic symbol standard preference (`UD14`, `UQ12`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SymbolStyle {
    #[default]
    Ieee,
    Iec,
}

/// File-backed mirror of [`SelectMode`] (`UD14`, `WD12`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SelectModeFile {
    Enclosed,
    Intersecting,
}

impl From<SelectMode> for SelectModeFile {
    fn from(mode: SelectMode) -> Self {
        match mode {
            SelectMode::Enclosed => Self::Enclosed,
            SelectMode::Intersecting => Self::Intersecting,
        }
    }
}

impl From<SelectModeFile> for SelectMode {
    fn from(mode: SelectModeFile) -> Self {
        match mode {
            SelectModeFile::Enclosed => Self::Enclosed,
            SelectModeFile::Intersecting => Self::Intersecting,
        }
    }
}

/// Plain mirror of [`WiringPrefs`] for `prefs.ron` (`UD14`, `WD12`, `WK10`).
///
/// Always validated through [`WiringPrefs::new`] via [`WiringPrefsFile::to_prefs`] before use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WiringPrefsFile {
    pub follow_on_move: bool,
    pub follow_pin_threshold: u16,
    pub select_mode: SelectModeFile,
    pub delete_wires_with_part: bool,
    /// Show a description under each part name in the part dropdowns (U6.3,
    /// `docs/omnia-5-review.md` item 7). Not a document wiring preference: it lives in this
    /// category of `prefs.ron` (UD14) and defaults to on, also for files written before it.
    #[serde(default = "default_part_descriptions")]
    pub part_descriptions: bool,
}

fn default_part_descriptions() -> bool {
    true
}

impl WiringPrefsFile {
    /// Validates and converts into [`WiringPrefs`] through its checked constructor (`UD14`).
    pub fn to_prefs(&self) -> Result<WiringPrefs, InvalidFollowThreshold> {
        WiringPrefs::new(
            self.follow_on_move,
            self.follow_pin_threshold,
            self.select_mode.into(),
            self.delete_wires_with_part,
        )
    }
}

impl From<WiringPrefs> for WiringPrefsFile {
    fn from(prefs: WiringPrefs) -> Self {
        Self {
            follow_on_move: prefs.follow_on_move,
            follow_pin_threshold: prefs.follow_pin_threshold(),
            select_mode: prefs.select_mode.into(),
            delete_wires_with_part: prefs.delete_wires_with_part,
            part_descriptions: default_part_descriptions(),
        }
    }
}

impl Default for WiringPrefsFile {
    fn default() -> Self {
        Self::from(WiringPrefs::default())
    }
}

/// File-backed default simulation engine (`SD1`, `SQ6`, `S4.3`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SimEngineFile {
    #[default]
    Ngspice,
    RiscPreview,
}

impl From<EngineChoice> for SimEngineFile {
    fn from(choice: EngineChoice) -> Self {
        match choice {
            EngineChoice::Ngspice => Self::Ngspice,
            EngineChoice::RiscPreview => Self::RiscPreview,
        }
    }
}

impl From<SimEngineFile> for EngineChoice {
    fn from(engine: SimEngineFile) -> Self {
        match engine {
            SimEngineFile::Ngspice => Self::Ngspice,
            SimEngineFile::RiscPreview => Self::RiscPreview,
        }
    }
}

/// Plain mirror of simulator defaults and `SK2` solver tolerances for `prefs.ron` (`S4.3`,
/// `SQ6`, `UINV10`).
///
/// Validated through [`SolverOptions::validate`] via [`Self::to_solver_options`] before use.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SimulatorPrefsFile {
    pub engine: SimEngineFile,
    pub reltol: f64,
    pub abstol: f64,
    pub vntol: f64,
    pub itl1: u32,
}

impl SimulatorPrefsFile {
    /// Builds a [`SimulatorPrefsFile`] from an engine choice and validated [`SolverOptions`].
    pub fn from_solver_options(engine: SimEngineFile, options: SolverOptions) -> Self {
        Self {
            engine,
            reltol: options.reltol,
            abstol: options.abstol,
            vntol: options.vntol,
            itl1: options.itl1,
        }
    }

    /// Validates and converts stored tolerances into [`SolverOptions`] (`SK2`, `SK3`).
    pub fn to_solver_options(&self) -> Result<SolverOptions, EmitError> {
        let options = SolverOptions {
            reltol: self.reltol,
            abstol: self.abstol,
            vntol: self.vntol,
            itl1: self.itl1,
            ..SolverOptions::INTERACTIVE
        };
        options.validate()?;
        Ok(options)
    }
}

impl Default for SimulatorPrefsFile {
    fn default() -> Self {
        Self::from_solver_options(SimEngineFile::default(), SolverOptions::INTERACTIVE)
    }
}

/// Persisted user preferences (`UD10`, `UD14`, `UQ5`, `UQ12`, `SQ6`, `K9`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Prefs {
    #[serde(with = "ThemeChoiceSerde")]
    pub theme: ThemeChoice,
    pub symbols: SymbolStyle,
    pub autosave: bool,
    pub wiring: WiringPrefsFile,
    #[serde(default)]
    pub simulator: SimulatorPrefsFile,
    /// When `true`, keeps full symbol sprites at far zoom even on 500+ part sheets (disables K9
    /// filled LOD quad replacement).
    #[serde(default)]
    pub always_draw_sprites: bool,
    /// WK11: draw visual wire hops at crossings (off by default, also for legacy files).
    #[serde(default)]
    pub wire_hops: bool,
    /// Layer visibility (UD14, UD22, UQ23): user-level, every layer on when the block is absent.
    #[serde(default)]
    pub visibility: VisibilityPrefsFile,
}

impl Global for Prefs {}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            symbols: SymbolStyle::default(),
            autosave: true,
            wiring: WiringPrefsFile::default(),
            simulator: SimulatorPrefsFile::default(),
            always_draw_sprites: false,
            wire_hops: false,
            visibility: VisibilityPrefsFile::default(),
        }
    }
}

/// The `visibility` block of `prefs.ron` (UD14, UD22, UQ23): which sheet layers are drawn.
/// Every field defaults to on when absent, so older files load with every layer on and
/// round-trip deterministically (UINV10). Converts to the canvas's [`LayerVisibility`] (T8.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisibilityPrefsFile {
    #[serde(default = "layer_on")]
    pub designators: bool,
    #[serde(default = "layer_on")]
    pub values: bool,
    #[serde(default = "layer_on")]
    pub net_names: bool,
    #[serde(default = "layer_on")]
    pub pin_numbers: bool,
    #[serde(default = "layer_on")]
    pub grid: bool,
}

const fn layer_on() -> bool {
    true
}

impl VisibilityPrefsFile {
    /// Every layer shown (the default).
    pub const ALL: Self = Self {
        designators: true,
        values: true,
        net_names: true,
        pin_numbers: true,
        grid: true,
    };

    /// How many layers are shown.
    pub fn visible_count(&self) -> usize {
        [
            self.designators,
            self.values,
            self.net_names,
            self.pin_numbers,
            self.grid,
        ]
        .into_iter()
        .filter(|on| *on)
        .count()
    }

    /// The canvas flags for these preferences.
    pub fn layers(&self) -> LayerVisibility {
        LayerVisibility {
            designators: self.designators,
            values: self.values,
            net_names: self.net_names,
            pin_numbers: self.pin_numbers,
            grid: self.grid,
        }
    }
}

impl Default for VisibilityPrefsFile {
    fn default() -> Self {
        Self::ALL
    }
}

impl Prefs {
    /// Validates all preference fields, rejecting invalid wiring thresholds and solver options
    /// (`UD14`, `SK2`).
    pub fn validate(&self) -> Result<WiringPrefs, PersistError> {
        let wiring = self
            .wiring
            .to_prefs()
            .map_err(PersistError::InvalidWiring)?;
        self.simulator
            .to_solver_options()
            .map_err(PersistError::InvalidSimulator)?;
        Ok(wiring)
    }

    /// Serializes preferences to deterministic RON after validation (`UINV10`).
    pub fn to_ron_string(&self) -> Result<String, PersistError> {
        self.validate()?;
        to_ron_bytes(self)
    }

    /// Parses and validates preferences from RON text, rejecting invalid thresholds (`UD14`).
    pub fn from_ron_str(text: &str) -> Result<Self, PersistError> {
        let prefs: Self =
            ron::from_str(text).map_err(|err| PersistError::Format(err.to_string()))?;
        prefs.validate()?;
        Ok(prefs)
    }

    /// Loads and validates `prefs.ron` strictly, returning `Err` if missing, unreadable,
    /// corrupt or invalid.
    pub fn load(path: &Path) -> Result<Self, PersistError> {
        let text = read_utf8(path)?;
        Self::from_ron_str(&text)
    }

    /// Loads `prefs.ron` for app startup (`UD10`, `UD14`):
    /// - Missing -> [`LoadOutcome::Missing`] with defaults (first run).
    /// - Unreadable, corrupt, or invalid -> [`LoadOutcome::Unreadable`] with defaults and the
    ///   error to report, leaving the file untouched.
    pub fn load_or_default(path: &Path) -> LoadOutcome<Self> {
        match Self::load(path) {
            Ok(prefs) => LoadOutcome::Loaded(prefs),
            Err(PersistError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
                LoadOutcome::Missing(Self::default())
            }
            Err(error) => LoadOutcome::Unreadable {
                fallback: Self::default(),
                error,
            },
        }
    }

    /// Validates and atomically writes preferences to `path` (`UD10`, `UINV10`).
    pub fn save(&self, path: &Path) -> Result<(), PersistError> {
        let text = self.to_ron_string()?;
        write_atomic(path, text.as_bytes())?;
        Ok(())
    }
}

/// One entry in `recent.ron`, keeping camera, part count and capped preview summary per path
/// (`UD7`, `UD8`, `UD15`, `UK13`, `U4.6`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecentEntry {
    pub path: PathBuf,
    pub opened: SystemTime,
    pub center: (i32, i32),
    pub zoom: f64,
    pub parts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<PreviewSummary>,
}

impl RecentEntry {
    /// Validates and returns the stored camera centre as a document [`Pt`].
    pub fn center_pt(&self) -> Result<Pt, PersistError> {
        Pt::new(self.center.0, self.center.1).map_err(|_| {
            PersistError::InvalidRecent(format!(
                "camera center ({}, {}) is outside sheet bounds",
                self.center.0, self.center.1
            ))
        })
    }

    /// Validates and builds a [`Camera`] for `viewport` from this entry's stored camera (`UD7`,
    /// `UD8`).
    pub fn camera(&self, viewport: Bounds<Pixels>) -> Result<Camera, PersistError> {
        self.validate()?;
        Ok(Camera::new(self.center_pt()?, self.zoom, viewport))
    }

    fn validate(&self) -> Result<(), PersistError> {
        if self.path.as_os_str().is_empty() {
            return Err(PersistError::InvalidRecent(
                "recent file path must not be empty".to_owned(),
            ));
        }
        self.center_pt()?;
        if !self.zoom.is_finite() || self.zoom <= 0.0 {
            return Err(PersistError::InvalidRecent(format!(
                "camera zoom {} must be finite and positive",
                self.zoom
            )));
        }
        if self.opened.duration_since(UNIX_EPOCH).is_err() {
            return Err(PersistError::InvalidRecent(
                "opened timestamp must not precede the Unix epoch".to_owned(),
            ));
        }
        if let Some(preview) = &self.preview {
            preview.validate()?;
        }
        Ok(())
    }
}

/// Recently opened or saved documents, newest first, capped at [`RECENT_FILES_MAX`] (`UK13`,
/// `UD7`, `UD10`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RecentFiles {
    entries: Vec<RecentEntry>,
}

impl Global for RecentFiles {}

impl RecentFiles {
    /// Creates an empty recent-files list.
    pub fn new() -> Self {
        Self::default()
    }

    /// Entries ordered newest first, at most [`RECENT_FILES_MAX`].
    pub fn entries(&self) -> &[RecentEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Finds the recent entry for `path`, if present.
    pub fn get(&self, path: &Path) -> Option<&RecentEntry> {
        self.entries.iter().find(|entry| entry.path == path)
    }

    /// Moves `entry` to the front of the list (deduplicating by path) and caps at
    /// [`RECENT_FILES_MAX`] (`UD7`, `UK13`).
    pub fn record(&mut self, entry: RecentEntry) {
        self.entries.retain(|existing| existing.path != entry.path);
        self.entries.insert(0, entry);
        self.entries.truncate(RECENT_FILES_MAX);
    }

    /// Removes `path` from the list (`UD7`), returning `true` if it was present.
    pub fn remove(&mut self, path: &Path) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.path != path);
        self.entries.len() != before
    }

    fn normalize_and_validate(&mut self) -> Result<(), PersistError> {
        let mut deduped: Vec<RecentEntry> =
            Vec::with_capacity(self.entries.len().min(RECENT_FILES_MAX));
        for entry in self.entries.drain(..) {
            entry.validate()?;
            if !deduped.iter().any(|kept| kept.path == entry.path) {
                deduped.push(entry);
                if deduped.len() == RECENT_FILES_MAX {
                    break;
                }
            }
        }
        self.entries = deduped;
        Ok(())
    }

    fn validate_for_save(&self) -> Result<(), PersistError> {
        if self.entries.len() > RECENT_FILES_MAX {
            return Err(PersistError::InvalidRecent(format!(
                "recent files list exceeds maximum of {RECENT_FILES_MAX}"
            )));
        }
        let mut seen = HashSet::with_capacity(self.entries.len());
        for entry in &self.entries {
            entry.validate()?;
            if !seen.insert(&entry.path) {
                return Err(PersistError::InvalidRecent(format!(
                    "duplicate recent file path {}",
                    entry.path.display()
                )));
            }
        }
        Ok(())
    }

    /// Serializes recent files to deterministic RON (`UINV10`).
    pub fn to_ron_string(&self) -> Result<String, PersistError> {
        self.validate_for_save()?;
        to_ron_bytes(self)
    }

    /// Parses and validates recent files from RON text.
    pub fn from_ron_str(text: &str) -> Result<Self, PersistError> {
        let mut recent: Self =
            ron::from_str(text).map_err(|err| PersistError::Format(err.to_string()))?;
        recent.normalize_and_validate()?;
        Ok(recent)
    }

    /// Loads `recent.ron` strictly, returning `Err` if missing, unreadable, corrupt or invalid.
    pub fn load(path: &Path) -> Result<Self, PersistError> {
        let text = read_utf8(path)?;
        Self::from_ron_str(&text)
    }

    /// Loads `recent.ron` for startup (`UD10`), returning empty defaults when missing or
    /// unreadable.
    pub fn load_or_default(path: &Path) -> LoadOutcome<Self> {
        match Self::load(path) {
            Ok(recent) => LoadOutcome::Loaded(recent),
            Err(PersistError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
                LoadOutcome::Missing(Self::default())
            }
            Err(error) => LoadOutcome::Unreadable {
                fallback: Self::default(),
                error,
            },
        }
    }

    /// Atomically writes `recent.ron` to `path` (`UD10`, `UINV10`).
    pub fn save(&self, path: &Path) -> Result<(), PersistError> {
        let text = self.to_ron_string()?;
        write_atomic(path, text.as_bytes())?;
        Ok(())
    }
}

/// One saved project folder in `projects.ron` (`UD26`). A struct so later fields can default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectEntry {
    pub path: PathBuf,
}

impl ProjectEntry {
    fn validate(&self) -> Result<(), PersistError> {
        if !self.path.is_absolute() {
            return Err(PersistError::InvalidProject(format!(
                "{:?} is not an absolute path",
                self.path
            )));
        }
        // RON text cannot hold such a path, and one would make every later save fail.
        if self.path.to_str().is_none() {
            return Err(PersistError::InvalidProject(format!(
                "{:?} is not valid Unicode",
                self.path
            )));
        }
        Ok(())
    }
}

/// Folders the user saved as projects, in the order they were added (`UD26`, `UQ3`).
///
/// Only paths are kept: names, counts and whether a folder exists come from a scan. Paths are
/// compared lexically here so that loading at startup never touches the listed folders, which may
/// be on a slow or absent drive (`UB1`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectList {
    entries: Vec<ProjectEntry>,
}

impl Global for ProjectList {}

/// Keeps a `projects.ron` that could not be read as `projects.ron.bad`, replacing an earlier one,
/// so that saving over it loses nothing (`UD26`). It is copied, so that a save that then fails
/// leaves it in place too; one that cannot be copied is moved.
pub fn set_aside_projects(path: &Path) -> io::Result<()> {
    let bad = path.with_extension("ron.bad");
    match fs::copy(path, &bad) {
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => fs::rename(path, bad),
    }
}

/// Optional disk path for persisting [`ProjectList`] outside isolated tests (`UD10`, `UD26`).
#[derive(Clone, Debug)]
pub struct ProjectsPath(pub PathBuf);

impl Global for ProjectsPath {}

impl ProjectList {
    /// Creates an empty project list.
    pub fn new() -> Self {
        Self::default()
    }

    /// Saved projects in the order they were added.
    pub fn entries(&self) -> &[ProjectEntry] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether `path` is saved.
    pub fn contains(&self, path: &Path) -> bool {
        self.entries.iter().any(|entry| entry.path == path)
    }

    /// Appends `path`, returning `false` if it is already saved. A path that could not be stored
    /// is refused and the list is unchanged.
    pub fn add(&mut self, path: PathBuf) -> Result<bool, PersistError> {
        let entry = ProjectEntry { path };
        entry.validate()?;
        if self.contains(&entry.path) {
            return Ok(false);
        }
        self.entries.push(entry);
        Ok(true)
    }

    /// Forgets `path`, returning `true` if it was saved. Nothing on disk is touched.
    pub fn remove(&mut self, path: &Path) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.path != path);
        self.entries.len() != before
    }

    /// Serializes the list to deterministic RON (`UINV10`).
    pub fn to_ron_string(&self) -> Result<String, PersistError> {
        to_ron_bytes(self)
    }

    /// Parses and validates `projects.ron` text, keeping the first of any repeated path.
    pub fn from_ron_str(text: &str) -> Result<Self, PersistError> {
        let parsed: Self =
            ron::from_str(text).map_err(|err| PersistError::Format(err.to_string()))?;
        let mut list = Self::new();
        for entry in parsed.entries {
            list.add(entry.path)?;
        }
        Ok(list)
    }

    /// Loads `projects.ron` strictly, returning `Err` if missing, unreadable, corrupt or invalid.
    pub fn load(path: &Path) -> Result<Self, PersistError> {
        let text = read_utf8(path)?;
        Self::from_ron_str(&text)
    }

    /// Loads `projects.ron` for startup (`UD10`), returning an empty list when missing or
    /// unreadable and leaving an unreadable file untouched.
    pub fn load_or_default(path: &Path) -> LoadOutcome<Self> {
        match Self::load(path) {
            Ok(list) => LoadOutcome::Loaded(list),
            Err(PersistError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
                LoadOutcome::Missing(Self::default())
            }
            Err(error) => LoadOutcome::Unreadable {
                fallback: Self::default(),
                error,
            },
        }
    }

    /// Atomically writes `projects.ron` to `path` (`UD10`, `UINV10`).
    pub fn save(&self, path: &Path) -> Result<(), PersistError> {
        let text = self.to_ron_string()?;
        write_atomic(path, text.as_bytes())?;
        Ok(())
    }
}

/// Persisted main-window size, position, maximised flag and last display (`UD10`, `UK1`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    pub width: f32,
    pub height: f32,
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub maximized: bool,
    pub display: Option<String>,
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            width: f32::from(DEFAULT_WINDOW_SIZE.width),
            height: f32::from(DEFAULT_WINDOW_SIZE.height),
            x: None,
            y: None,
            maximized: false,
            display: None,
        }
    }
}

impl WindowState {
    /// Captures the current window's restore bounds, maximised state and display UUID (`UD10`,
    /// `UG12`).
    pub fn capture(window: &Window, cx: &App) -> Self {
        let window_bounds = window.window_bounds();
        let bounds = window_bounds.get_bounds();
        let maximized =
            matches!(window_bounds, WindowBounds::Maximized(_)) || window.is_maximized();
        let display = window
            .display(cx)
            .and_then(|display| display.uuid().ok())
            .map(|uuid| uuid.to_string());

        let width = f32::from(bounds.size.width);
        let height = f32::from(bounds.size.height);
        let (width, height) =
            if width.is_finite() && width > 0.0 && height.is_finite() && height > 0.0 {
                (width, height)
            } else {
                (
                    f32::from(DEFAULT_WINDOW_SIZE.width),
                    f32::from(DEFAULT_WINDOW_SIZE.height),
                )
            };

        let ox = f32::from(bounds.origin.x);
        let oy = f32::from(bounds.origin.y);
        let (x, y) = if ox.is_finite() && oy.is_finite() {
            (Some(normalize_zero(ox)), Some(normalize_zero(oy)))
        } else {
            (None, None)
        };

        Self {
            width,
            height,
            x,
            y,
            maximized,
            display,
        }
    }

    /// Resolves restored [`WindowBounds`] and target [`DisplayId`] against the current displays
    /// (`UD10`, `UK1`).
    ///
    /// When `window.ron` is [`LoadOutcome::Missing`], callers should use
    /// [`crate::chrome::title_bar::default_window_bounds`] (`UK1` 90% display-clamped rule)
    /// instead of resolving [`WindowState::default()`]. This method clamps a saved state against
    /// the target display bounds and [`MIN_WINDOW_SIZE`], and ignores restored position on Wayland
    /// (`UD10`).
    pub fn resolve(&self, cx: &App) -> (WindowBounds, Option<DisplayId>) {
        let displays = cx.displays();
        let matched = self.display.as_ref().and_then(|saved_uuid| {
            displays
                .iter()
                .find(|d| d.uuid().ok().is_some_and(|u| u.to_string() == *saved_uuid))
        });
        let target = matched.cloned().or_else(|| cx.primary_display());
        let display_id = target.as_ref().map(|d| d.id());
        let display_bounds = target.as_ref().map(|d| d.bounds());

        let ignore_position = is_wayland_session();
        let bounds = resolve_bounds(self, display_bounds, ignore_position, |size| {
            Bounds::centered(display_id, size, cx)
        });
        (bounds, display_id)
    }

    fn validate(&self) -> Result<(), PersistError> {
        if !self.width.is_finite() || self.width <= 0.0 {
            return Err(PersistError::InvalidWindow(format!(
                "window width {} must be finite and positive",
                self.width
            )));
        }
        if !self.height.is_finite() || self.height <= 0.0 {
            return Err(PersistError::InvalidWindow(format!(
                "window height {} must be finite and positive",
                self.height
            )));
        }
        if let Some(x) = self.x
            && !x.is_finite()
        {
            return Err(PersistError::InvalidWindow(format!(
                "window x position {x} must be finite"
            )));
        }
        if let Some(y) = self.y
            && !y.is_finite()
        {
            return Err(PersistError::InvalidWindow(format!(
                "window y position {y} must be finite"
            )));
        }
        Ok(())
    }

    /// Serializes window state to deterministic RON (`UINV10`).
    pub fn to_ron_string(&self) -> Result<String, PersistError> {
        self.validate()?;
        to_ron_bytes(self)
    }

    /// Parses and validates window state from RON text.
    pub fn from_ron_str(text: &str) -> Result<Self, PersistError> {
        let mut state: Self =
            ron::from_str(text).map_err(|err| PersistError::Format(err.to_string()))?;
        state.validate()?;
        state.x = state.x.map(normalize_zero);
        state.y = state.y.map(normalize_zero);
        Ok(state)
    }

    /// Loads `window.ron` strictly, returning `Err` if missing, unreadable, corrupt or invalid.
    pub fn load(path: &Path) -> Result<Self, PersistError> {
        let text = read_utf8(path)?;
        Self::from_ron_str(&text)
    }

    /// Loads `window.ron` for startup (`UD10`), returning defaults when missing or unreadable.
    pub fn load_or_default(path: &Path) -> LoadOutcome<Self> {
        match Self::load(path) {
            Ok(state) => LoadOutcome::Loaded(state),
            Err(PersistError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
                LoadOutcome::Missing(Self::default())
            }
            Err(error) => LoadOutcome::Unreadable {
                fallback: Self::default(),
                error,
            },
        }
    }

    /// Atomically writes `window.ron` to `path` (`UD10`, `UINV10`).
    pub fn save(&self, path: &Path) -> Result<(), PersistError> {
        let text = self.to_ron_string()?;
        write_atomic(path, text.as_bytes())?;
        Ok(())
    }
}

fn normalize_zero(value: f32) -> f32 {
    if value == 0.0 { 0.0 } else { value }
}

fn is_wayland_session() -> bool {
    cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

fn resolve_bounds(
    state: &WindowState,
    display_bounds: Option<Bounds<Pixels>>,
    ignore_position: bool,
    centered: impl FnOnce(Size<Pixels>) -> Bounds<Pixels>,
) -> WindowBounds {
    let raw_w = if state.width.is_finite() && state.width > 0.0 {
        px(state.width)
    } else {
        DEFAULT_WINDOW_SIZE.width
    };
    let raw_h = if state.height.is_finite() && state.height > 0.0 {
        px(state.height)
    } else {
        DEFAULT_WINDOW_SIZE.height
    };

    let size = match display_bounds {
        Some(disp) => {
            let min_w = MIN_WINDOW_SIZE.width.min(disp.size.width);
            let min_h = MIN_WINDOW_SIZE.height.min(disp.size.height);
            size(
                raw_w.clamp(min_w, disp.size.width),
                raw_h.clamp(min_h, disp.size.height),
            )
        }
        None => size(
            raw_w.max(MIN_WINDOW_SIZE.width),
            raw_h.max(MIN_WINDOW_SIZE.height),
        ),
    };

    let bounds = match (ignore_position, state.x, state.y) {
        (false, Some(x), Some(y)) if x.is_finite() && y.is_finite() => match display_bounds {
            Some(disp) => {
                let max_x = disp.origin.x + disp.size.width - size.width;
                let max_y = disp.origin.y + disp.size.height - size.height;
                let clamped_x = px(x).clamp(disp.origin.x, max_x.max(disp.origin.x));
                let clamped_y = px(y).clamp(disp.origin.y, max_y.max(disp.origin.y));
                Bounds::new(point(clamped_x, clamped_y), size)
            }
            None => Bounds::new(point(px(x), px(y)), size),
        },
        _ => centered(size),
    };

    if state.maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::time::Duration;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let path = std::env::temp_dir().join(format!("omnia-u2-6-{label}-{pid}-{stamp}-{seq}"));
            fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn temp_files_in(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .expect("read temp dir")
            .filter_map(|entry| {
                let name = entry.ok()?.file_name().to_string_lossy().into_owned();
                name.ends_with(".tmp").then_some(name)
            })
            .collect()
    }

    fn lookup_from<'a>(
        vars: &'a BTreeMap<&'a str, &'a str>,
    ) -> impl FnMut(&str) -> Option<OsString> + 'a {
        move |key| vars.get(key).map(OsString::from)
    }

    #[test]
    fn dirs_windows_env_uses_appdata_and_localappdata() {
        let mut vars = BTreeMap::new();
        vars.insert("APPDATA", r"C:\Users\alice\AppData\Roaming");
        vars.insert("LOCALAPPDATA", r"C:\Users\alice\AppData\Local");
        let dirs = Dirs::from_env_for_platform(true, &mut lookup_from(&vars)).unwrap();
        assert_eq!(
            dirs.config,
            PathBuf::from(r"C:\Users\alice\AppData\Roaming").join("Omnia")
        );
        assert_eq!(
            dirs.state,
            PathBuf::from(r"C:\Users\alice\AppData\Local").join("Omnia")
        );
        assert_eq!(dirs.prefs_path(), dirs.config.join("prefs.ron"));
        assert_eq!(dirs.recent_path(), dirs.state.join("recent.ron"));
        assert_eq!(dirs.window_path(), dirs.state.join("window.ron"));
        assert_eq!(dirs.recovery_dir(), dirs.state.join("recovery"));
    }

    #[test]
    fn dirs_windows_missing_empty_or_relative_returns_none() {
        let mut vars = BTreeMap::new();
        vars.insert("APPDATA", r"C:\Users\alice\AppData\Roaming");
        assert!(Dirs::from_env_for_platform(true, &mut lookup_from(&vars)).is_none());
        vars.insert("LOCALAPPDATA", "");
        assert!(Dirs::from_env_for_platform(true, &mut lookup_from(&vars)).is_none());

        for relative in ["relative\\dir", ".\\appdata", r"\no_drive", "C:no_slash"] {
            vars.insert("LOCALAPPDATA", relative);
            assert!(
                Dirs::from_env_for_platform(true, &mut lookup_from(&vars)).is_none(),
                "relative LOCALAPPDATA must be rejected: {relative}"
            );
        }

        vars.insert("LOCALAPPDATA", r"C:\Users\alice\AppData\Local");
        vars.insert("APPDATA", r"relative\roaming");
        assert!(Dirs::from_env_for_platform(true, &mut lookup_from(&vars)).is_none());

        vars.insert("APPDATA", r"\\server\share\roaming");
        let unc = Dirs::from_env_for_platform(true, &mut lookup_from(&vars)).unwrap();
        assert_eq!(
            unc.config,
            PathBuf::from(r"\\server\share\roaming").join("Omnia")
        );
    }

    #[test]
    fn dirs_unix_xdg_and_home_fallbacks() {
        let mut vars = BTreeMap::new();
        vars.insert("HOME", "/home/alice");
        let fallback = Dirs::from_env_for_platform(false, &mut lookup_from(&vars)).unwrap();
        assert_eq!(fallback.config, PathBuf::from("/home/alice/.config/omnia"));
        assert_eq!(
            fallback.state,
            PathBuf::from("/home/alice/.local/state/omnia")
        );

        // Relative XDG_*_HOME values are ignored per the XDG Base Directory spec, falling back to HOME.
        vars.insert("XDG_CONFIG_HOME", "relative/cfg");
        vars.insert("XDG_STATE_HOME", "./relative/st");
        let ignored_rel = Dirs::from_env_for_platform(false, &mut lookup_from(&vars)).unwrap();
        assert_eq!(ignored_rel, fallback);

        vars.insert("XDG_CONFIG_HOME", "/tmp/cfg");
        vars.insert("XDG_STATE_HOME", "/tmp/st");
        let custom = Dirs::from_env_for_platform(false, &mut lookup_from(&vars)).unwrap();
        assert_eq!(custom.config, PathBuf::from("/tmp/cfg/omnia"));
        assert_eq!(custom.state, PathBuf::from("/tmp/st/omnia"));

        // Relative HOME cannot serve as fallback.
        vars.clear();
        vars.insert("HOME", "home/alice");
        assert!(Dirs::from_env_for_platform(false, &mut lookup_from(&vars)).is_none());

        vars.clear();
        assert!(Dirs::from_env_for_platform(false, &mut lookup_from(&vars)).is_none());
    }

    #[test]
    fn uinv10_prefs_round_trip_byte_for_byte() {
        let dir = TempDir::new("prefs-rt");
        let path = dir.path().join("nested").join("prefs.ron");

        let cases = [
            Prefs::default(),
            Prefs {
                theme: ThemeChoice::Gray,
                symbols: SymbolStyle::Iec,
                autosave: false,
                wiring: WiringPrefsFile {
                    follow_on_move: false,
                    follow_pin_threshold: 3,
                    select_mode: SelectModeFile::Enclosed,
                    delete_wires_with_part: true,
                    part_descriptions: false,
                },
                simulator: SimulatorPrefsFile {
                    engine: SimEngineFile::RiscPreview,
                    reltol: 1e-4,
                    abstol: 1e-13,
                    vntol: 1e-7,
                    itl1: 200,
                },
                always_draw_sprites: true,
                wire_hops: true,
                visibility: VisibilityPrefsFile {
                    designators: false,
                    values: true,
                    net_names: false,
                    pin_numbers: true,
                    grid: false,
                },
            },
            Prefs {
                theme: ThemeChoice::System,
                symbols: SymbolStyle::Ieee,
                autosave: true,
                wiring: WiringPrefsFile {
                    follow_on_move: true,
                    follow_pin_threshold: 1,
                    select_mode: SelectModeFile::Intersecting,
                    delete_wires_with_part: false,
                    part_descriptions: true,
                },
                simulator: SimulatorPrefsFile::default(),
                always_draw_sprites: false,
                wire_hops: false,
                visibility: VisibilityPrefsFile::default(),
            },
        ];

        for prefs in cases {
            prefs.save(&path).expect("save prefs");
            let bytes1 = fs::read(&path).expect("read saved prefs");
            let loaded = Prefs::load(&path).expect("load prefs");
            assert_eq!(loaded, prefs);
            loaded.save(&path).expect("re-save prefs");
            let bytes2 = fs::read(&path).expect("re-read prefs");
            assert_eq!(
                bytes1, bytes2,
                "UINV10: prefs.ron must round-trip byte for byte"
            );
            assert!(temp_files_in(path.parent().unwrap()).is_empty());
        }
    }

    #[test]
    fn uinv10_recent_files_round_trip_byte_for_byte() {
        let dir = TempDir::new("recent-rt");
        let path = dir.path().join(RECENT_FILE_NAME);

        let mut recent = RecentFiles::new();
        recent.record(RecentEntry {
            path: dir.path().join("alpha.omnia"),
            opened: UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_700),
            center: (-12_500_000, 7_500_000),
            zoom: 1.375,
            parts: 42,
            preview: None,
        });
        recent.record(RecentEntry {
            path: dir.path().join("beta.omnia"),
            opened: UNIX_EPOCH + Duration::new(1_700_000_120, 0),
            center: (0, 0),
            zoom: 0.5,
            parts: 0,
            preview: None,
        });

        recent.save(&path).expect("save recent");
        let bytes1 = fs::read(&path).expect("read recent");
        let loaded = RecentFiles::load(&path).expect("load recent");
        assert_eq!(loaded, recent);
        loaded.save(&path).expect("re-save recent");
        let bytes2 = fs::read(&path).expect("re-read recent");
        assert_eq!(
            bytes1, bytes2,
            "UINV10: recent.ron must round-trip byte for byte"
        );
    }

    #[test]
    fn uinv10_projects_round_trip_byte_for_byte() {
        let dir = TempDir::new("projects-rt");
        let path = dir.path().join("nested").join(PROJECTS_FILE_NAME);

        let mut two = ProjectList::new();
        assert!(two.add(dir.path().join("zeta")).expect("add zeta"));
        assert!(two.add(dir.path().join("Ampli \u{3a9}")).expect("add"));
        for list in [ProjectList::new(), two] {
            list.save(&path).expect("save projects");
            let bytes1 = fs::read(&path).expect("read projects");
            let loaded = ProjectList::load(&path).expect("load projects");
            assert_eq!(loaded, list, "UD26: order added is kept");
            loaded.save(&path).expect("re-save projects");
            assert_eq!(bytes1, fs::read(&path).expect("re-read projects"));
        }
        assert!(temp_files_in(path.parent().expect("parent")).is_empty());
    }

    #[test]
    fn ud26_project_list_adds_once_and_remove_leaves_files_alone() {
        let dir = TempDir::new("projects-edit");
        let folder = dir.path().join("amp");
        fs::create_dir_all(&folder).expect("create project folder");
        let sheet = folder.join("a.omnia");
        fs::write(&sheet, b"sheet").expect("write sheet");

        let mut list = ProjectList::new();
        assert!(list.add(folder.clone()).expect("first add"));
        assert!(!list.add(folder.clone()).expect("second add"));
        assert_eq!(list.entries().len(), 1);
        // A folder that does not exist is still a valid entry (UQ34: a missing drive).
        assert!(list.add(dir.path().join("gone")).expect("missing folder"));

        for bad in ["", "relative/amp"] {
            let before = list.clone();
            assert!(matches!(
                list.add(PathBuf::from(bad)),
                Err(PersistError::InvalidProject(_))
            ));
            assert_eq!(list, before, "a refused path changes nothing");
        }

        assert!(list.remove(&folder));
        assert!(!list.remove(&folder));
        assert_eq!(fs::read(&sheet).expect("sheet kept"), b"sheet");
    }

    #[test]
    fn ud26_project_list_refuses_a_path_ron_cannot_store() {
        #[cfg(unix)]
        let path = {
            use std::os::unix::ffi::OsStrExt as _;
            PathBuf::from(OsStr::from_bytes(b"/tmp/\xff"))
        };
        #[cfg(windows)]
        let path = {
            use std::os::windows::ffi::OsStringExt as _;
            // `C:\` followed by an unpaired surrogate.
            PathBuf::from(OsString::from_wide(&[0x43, 0x3a, 0x5c, 0xd800]))
        };
        assert!(path.is_absolute());
        let mut list = ProjectList::new();
        assert!(matches!(
            list.add(path),
            Err(PersistError::InvalidProject(_))
        ));
        assert!(list.is_empty());
    }

    #[test]
    fn ud10_projects_missing_corrupt_and_repeated_entries() {
        let dir = TempDir::new("projects-bad");
        let path = dir.path().join(PROJECTS_FILE_NAME);
        assert!(ProjectList::load_or_default(&path).is_missing());
        assert!(!path.exists(), "a missing file is not created");

        for corrupt in [
            "not ron",
            r#"(entries: [(path: "")])"#,
            r#"(entries: [(path: "relative")])"#,
        ] {
            fs::write(&path, corrupt).expect("write corrupt projects");
            let outcome = ProjectList::load_or_default(&path);
            assert!(outcome.error().is_some(), "{corrupt}");
            assert!(outcome.value().is_empty());
            assert_eq!(fs::read_to_string(&path).expect("untouched"), corrupt);
        }

        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        let entry = |path: &PathBuf| ProjectEntry { path: path.clone() };
        let repeated = to_ron_bytes(&ProjectList {
            entries: vec![entry(&b), entry(&a), entry(&b)],
        })
        .expect("serialize repeated entries");
        let list = ProjectList::from_ron_str(&repeated).expect("load repeated entries");
        assert_eq!(list.entries(), [entry(&b), entry(&a)]);
    }

    #[test]
    fn uinv10_window_state_round_trip_byte_for_byte() {
        let dir = TempDir::new("window-rt");
        let path = dir.path().join(WINDOW_FILE_NAME);

        let cases = [
            WindowState::default(),
            WindowState {
                width: 1280.0,
                height: 720.0,
                x: Some(120.5),
                y: Some(64.0),
                maximized: true,
                display: Some("01234567-89ab-cdef-0123-456789abcdef".to_owned()),
            },
        ];

        for state in cases {
            state.save(&path).expect("save window state");
            let bytes1 = fs::read(&path).expect("read window state");
            let loaded = WindowState::load(&path).expect("load window state");
            assert_eq!(loaded, state);
            loaded.save(&path).expect("re-save window state");
            let bytes2 = fs::read(&path).expect("re-read window state");
            assert_eq!(
                bytes1, bytes2,
                "UINV10: window.ron must round-trip byte for byte"
            );
        }
    }

    #[test]
    fn invalid_wiring_threshold_in_file_is_rejected_and_reported() {
        let dir = TempDir::new("invalid-threshold");
        let path = dir.path().join(PREFS_FILE_NAME);

        let bad_prefs = Prefs {
            wiring: WiringPrefsFile {
                follow_pin_threshold: 0,
                ..WiringPrefsFile::default()
            },
            ..Prefs::default()
        };
        assert!(matches!(
            bad_prefs.save(&path),
            Err(PersistError::InvalidWiring(InvalidFollowThreshold))
        ));
        assert!(!path.exists(), "invalid prefs must not be written");

        let raw = to_ron_bytes(&bad_prefs).expect("serialize mirror for test");
        fs::write(&path, &raw).expect("plant invalid prefs.ron");

        let err = Prefs::load(&path).expect_err("threshold 0 must be rejected");
        assert!(matches!(
            err,
            PersistError::InvalidWiring(InvalidFollowThreshold)
        ));
        assert!(
            err.to_string().contains("at least 1"),
            "error must report threshold constraint: {err}"
        );

        let outcome = Prefs::load_or_default(&path);
        assert_eq!(outcome.value(), &Prefs::default());
        let reported = outcome.error().expect("error must be reported");
        assert!(matches!(
            reported,
            PersistError::InvalidWiring(InvalidFollowThreshold)
        ));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            raw,
            "UD10: unreadable/invalid prefs.ron is not overwritten on load"
        );
    }

    #[test]
    fn ud10_missing_and_corrupt_files_behave_correctly() {
        let dir = TempDir::new("missing-corrupt");
        let prefs_path = dir.path().join(PREFS_FILE_NAME);
        let recent_path = dir.path().join(RECENT_FILE_NAME);
        let window_path = dir.path().join(WINDOW_FILE_NAME);

        let prefs_missing = Prefs::load_or_default(&prefs_path);
        assert!(
            prefs_missing.is_missing(),
            "missing prefs.ron signals first run"
        );
        assert!(prefs_missing.error().is_none());
        assert_eq!(prefs_missing.value(), &Prefs::default());
        assert!(!prefs_path.exists());

        assert!(RecentFiles::load_or_default(&recent_path).is_missing());
        assert!(WindowState::load_or_default(&window_path).is_missing());

        let corrupt = "Prefs(theme: NotAValidRon";
        fs::write(&prefs_path, corrupt).expect("write corrupt prefs");
        let outcome = Prefs::load_or_default(&prefs_path);
        assert!(!outcome.is_missing());
        assert!(outcome.error().is_some());
        assert_eq!(outcome.value(), &Prefs::default());
        assert_eq!(fs::read_to_string(&prefs_path).unwrap(), corrupt);

        // Directory instead of file is unreadable.
        let dir_as_file = dir.path().join("as_dir.ron");
        fs::create_dir_all(&dir_as_file).unwrap();
        let dir_outcome = WindowState::load_or_default(&dir_as_file);
        assert!(matches!(dir_outcome.error(), Some(PersistError::Io(_))));

        // Non-UTF-8 bytes in file are rejected and reported.
        let bad_utf8 = dir.path().join("bad_utf8.ron");
        fs::write(&bad_utf8, [0xff, 0xfe, 0xfd]).unwrap();
        let utf8_outcome = RecentFiles::load_or_default(&bad_utf8);
        assert!(matches!(
            utf8_outcome.error(),
            Some(PersistError::Format(_))
        ));
    }

    #[test]
    fn utc_recent_keeps_20_newest_first_and_restores_third_camera() {
        let dir = TempDir::new("utc-recent");
        let path = dir.path().join(RECENT_FILE_NAME);

        let mut recent = RecentFiles::new();
        for i in 1..=25u32 {
            let file_path = dir.path().join(format!("design_{i:02}.omnia"));
            recent.record(RecentEntry {
                path: file_path,
                opened: UNIX_EPOCH + Duration::from_secs(1_700_000_000 + u64::from(i) * 10),
                center: (i as i32 * 100_000, -(i as i32) * 50_000),
                zoom: 0.5 + f64::from(i) * 0.1,
                parts: i * 3,
                preview: None,
            });
        }

        assert_eq!(recent.len(), RECENT_FILES_MAX);
        recent.save(&path).expect("save recent.ron");

        let reloaded = RecentFiles::load(&path).expect("reload recent.ron");
        assert_eq!(reloaded.len(), 20);
        // Newest first: 25 down to 6.
        for (idx, entry) in reloaded.entries().iter().enumerate() {
            let expected_num = 25 - idx as u32;
            assert_eq!(
                entry.path,
                dir.path().join(format!("design_{expected_num:02}.omnia"))
            );
        }
        // Oldest 5 (01..=05) were evicted.
        for evicted in 1..=5u32 {
            assert!(
                reloaded
                    .get(&dir.path().join(format!("design_{evicted:02}.omnia")))
                    .is_none()
            );
        }

        // Reopening the 3rd-most-recent file (design_23.omnia) restores its exact camera.
        let third_path = dir.path().join("design_23.omnia");
        let third = reloaded.get(&third_path).expect("third entry present");
        assert_eq!(third.center, (2_300_000, -1_150_000));
        assert_eq!(third.zoom, 0.5 + 23.0 * 0.1);

        let viewport = Bounds::new(point(px(0.0), px(0.0)), size(px(1000.0), px(700.0)));
        let camera = third.camera(viewport).expect("valid saved camera");
        assert_eq!(camera.zoom(), third.zoom);
        assert_eq!(
            camera.screen_to_world(point(500.0, 350.0)),
            Pt::new(2_300_000, -1_150_000).unwrap()
        );
    }

    #[test]
    fn recent_files_deduplicates_on_reopen_and_removes_missing() {
        let dir = TempDir::new("recent-dedup");
        let p1 = dir.path().join("a.omnia");
        let p2 = dir.path().join("b.omnia");

        let mut recent = RecentFiles::new();
        recent.record(RecentEntry {
            path: p1.clone(),
            opened: UNIX_EPOCH + Duration::from_secs(10),
            center: (100, 200),
            zoom: 1.0,
            parts: 1,
            preview: None,
        });
        recent.record(RecentEntry {
            path: p2.clone(),
            opened: UNIX_EPOCH + Duration::from_secs(20),
            center: (300, 400),
            zoom: 2.0,
            parts: 2,
            preview: None,
        });
        recent.record(RecentEntry {
            path: p1.clone(),
            opened: UNIX_EPOCH + Duration::from_secs(30),
            center: (500, 600),
            zoom: 1.5,
            parts: 5,
            preview: None,
        });

        assert_eq!(recent.len(), 2);
        assert_eq!(recent.entries()[0].path, p1);
        assert_eq!(recent.entries()[0].center, (500, 600));
        assert_eq!(recent.entries()[1].path, p2);

        assert!(recent.remove(&p2));
        assert!(!recent.remove(&p2));
        assert_eq!(recent.len(), 1);
    }

    #[test]
    fn write_atomic_leaves_no_temp_file_on_failure_and_preserves_existing() {
        let dir = TempDir::new("atomic-fail");
        let target = dir.path().join("prefs.ron");
        write_atomic(&target, b"original bytes").expect("initial write");
        assert!(temp_files_in(dir.path()).is_empty());

        let err = write_atomic_with(&target, |file| {
            file.write_all(b"partial")?;
            Err(io::Error::other("simulated disk failure"))
        })
        .expect_err("failing writer must error");
        assert_eq!(err.kind(), io::ErrorKind::Other);
        assert_eq!(fs::read(&target).unwrap(), b"original bytes");
        assert!(
            temp_files_in(dir.path()).is_empty(),
            "no temp file may remain after write failure"
        );

        // Overwrite succeeds cleanly and leaves no temp file.
        write_atomic(&target, b"updated bytes").expect("overwrite");
        assert_eq!(fs::read(&target).unwrap(), b"updated bytes");
        assert!(temp_files_in(dir.path()).is_empty());
    }

    #[test]
    fn window_state_restore_clamps_and_respects_wayland_position_rule() {
        let display = Bounds::new(point(px(0.0), px(0.0)), size(px(1920.0), px(1080.0)));
        let state = WindowState {
            width: 500.0,
            height: 2000.0,
            x: Some(1800.0),
            y: Some(-50.0),
            maximized: true,
            display: None,
        };

        // Non-Wayland: clamps size to [960x600, 1920x1080] and clamps origin onto display.
        let non_wayland = resolve_bounds(&state, Some(display), false, |_| {
            panic!("should use clamped position, not centered")
        });
        assert_eq!(
            non_wayland,
            WindowBounds::Maximized(Bounds::new(
                point(px(960.0), px(0.0)),
                size(px(960.0), px(1080.0))
            ))
        );

        // Wayland: ignores saved position and centers, keeping size and maximized state (UD10).
        let centered_bounds = Bounds::new(point(px(480.0), px(0.0)), size(px(960.0), px(1080.0)));
        let wayland = resolve_bounds(&state, Some(display), true, |sz| {
            assert_eq!(sz, size(px(960.0), px(1080.0)));
            centered_bounds
        });
        assert_eq!(wayland, WindowBounds::Maximized(centered_bounds));
    }

    #[test]
    fn window_state_rejects_non_finite_or_non_positive_values() {
        assert!(WindowState::from_ron_str("WindowState(width: 0.0, height: 600.0, x: None, y: None, maximized: false, display: None)").is_err());
        assert!(WindowState::from_ron_str("WindowState(width: NaN, height: 600.0, x: None, y: None, maximized: false, display: None)").is_err());
        assert!(WindowState::from_ron_str("WindowState(width: 1000.0, height: 600.0, x: Some(inf), y: None, maximized: false, display: None)").is_err());
    }

    #[test]
    fn write_atomic_rename_failure_leaves_no_temp_file() {
        let dir = TempDir::new("atomic-rename-fail");
        let existing_dir = dir.path().join("target_dir");
        fs::create_dir_all(existing_dir.join("child")).unwrap();

        let err = write_atomic(&existing_dir, b"data").expect_err("cannot rename file over dir");
        assert!(err.kind() != io::ErrorKind::NotFound);
        assert!(
            temp_files_in(dir.path()).is_empty(),
            "no temp file may remain when rename fails"
        );
    }

    #[test]
    fn recent_files_rejects_invalid_entries_and_caps_loaded_list() {
        let bad_zoom = r#"RecentFiles(entries: [(path: "/tmp/a.omnia", opened: (secs_since_epoch: 10, nanos_since_epoch: 0), center: (0, 0), zoom: 0.0, parts: 0)])"#;
        assert!(matches!(
            RecentFiles::from_ron_str(bad_zoom),
            Err(PersistError::InvalidRecent(_))
        ));

        let bad_center = r#"RecentFiles(entries: [(path: "/tmp/a.omnia", opened: (secs_since_epoch: 10, nanos_since_epoch: 0), center: (2000000000, 0), zoom: 1.0, parts: 0)])"#;
        assert!(matches!(
            RecentFiles::from_ron_str(bad_center),
            Err(PersistError::InvalidRecent(_))
        ));

        let empty_path = r#"RecentFiles(entries: [(path: "", opened: (secs_since_epoch: 10, nanos_since_epoch: 0), center: (0, 0), zoom: 1.0, parts: 0)])"#;
        assert!(matches!(
            RecentFiles::from_ron_str(empty_path),
            Err(PersistError::InvalidRecent(_))
        ));

        let dir = TempDir::new("recent-cap-load");
        let mut raw_entries = Vec::new();
        for i in 0..25u32 {
            raw_entries.push(RecentEntry {
                path: dir.path().join(format!("f_{i:02}.omnia")),
                opened: UNIX_EPOCH + Duration::from_secs(100 + u64::from(i)),
                center: (0, 0),
                zoom: 1.0,
                parts: i,
                preview: None,
            });
        }
        // Duplicate the first path near the end to confirm deduplication keeps newest first.
        raw_entries.push(raw_entries[0].clone());
        let raw_ron = to_ron_bytes(&RecentFiles {
            entries: raw_entries,
        })
        .expect("serialize oversized list");
        let loaded = RecentFiles::from_ron_str(&raw_ron).expect("normalize oversized list");
        assert_eq!(loaded.len(), RECENT_FILES_MAX);
        assert_eq!(loaded.entries()[0].path, dir.path().join("f_00.omnia"));
        assert_eq!(loaded.entries()[19].path, dir.path().join("f_19.omnia"));
    }

    #[gpui::test]
    fn window_state_capture_and_resolve_on_test_window(cx: &mut gpui::TestAppContext) {
        use gpui::Empty;

        let dir = TempDir::new("gpui-window-state");
        let path = dir.path().join(WINDOW_FILE_NAME);
        let handle = cx.open_window(size(px(1200.0), px(760.0)), |_, _| Empty);

        let captured = handle
            .update(cx, |_, window, cx| WindowState::capture(window, cx))
            .expect("capture window state");
        assert_eq!(captured.width, 1200.0);
        assert_eq!(captured.height, 760.0);
        assert!(!captured.maximized);

        captured.save(&path).expect("save window.ron");
        let reloaded = WindowState::load(&path).expect("load window.ron");
        assert_eq!(reloaded, captured);

        let (resolved_bounds, _) = cx.update(|cx| reloaded.resolve(cx));
        assert_eq!(
            resolved_bounds.get_bounds().size,
            size(px(1200.0), px(760.0))
        );
        assert!(!matches!(resolved_bounds, WindowBounds::Maximized(_)));
    }

    #[test]
    fn u4_6_recent_files_backward_compat_and_preview_round_trip() {
        use crate::home::preview::{MAX_PREVIEW_PRIMITIVES, PreviewBox, PreviewWire};
        use std::sync::Arc;

        // Legacy recent.ron without `preview` deserializes cleanly with `preview: None`.
        let legacy_ron = r#"RecentFiles(
    entries: [
        RecentEntry(
            path: "/tmp/legacy.omnia",
            opened: SystemTime(
                secs_since_epoch: 1700000000,
                nanos_since_epoch: 0,
            ),
            center: (0, 0),
            zoom: 1.0,
            parts: 7,
        ),
    ],
)
"#;
        let legacy = RecentFiles::from_ron_str(legacy_ron).expect("legacy recent.ron loads");
        assert_eq!(legacy.len(), 1);
        assert_eq!(legacy.entries()[0].parts, 7);
        assert!(legacy.entries()[0].preview.is_none());
        assert_eq!(
            legacy.to_ron_string().expect("re-serialize legacy"),
            legacy_ron,
            "UINV10: legacy recent entry without preview stays identical"
        );

        let dir = TempDir::new("preview-rt");
        let path = dir.path().join(RECENT_FILE_NAME);
        let summary = PreviewSummary {
            symbols: std::sync::Arc::from([]),
            bounds: PreviewBox {
                min_x: -5_080_000,
                min_y: -2_540_000,
                max_x: 10_160_000,
                max_y: 5_080_000,
            },
            boxes: Arc::from([PreviewBox {
                min_x: -2_540_000,
                min_y: -1_270_000,
                max_x: 2_540_000,
                max_y: 1_270_000,
            }]),
            wires: Arc::from([PreviewWire {
                vertical: false,
                line: 0,
                start: 2_540_000,
                end: 10_160_000,
            }]),
        };

        let mut recent = RecentFiles::new();
        recent.record(RecentEntry {
            path: dir.path().join("with_preview.omnia"),
            opened: UNIX_EPOCH + Duration::from_secs(1_700_000_500),
            center: (0, 0),
            zoom: 1.0,
            parts: 1,
            preview: Some(summary.clone()),
        });

        recent.save(&path).expect("save recent with preview");
        let bytes1 = fs::read(&path).expect("read saved recent");
        let reloaded = RecentFiles::load(&path).expect("load recent with preview");
        assert_eq!(reloaded.entries()[0].preview.as_ref(), Some(&summary));
        reloaded.save(&path).expect("re-save recent with preview");
        let bytes2 = fs::read(&path).expect("re-read recent");
        assert_eq!(
            bytes1, bytes2,
            "UINV10: recent.ron with preview must round-trip byte for byte"
        );

        // Oversized preview summary is rejected by validation.
        let mut too_many = Vec::with_capacity(MAX_PREVIEW_PRIMITIVES + 1);
        for i in 0..=MAX_PREVIEW_PRIMITIVES {
            let x = i as i32 * 10;
            too_many.push(PreviewBox {
                min_x: x,
                min_y: 0,
                max_x: x + 5,
                max_y: 5,
            });
        }
        let mut invalid = RecentFiles::new();
        invalid.record(RecentEntry {
            path: dir.path().join("oversized.omnia"),
            opened: UNIX_EPOCH + Duration::from_secs(10),
            center: (0, 0),
            zoom: 1.0,
            parts: 2001,
            preview: Some(PreviewSummary {
                symbols: std::sync::Arc::from([]),
                bounds: PreviewBox {
                    min_x: 0,
                    min_y: 0,
                    max_x: 30_000,
                    max_y: 5,
                },
                boxes: Arc::from(too_many),
                wires: Arc::from([]),
            }),
        });
        assert!(matches!(
            invalid.to_ron_string(),
            Err(PersistError::InvalidRecent(_))
        ));

        // Zero-width and zero-height PreviewBox entries in `boxes` are rejected on RON load.
        for bad_box in [
            PreviewBox {
                min_x: 50,
                min_y: 0,
                max_x: 50,
                max_y: 100,
            },
            PreviewBox {
                min_x: 0,
                min_y: 50,
                max_x: 100,
                max_y: 50,
            },
        ] {
            let mut bad_recent = RecentFiles::new();
            bad_recent.record(RecentEntry {
                path: dir.path().join("collapsed.omnia"),
                opened: UNIX_EPOCH + Duration::from_secs(20),
                center: (0, 0),
                zoom: 1.0,
                parts: 1,
                preview: Some(PreviewSummary {
                    symbols: std::sync::Arc::from([]),
                    bounds: PreviewBox {
                        min_x: 0,
                        min_y: 0,
                        max_x: 100,
                        max_y: 100,
                    },
                    boxes: Arc::from([bad_box]),
                    wires: Arc::from([]),
                }),
            });
            let raw = to_ron_bytes(&bad_recent).expect("serialize test fixture");
            assert!(matches!(
                RecentFiles::from_ron_str(&raw),
                Err(PersistError::InvalidRecent(_))
            ));
        }

        // Single 1D wire (zero-height bounds) round-trips cleanly through RON.
        let mut wire_only = RecentFiles::new();
        wire_only.record(RecentEntry {
            path: dir.path().join("wire_only.omnia"),
            opened: UNIX_EPOCH + Duration::from_secs(30),
            center: (0, 0),
            zoom: 1.0,
            parts: 0,
            preview: Some(PreviewSummary {
                symbols: std::sync::Arc::from([]),
                bounds: PreviewBox {
                    min_x: 0,
                    min_y: 0,
                    max_x: 2_540_000,
                    max_y: 0,
                },
                boxes: Arc::from([]),
                wires: Arc::from([PreviewWire {
                    vertical: false,
                    line: 0,
                    start: 0,
                    end: 2_540_000,
                }]),
            }),
        });
        let wire_ron = wire_only.to_ron_string().expect("serialize 1D wire recent");
        assert_eq!(
            RecentFiles::from_ron_str(&wire_ron).expect("reload 1D wire recent"),
            wire_only
        );
    }

    #[test]
    fn s4_3_prefs_backward_compat_and_simulator_validation() {
        // Legacy prefs.ron without `simulator` loads cleanly with SQ6 / SK2 defaults.
        let legacy_ron = r#"Prefs(
    theme: Gray,
    symbols: Iec,
    autosave: false,
    wiring: WiringPrefsFile(
        follow_on_move: true,
        follow_pin_threshold: 8,
        select_mode: Intersecting,
        delete_wires_with_part: false,
    ),
)
"#;
        let legacy = Prefs::from_ron_str(legacy_ron).expect("legacy prefs.ron loads");
        assert_eq!(legacy.theme, ThemeChoice::Gray);
        // U6.3: descriptions default to on for files written before the field (UINV10).
        assert!(legacy.wiring.part_descriptions);
        let rewritten = legacy.to_ron_string().expect("serialize");
        assert_eq!(
            Prefs::from_ron_str(&rewritten).expect("reload"),
            legacy,
            "round-trips deterministically"
        );
        assert_eq!(
            Prefs::from_ron_str(&rewritten)
                .unwrap()
                .to_ron_string()
                .unwrap(),
            rewritten
        );
        assert_eq!(legacy.symbols, SymbolStyle::Iec);
        assert!(!legacy.autosave);
        assert!(!legacy.always_draw_sprites);
        assert!(!legacy.wire_hops);
        assert_eq!(legacy.simulator, SimulatorPrefsFile::default());
        assert_eq!(legacy.simulator.engine, SimEngineFile::Ngspice);
        assert_eq!(
            legacy.simulator.to_solver_options().unwrap(),
            SolverOptions::INTERACTIVE
        );

        // Partial simulator block fills missing fields from SK2 defaults.
        let partial_ron = r#"Prefs(
    theme: Graphite,
    symbols: Ieee,
    autosave: true,
    wiring: WiringPrefsFile(
        follow_on_move: true,
        follow_pin_threshold: 8,
        select_mode: Intersecting,
        delete_wires_with_part: false,
    ),
    simulator: SimulatorPrefsFile(
        engine: RiscPreview,
    ),
)
"#;
        let partial = Prefs::from_ron_str(partial_ron).expect("partial simulator prefs loads");
        assert_eq!(partial.simulator.engine, SimEngineFile::RiscPreview);
        assert_eq!(
            partial.simulator.to_solver_options().unwrap(),
            SolverOptions::INTERACTIVE
        );

        // Invalid solver options are rejected and never written to disk.
        let dir = TempDir::new("invalid-sim-prefs");
        let path = dir.path().join(PREFS_FILE_NAME);
        for bad_sim in [
            SimulatorPrefsFile {
                reltol: 0.0,
                ..SimulatorPrefsFile::default()
            },
            SimulatorPrefsFile {
                reltol: f64::NAN,
                ..SimulatorPrefsFile::default()
            },
            SimulatorPrefsFile {
                abstol: -1e-12,
                ..SimulatorPrefsFile::default()
            },
            SimulatorPrefsFile {
                vntol: f64::INFINITY,
                ..SimulatorPrefsFile::default()
            },
            SimulatorPrefsFile {
                itl1: 0,
                ..SimulatorPrefsFile::default()
            },
        ] {
            let bad = Prefs {
                simulator: bad_sim,
                ..Prefs::default()
            };
            assert!(matches!(
                bad.save(&path),
                Err(PersistError::InvalidSimulator(_))
            ));
            assert!(!path.exists());
            let raw = to_ron_bytes(&bad).expect("serialize test fixture");
            assert!(matches!(
                Prefs::from_ron_str(&raw),
                Err(PersistError::InvalidSimulator(_))
            ));
        }
    }

    /// U7.2 (UD14, UD22, UQ23, UINV10): layer visibility defaults to every layer on, a
    /// `prefs.ron` written before the block loads with every layer on, a partial block fills
    /// the missing layers with on, and the block round-trips byte for byte.
    #[test]
    fn u7_2_visibility_prefs_defaults_legacy_partial_and_round_trip() {
        assert_eq!(Prefs::default().visibility, VisibilityPrefsFile::ALL);
        assert_eq!(VisibilityPrefsFile::default().visible_count(), 5);
        assert_eq!(VisibilityPrefsFile::ALL.layers(), LayerVisibility::ALL);

        let legacy = r#"Prefs(
    theme: Gray,
    symbols: Iec,
    autosave: false,
    wiring: WiringPrefsFile(
        follow_on_move: true,
        follow_pin_threshold: 8,
        select_mode: Intersecting,
        delete_wires_with_part: false,
    ),
)
"#;
        let loaded = Prefs::from_ron_str(legacy).expect("legacy prefs.ron loads");
        assert_eq!(loaded.visibility, VisibilityPrefsFile::ALL, "UINV10");
        assert_eq!(loaded.visibility.layers(), LayerVisibility::ALL);
        let rewritten = loaded.to_ron_string().expect("serialize");
        assert_eq!(
            Prefs::from_ron_str(&rewritten)
                .unwrap()
                .to_ron_string()
                .unwrap(),
            rewritten,
            "the rewritten file round-trips byte for byte"
        );

        let partial = legacy.replace(
            "\n)\n",
            "\n    visibility: VisibilityPrefsFile(\n        grid: false,\n        values: false,\n    ),\n)\n",
        );
        assert_ne!(partial, legacy);
        let loaded = Prefs::from_ron_str(&partial).expect("partial block loads");
        assert_eq!(
            loaded.visibility,
            VisibilityPrefsFile {
                values: false,
                grid: false,
                ..VisibilityPrefsFile::ALL
            }
        );
        assert_eq!(loaded.visibility.visible_count(), 3);
        assert!(!loaded.visibility.layers().grid);

        // Every layer, one at a time, survives a save and a load and re-saves the same bytes.
        let dir = TempDir::new("u7_2_visibility_round_trip");
        let path = dir.path().join("prefs.ron");
        for off in 0..5 {
            let mut flags = [true; 5];
            flags[off] = false;
            let prefs = Prefs {
                visibility: VisibilityPrefsFile {
                    designators: flags[0],
                    values: flags[1],
                    net_names: flags[2],
                    pin_numbers: flags[3],
                    grid: flags[4],
                },
                ..Prefs::default()
            };
            prefs.save(&path).expect("save");
            let first = fs::read(&path).expect("read");
            let back = Prefs::load(&path).expect("load");
            assert_eq!(back, prefs);
            back.save(&path).expect("re-save");
            assert_eq!(fs::read(&path).expect("re-read"), first);
            assert_eq!(back.visibility.visible_count(), 4);
        }
    }

    #[test]
    fn u3_8_recent_files_from_ron_deduplicates_and_caps_20_entries_in_order() {
        let entries: Vec<RecentEntry> = (0..RECENT_FILES_MAX)
            .map(|idx| RecentEntry {
                path: PathBuf::from(format!("/tmp/u38/sheet-{idx:02}.omnia")),
                opened: UNIX_EPOCH + Duration::from_secs(1_000 + idx as u64),
                center: (0, 0),
                zoom: 1.0,
                parts: idx as u32,
                preview: None,
            })
            .collect();
        // Inject two duplicates (first and last) before the 20 unique paths, plus one extra path.
        let mut raw_list = Vec::with_capacity(23);
        raw_list.push(entries[0].clone());
        raw_list.push(entries[19].clone());
        raw_list.extend(entries.iter().cloned());
        raw_list.push(RecentEntry {
            path: PathBuf::from("/tmp/u38/overflow.omnia"),
            opened: UNIX_EPOCH,
            center: (0, 0),
            zoom: 1.0,
            parts: 99,
            preview: None,
        });
        let raw_recent = RecentFiles { entries: raw_list };
        let ron_text = to_ron_bytes(&raw_recent).expect("serialize raw 23 entries");
        let normalized = RecentFiles::from_ron_str(&ron_text).expect("normalize recent.ron");
        assert_eq!(normalized.len(), RECENT_FILES_MAX);
        assert_eq!(
            normalized.entries()[0].path,
            PathBuf::from("/tmp/u38/sheet-00.omnia")
        );
        assert_eq!(
            normalized.entries()[1].path,
            PathBuf::from("/tmp/u38/sheet-19.omnia")
        );
        assert_eq!(
            normalized.entries()[19].path,
            PathBuf::from("/tmp/u38/sheet-18.omnia")
        );
    }
}
