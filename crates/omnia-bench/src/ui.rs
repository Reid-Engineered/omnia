//! Shell benchmark scripts (`bench ui`, `bench idle --shell` and `bench start --home`; U2.8, U3.8,
//! UB1, UB2, UB4, UB6, UB7, UB9, UB10).
//!
//! Uses `omnia-app` and `omnia-canvas` public APIs only: mounts the real [`Shell`] + [`Workspace`]
//! window with isolated temporary persistence/recovery paths, drives file lifecycle and tab-switch
//! workflows on the live GPUI event loop, and reports JSON matching `bench compare`'s schema.

use crate::alloc::AllocCounts;
use crate::compare::SCHEMA;
use crate::driver::Script;
use crate::generate::{StressSheet, generate};
use crate::harness::{
    BenchInstrumentScope, READY_LINE, WINDOW_LINE, environment, fullscreen_requested,
    memory_metrics, watchdog,
};
use crate::hover::{HoverTarget, build_hover_targets};
use crate::scene::{STRESS_SEED, Sheet};
use crate::stats::{self, Summary, round};
use crate::sys;
use crate::trace::FrameTrace;
use gpui::profiler::journal::{
    ForegroundEvent, ForegroundJournalCollector, ForegroundJournalEntry, IntervalBoundary,
};
use gpui::{
    AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Entity, FrameDurationSnapshot,
    FrameRequestSource, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, PlatformInput, ScrollDelta, ScrollEvent, WeakEntity, Window,
    WindowBounds, WindowOptions, point, px, size,
};
use hdrhistogram::Histogram;
use omnia_app::actions::TopMenu;
use omnia_app::actions::{
    About, InstrumentKind, Preferences, SetTheme, ShowShortcuts, ToggleInstrument, ToggleResults,
    ToggleSpreadsheet, ToggleToolbox,
};
use omnia_app::chrome::menu_bar::MenuBarMode;
use omnia_app::chrome::tab_strip::TAB_ROW_HEIGHT;
use omnia_app::chrome::title_bar::TITLE_BAR_HEIGHT;
use omnia_app::chrome::toolbar::{TOOLBAR_ROW_1_HEIGHT, TOOLBAR_ROW_2_HEIGHT};
use omnia_app::document::{DocState, Document};
use omnia_app::files;
use omnia_app::home::preview::PreviewSummary;
use omnia_app::home::projects::{PROJECT_SCAN_LIMITS, ProjectContents, ScanLimits, scan_project};
use omnia_app::instruments::layer::InstrumentLayer;
use omnia_app::panels::Panel;
use omnia_app::parts::picker::{PartPicker, PickerPopover};
use omnia_app::persist::{Prefs, ProjectList, RecentEntry, RecentFiles};
use omnia_app::recovery::{
    self, RecoveryDir, RecoveryMeta, RecoveryOrigin, canvas_has_active_gesture,
    delete_recovery_files, next_recovery_id, try_lock_recovery_id, write_recovery_copy,
};
use omnia_app::sim::SimPhase;
use omnia_app::status_bar::STATUS_BAR_HEIGHT;
use omnia_app::theme::{self, ActiveTheme, ThemeChoice};
use omnia_app::widgets::splitter::SPLITTER_HIT_SIZE;
use omnia_app::workspace::{EDGE_INSET, TAB_ROW_GAP};
use omnia_app::{PrefsPath, RecentFilesPath, Shell, WindowStatePath, Workspace};
use omnia_canvas::tool::{Tool, ToolState};
use omnia_canvas::{DEFAULT_INSTRUMENT_SIZE, InstrumentRate, InstrumentStub, frame_stride};
use omnia_circuit::Circuit;
use omnia_doc::{Command, Doc, ItemId, Label, Pt};
use omnia_sim::{
    Analysis, CircuitIr, EngineKind, ProbeSpec, Sample, SampleRing, SampleRingProducer, SimError,
    SimResult, SimRunHandle, SimState, SolverOptions, SourceMap, Trace, blocks_run, run_erc,
    validate_probes,
};
use omnia_sim_ngspice::{NgspiceConfig, NgspiceEngine, pid_is_alive};
use omnia_sim_risc::RiscEngine;
use omnia_symbols::SymbolLibrary;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Default window size for `bench ui` and `bench idle --shell` (UK1).
pub const SHELL_WINDOW: (f32, f32) = (1440.0, 900.0);

/// Scripts supported by `bench ui` (`U2.8` file work and tabs; `U1.10` chrome: menus, panels,
/// chrome-hover, resize).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiScript {
    Open,
    Save,
    Autosave,
    Tabs,
    Menus,
    Panels,
    ChromeHover,
    Resize,
    /// `U3.8` (UB7): switches Graphite and Gray every 30 frames and times the frames around each.
    Theme,
    /// `U4.7` (UB2): opens and closes the part picker's popover from the keyboard.
    Popovers,
    /// `U4.7` (UB2): opens and closes the Shortcuts, About and Preferences dialogs.
    Dialogs,
    /// `U4.7` (UB3): drags a floating instrument frame by its header.
    InstrumentDrag,
    /// `U5.5` (`T7.3` + `U4.1`): animated `InstrumentStub` inside `FloatingFrame` over a `1k` sheet.
    InstrumentAnim,
    /// `S4.4` (SB5, SB6): live Wien simulation streaming into `XSC1` with `Results` open over `1k`.
    SimLive,
}

impl UiScript {
    pub const NAMES: [&str; 14] = [
        "open",
        "save",
        "autosave",
        "tabs",
        "menus",
        "panels",
        "chrome-hover",
        "resize",
        "theme",
        "popovers",
        "dialogs",
        "instrument-drag",
        "instrument-anim",
        "sim-live",
    ];

    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "open" => Ok(Self::Open),
            "save" => Ok(Self::Save),
            "autosave" => Ok(Self::Autosave),
            "tabs" => Ok(Self::Tabs),
            "menus" => Ok(Self::Menus),
            "panels" => Ok(Self::Panels),
            "chrome-hover" => Ok(Self::ChromeHover),
            "resize" => Ok(Self::Resize),
            "theme" => Ok(Self::Theme),
            "popovers" => Ok(Self::Popovers),
            "dialogs" => Ok(Self::Dialogs),
            "instrument-drag" => Ok(Self::InstrumentDrag),
            "instrument-anim" => Ok(Self::InstrumentAnim),
            "sim-live" => Ok(Self::SimLive),
            _ => Err(format!(
                "unknown ui script `{name}` (available: {})",
                Self::NAMES.join(", ")
            )),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Save => "save",
            Self::Autosave => "autosave",
            Self::Tabs => "tabs",
            Self::Menus => "menus",
            Self::Panels => "panels",
            Self::ChromeHover => "chrome-hover",
            Self::Resize => "resize",
            Self::Theme => "theme",
            Self::Popovers => "popovers",
            Self::Dialogs => "dialogs",
            Self::InstrumentDrag => "instrument-drag",
            Self::InstrumentAnim => "instrument-anim",
            Self::SimLive => "sim-live",
        }
    }

    /// True for the `U1.10` chrome scripts driven by [`ChromeDriver`].
    pub fn is_chrome(self) -> bool {
        matches!(
            self,
            Self::Menus
                | Self::Panels
                | Self::ChromeHover
                | Self::Resize
                | Self::Popovers
                | Self::Dialogs
                | Self::InstrumentDrag
        )
    }

    pub fn default_docs(self) -> usize {
        match self {
            Self::Tabs => 2,
            _ => 1,
        }
    }

    pub fn default_iterations(self) -> u32 {
        match self {
            Self::Open => 5,
            Self::Save | Self::Autosave => 20,
            Self::Tabs => 60,
            // Ten passes over the nine menus, each opened then closed.
            Self::Menus => 180,
            // Ten passes over the three docks, each opened then closed.
            Self::Panels => 60,
            Self::ChromeHover | Self::Resize | Self::InstrumentAnim | Self::SimLive => 600,
            // Twenty switches, 30 frames apart.
            Self::Theme => 600,
            // 120 open and close pairs of the part picker popover.
            Self::Popovers => 240,
            // Twenty passes over the three dialogs, each opened then closed.
            Self::Dialogs => 120,
            // Ten 60-frame there-and-back drags of 200 px.
            Self::InstrumentDrag => 600,
        }
    }

    pub fn default_warmup(self) -> u32 {
        match self {
            Self::Open => 1,
            Self::Save | Self::Autosave => 2,
            Self::Tabs => 10,
            Self::Menus => 18,
            Self::Panels | Self::Dialogs => 6,
            Self::Popovers => 12,
            Self::ChromeHover
            | Self::Resize
            | Self::Theme
            | Self::InstrumentDrag
            | Self::InstrumentAnim => 60,
            Self::SimLive => 600,
        }
    }
}

/// Configuration for `bench ui`.
#[derive(Clone, Copy, Debug)]
pub struct UiConfig {
    pub sheet: Sheet,
    pub script: UiScript,
    pub docs: usize,
    pub iterations: u32,
    pub warmup: u32,
    pub size: (f32, f32),
    /// Simulation backend for `--script sim-live` (`S4.4`, `SD1`).
    pub engine: Option<EngineKind>,
}

impl UiConfig {
    pub fn validate(self) -> Result<Self, String> {
        if !matches!(self.sheet, Sheet::Empty | Sheet::Stress(_)) {
            return Err(format!(
                "bench ui --sheet `{}` is unsupported (use empty or a generated stress sheet)",
                self.sheet.name()
            ));
        }
        if self.iterations == 0 {
            return Err("--iterations must be at least 1".into());
        }
        if self.script == UiScript::Tabs && self.docs < 2 {
            return Err("--script tabs requires --docs >= 2".into());
        }
        if self.docs == 0 {
            return Err("--docs must be at least 1".into());
        }
        if self.script == UiScript::Theme && self.iterations < THEME_SWITCH_PERIOD {
            return Err(format!(
                "--script theme requires --iterations >= {THEME_SWITCH_PERIOD} (one switch)"
            ));
        }
        if self.script == UiScript::InstrumentAnim {
            if self.docs != 1 {
                return Err("--script instrument-anim requires --docs 1".into());
            }
            if self.warmup == 0 {
                return Err("--script instrument-anim requires --warmup >= 1".into());
            }
            if self.iterations.checked_add(self.warmup).is_none() {
                return Err("--iterations + --warmup exceeds u32::MAX".into());
            }
        }
        if self.script == UiScript::SimLive {
            if self.docs != 1 {
                return Err("--script sim-live requires --docs 1".into());
            }
            if self.warmup == 0 {
                return Err("--script sim-live requires --warmup >= 1".into());
            }
        }
        if self.script != UiScript::SimLive && self.engine.is_some() {
            return Err("--engine is only supported with --script sim-live".into());
        }
        Ok(self)
    }

    pub fn to_json(self) -> Value {
        let mut cfg = json!({
            "sheet": self.sheet.name(),
            "script": self.script.name(),
            "docs": self.docs,
            "iterations": self.iterations,
            "warmup": self.warmup,
            "window_logical": [self.size.0, self.size.1],
            "scene_counts": cfg!(feature = "scene-counts"),
        });
        if self.script == UiScript::SimLive {
            cfg["engine"] = json!(sim_engine_name(self.engine.unwrap_or(EngineKind::RisC)));
        }
        if matches!(self.script, UiScript::SimLive | UiScript::InstrumentAnim) {
            cfg["frames"] = json!(self.iterations);
        }
        cfg
    }
}

/// Configuration for `bench idle --shell`.
#[derive(Clone, Copy, Debug)]
pub struct ShellIdleConfig {
    pub sheet: Sheet,
    pub docs: usize,
    pub modified: bool,
    pub sim_idle: bool,
    pub engine: Option<EngineKind>,
    pub size: (f32, f32),
    pub seconds: f64,
    pub settle: Duration,
}

impl ShellIdleConfig {
    pub fn validate(self) -> Result<Self, String> {
        if !matches!(self.sheet, Sheet::Empty | Sheet::Stress(_)) {
            return Err(format!(
                "bench idle --shell --sheet `{}` is unsupported (use empty or a generated stress sheet)",
                self.sheet.name()
            ));
        }
        if self.docs == 0 {
            return Err("--docs must be at least 1".into());
        }
        if !self.sim_idle && self.engine.is_some() {
            return Err("--engine requires --sim-idle".into());
        }
        if !(self.seconds.is_finite() && self.seconds > 0.0 && self.seconds <= 3600.0) {
            return Err("--seconds must be in (0, 3600]".into());
        }
        Ok(self)
    }
}

// ---- Isolated temporary state directory ----------------------------------------------------

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) struct TempStateDir {
    root: PathBuf,
}

impl TempStateDir {
    pub(crate) fn new(tag: &str) -> Result<Self, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "omnia-bench-{tag}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(root.join("recovery"))
            .map_err(|e| format!("create temp state dir {}: {e}", root.display()))?;
        Ok(Self { root })
    }

    /// Takes over a state directory another process materialized; it is removed on drop.
    fn adopt(root: PathBuf) -> Self {
        Self { root }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn recovery_dir(&self) -> PathBuf {
        self.root.join("recovery")
    }

    fn cleanup(&self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Drop for TempStateDir {
    fn drop(&mut self) {
        self.cleanup();
    }
}

// ---- Shell app bootstrap -------------------------------------------------------------------

pub(crate) type Outcome = Rc<RefCell<Option<Result<Value, String>>>>;

pub(crate) fn run_shell_app(
    what: &str,
    state: Rc<TempStateDir>,
    open: impl FnOnce(&mut App, Outcome) -> Result<(), String> + 'static,
) -> Result<Value, String> {
    let outcome: Outcome = Rc::new(RefCell::new(None));
    let slot = outcome.clone();
    #[cfg(target_os = "macos")]
    let quit_what = what.to_string();
    #[cfg(target_os = "macos")]
    let quit_slot = outcome.clone();
    omnia_app::application().run(move |cx: &mut App| {
        let cleanup_state = state.clone();
        cx.on_app_quit(move |_| {
            cleanup_state.cleanup();
            #[cfg(target_os = "macos")]
            crate::harness::flush_macos_outcome(&quit_what, &quit_slot);
            async {}
        })
        .detach();
        if let Err(error) = open(cx, slot.clone()) {
            *slot.borrow_mut() = Some(Err(error));
            cx.quit();
        }
    });
    outcome
        .borrow_mut()
        .take()
        .unwrap_or_else(|| Err(format!("bench {what}: the app quit without a result")))
}

pub(crate) fn install_shell_globals(
    state: &TempStateDir,
    autosave_enabled: bool,
    cx: &mut App,
) -> Result<(), String> {
    ActiveTheme::install(cx);
    let prefs = Prefs {
        autosave: autosave_enabled,
        ..Prefs::default()
    };
    cx.set_global(prefs);
    cx.set_global(RecentFiles::default());
    cx.set_global(PrefsPath(state.root().join("prefs.ron")));
    cx.set_global(RecentFilesPath(state.root().join("recent.ron")));
    cx.set_global(WindowStatePath(state.root().join("window.ron")));
    cx.set_global(RecoveryDir(state.recovery_dir()));
    cx.bind_keys(omnia_app::keymap::default_bindings());
    omnia_app::load_fonts(cx).map_err(|e| format!("load bundled fonts: {e}"))?;
    Ok(())
}

pub(crate) fn recovery_dir_is_empty(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .map(|mut it| it.next().is_none())
        .unwrap_or(true)
}

pub(crate) fn shell_window_options(
    size_logical: (f32, f32),
    cx: &App,
    unthrottled: bool,
) -> WindowOptions {
    shell_window_options_with_fullscreen(size_logical, cx, unthrottled, fullscreen_requested())
}

fn shell_window_options_with_fullscreen(
    size_logical: (f32, f32),
    cx: &App,
    unthrottled: bool,
    fullscreen: bool,
) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(size_logical.0), px(size_logical.1)), cx);
    let mut options = omnia_app::chrome::title_bar::window_options(bounds);
    options.window_min_size = Some(size(
        px(size_logical.0.min(960.0)),
        px(size_logical.1.min(600.0)),
    ));
    if fullscreen {
        options.window_bounds = Some(WindowBounds::Fullscreen(bounds));
        options.window_min_size = None;
        // Fullscreen Wayland windows carry no decorations (KWin replies `ServerSide` regardless);
        // requesting `Client` alongside `set_fullscreen` triggers a 3-way
        // `ServerSide -> ClientSide -> ServerSide` configure burst and three `wgpu` pipeline
        // rebuilds (~80 ms) while ending in the exact same `Decorations::Server` state as
        // `harness::window_options` (`UB1`, `U1.10`). Windowed launches keep `UD1` `Client`
        // decorations unchanged.
        options.window_decorations = None;
    }
    if unthrottled {
        options.inactive_frame_interval = None;
        options.low_power_frame_interval = None;
        options.thermal_frame_interval = None;
    }
    options
}

pub(crate) fn build_doc(sheet: Sheet, seed_offset: u64) -> Result<Doc, String> {
    match sheet {
        Sheet::Empty => Ok(Doc::new()),
        Sheet::Stress(kind) => Ok(generate(kind, STRESS_SEED.wrapping_add(seed_offset))),
        other => Err(format!("unsupported ui sheet `{}`", other.name())),
    }
}

fn sheet_item_counts(sheet: Sheet) -> Option<(usize, usize)> {
    match sheet {
        Sheet::Empty => Some((0, 0)),
        Sheet::Stress(kind) => Some(kind.counts()),
        _ => None,
    }
}

fn sheet_kind_name(kind: StressSheet) -> &'static str {
    Sheet::Stress(kind).name()
}

fn dirty_label(text: &str) -> Command {
    Command::AddLabel(Label {
        at: Pt {
            x: -10_000_000,
            y: -10_000_000,
        },
        text: Arc::from(text),
    })
}

fn apply_dirty_edit(
    doc_handle: &Entity<Document>,
    label_text: &str,
    cx: &mut App,
) -> Result<(), String> {
    let raw = doc_handle.read(cx).doc().clone();
    raw.update(cx, |doc, cx| {
        doc.apply(dirty_label(label_text))
            .map_err(|e| format!("apply dirty edit: {e:?}"))?;
        cx.notify();
        Ok::<(), String>(())
    })?;
    doc_handle.update(cx, |doc, cx| doc.sync(cx));
    Ok(())
}

fn toggle_undo_redo_dirty(
    doc_handle: &Entity<Document>,
    do_undo: bool,
    cx: &mut App,
) -> Result<(), String> {
    let raw = doc_handle.read(cx).doc().clone();
    raw.update(cx, |doc, cx| {
        let changed = if do_undo {
            doc.undo().is_some()
        } else {
            doc.redo().is_some()
        };
        if !changed {
            return Err(format!(
                "expected {} to change history cursor",
                if do_undo { "undo" } else { "redo" }
            ));
        }
        cx.notify();
        Ok::<(), String>(())
    })?;
    doc_handle.update(cx, |doc, cx| doc.sync(cx));
    Ok(())
}

// ---- Histogram accumulator -----------------------------------------------------------------

pub(crate) struct FrameAccumulator {
    work: Histogram<u64>,
    draw: Histogram<u64>,
    dirty_to_present: Histogram<u64>,
    present_interval: Histogram<u64>,
    pub(crate) on_time: u64,
    pub(crate) late: u64,
    pub(crate) unmeasured: u64,
    work_missed: u64,
}

impl FrameAccumulator {
    pub(crate) fn new() -> Self {
        Self {
            work: Histogram::new(3).expect("valid hdrhistogram precision"),
            draw: Histogram::new(3).expect("valid hdrhistogram precision"),
            dirty_to_present: Histogram::new(3).expect("valid hdrhistogram precision"),
            present_interval: Histogram::new(3).expect("valid hdrhistogram precision"),
            on_time: 0,
            late: 0,
            unmeasured: 0,
            work_missed: 0,
        }
    }

    pub(crate) fn record_span(
        &mut self,
        earlier: &FrameDurationSnapshot,
        later: &FrameDurationSnapshot,
    ) -> Result<SpanStats, String> {
        let draw = stats::delta(
            &later.draw_duration_histogram,
            &earlier.draw_duration_histogram,
        )
        .ok_or("draw histogram subtraction failed")?;
        let dtp = stats::delta(
            &later.dirty_to_present_histogram,
            &earlier.dirty_to_present_histogram,
        )
        .ok_or("dirty-to-present histogram subtraction failed")?;
        let present = stats::delta(
            &later.present_interval_histogram,
            &earlier.present_interval_histogram,
        )
        .ok_or("present-interval histogram subtraction failed")?;

        let by_refresh: Vec<_> = later
            .by_refresh_interval
            .iter()
            .map(|r_later| {
                match earlier
                    .by_refresh_interval
                    .iter()
                    .find(|r_earlier| r_earlier.refresh_interval == r_later.refresh_interval)
                {
                    Some(r_earlier) => r_later.since(r_earlier),
                    None => r_later.clone(),
                }
            })
            .collect();
        let work = stats::merged(by_refresh.iter().map(|r| &r.work));

        let span_max_frame_ms = work
            .as_ref()
            .filter(|h| !h.is_empty())
            .map(|h| h.max() as f64 / 1e6)
            .unwrap_or(0.0)
            .max(if draw.is_empty() {
                0.0
            } else {
                draw.max() as f64 / 1e6
            });

        if let Some(work_hist) = &work {
            self.work
                .add(work_hist)
                .map_err(|e| format!("merge work histogram: {e}"))?;
        }
        self.draw
            .add(&draw)
            .map_err(|e| format!("merge draw histogram: {e}"))?;
        self.dirty_to_present
            .add(&dtp)
            .map_err(|e| format!("merge dirty-to-present histogram: {e}"))?;
        self.present_interval
            .add(&present)
            .map_err(|e| format!("merge present-interval histogram: {e}"))?;
        for r in &by_refresh {
            self.on_time += r.frames_on_time;
            self.late += r.frames_late;
            self.unmeasured += r.frames_unmeasured;
            self.work_missed += r.missed_refreshes;
        }

        Ok(SpanStats {
            max_frame_ms: span_max_frame_ms,
        })
    }

    pub(crate) fn write_metrics(
        &self,
        metrics: &mut Map<String, Value>,
        window: &Window,
        cx: &App,
        extra_max_frame_ms: f64,
    ) -> Vec<String> {
        let refresh_nanos = window
            .refresh_interval(cx)
            .map(|interval| interval.as_nanos() as u64);
        let over = |threshold| {
            refresh_nanos.map(|r| stats::count_over_refreshes(&self.present_interval, r, threshold))
        };

        insert_summary(metrics, "frame_ms", Summary::from_nanos(&self.work));
        insert_summary(metrics, "draw_ms", Summary::from_nanos(&self.draw));
        insert_summary(
            metrics,
            "dirty_to_present_ms",
            Summary::from_nanos(&self.dirty_to_present),
        );
        insert_summary(
            metrics,
            "present_interval_ms",
            Summary::from_nanos(&self.present_interval),
        );

        let work_max_ms = if self.work.is_empty() {
            0.0
        } else {
            self.work.max() as f64 / 1e6
        };
        let draw_max_ms = if self.draw.is_empty() {
            0.0
        } else {
            self.draw.max() as f64 / 1e6
        };
        let hist_max_ms = work_max_ms.max(draw_max_ms);
        let max_frame_ms = hist_max_ms.max(extra_max_frame_ms);
        metrics.insert("max_frame_ms".into(), json!(round(max_frame_ms)));
        metrics.insert("late_frames".into(), json!(self.late));
        if let Some(missed) = over(1.5) {
            metrics.insert("missed_refreshes".into(), json!(missed));
        }
        if let Some(over_2_5) = over(2.5) {
            metrics.insert(
                "present_intervals_over_2_5_refreshes".into(),
                json!(over_2_5),
            );
        }
        if !self.present_interval.is_empty() {
            metrics.insert(
                "max_present_interval_ms".into(),
                json!(round(self.present_interval.max() as f64 / 1e6)),
            );
        }
        metrics.insert("work_missed_refreshes".into(), json!(self.work_missed));

        let mut warnings = Vec::new();
        if refresh_nanos.is_none() {
            warnings.push("refresh interval unknown: missed refreshes not counted".into());
        }
        if !window.is_window_active() {
            warnings.push("window was not active: present intervals are not recorded".into());
        }
        warnings
    }
}

pub(crate) struct SpanStats {
    max_frame_ms: f64,
}

fn insert_summary(metrics: &mut Map<String, Value>, key: &str, summary: Option<Summary>) {
    if let Some(summary) = summary {
        metrics.insert(key.into(), summary.to_json());
    }
}

// ---- Shell view render snapshot (UB4 / UTC-idle) -------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ShellRenderSnapshot {
    pub(crate) shell: u64,
    pub(crate) modal: u64,
    pub(crate) workspace: u64,
    pub(crate) title_bar: u64,
    pub(crate) menu_bar: u64,
    pub(crate) toolbar: u64,
    pub(crate) tab_strip: u64,
    pub(crate) status_bar: u64,
    pub(crate) readouts: u64,
    pub(crate) toast_layer: u64,
    pub(crate) instrument_strip: u64,
    pub(crate) panels: u64,
    pub(crate) canvases: u64,
    pub(crate) sheet_paints: u64,
}

impl ShellRenderSnapshot {
    pub(crate) fn capture(shell: &Entity<Shell>, cx: &App) -> Self {
        let s = shell.read(cx);
        let mut snap = Self {
            shell: s.render_count(),
            modal: s.modal_layer().read(cx).render_count(),
            ..Self::default()
        };
        if let Some(ws_entity) = s.workspace() {
            let ws = ws_entity.read(cx);
            snap.workspace = ws.render_count();
            if let Some(v) = ws.title_bar() {
                snap.title_bar = v.read(cx).render_count();
            }
            if let Some(v) = ws.menu_bar() {
                snap.menu_bar = v.read(cx).render_count();
            }
            if let Some(v) = ws.toolbar() {
                snap.toolbar = v.read(cx).render_count();
            }
            if let Some(v) = ws.tab_strip() {
                snap.tab_strip = v.read(cx).render_count();
            }
            if let Some(v) = ws.status_bar() {
                snap.status_bar = v.read(cx).render_count();
            }
            if let Some(v) = ws.readouts() {
                snap.readouts = v.read(cx).render_count();
            }
            if let Some(v) = ws.toast_layer() {
                snap.toast_layer = v.read(cx).render_count();
            }
            if let Some(v) = ws.instrument_strip() {
                snap.instrument_strip = v.read(cx).render_count();
            }
            for panel in Panel::ALL {
                if let Some(v) = ws.panel(panel) {
                    snap.panels += v.read(cx).render_count();
                }
            }
            for doc in ws.documents() {
                let canvas = doc.read(cx).canvas().read(cx);
                snap.canvases += canvas.render_count();
                if let Some(overlay) = canvas.overlay() {
                    snap.sheet_paints += overlay.read(cx).sheet_paint_count(cx);
                }
            }
        }
        snap
    }

    pub(crate) fn delta(&self, earlier: &Self) -> Self {
        Self {
            shell: self.shell.saturating_sub(earlier.shell),
            modal: self.modal.saturating_sub(earlier.modal),
            workspace: self.workspace.saturating_sub(earlier.workspace),
            title_bar: self.title_bar.saturating_sub(earlier.title_bar),
            menu_bar: self.menu_bar.saturating_sub(earlier.menu_bar),
            toolbar: self.toolbar.saturating_sub(earlier.toolbar),
            tab_strip: self.tab_strip.saturating_sub(earlier.tab_strip),
            status_bar: self.status_bar.saturating_sub(earlier.status_bar),
            readouts: self.readouts.saturating_sub(earlier.readouts),
            toast_layer: self.toast_layer.saturating_sub(earlier.toast_layer),
            instrument_strip: self
                .instrument_strip
                .saturating_sub(earlier.instrument_strip),
            panels: self.panels.saturating_sub(earlier.panels),
            canvases: self.canvases.saturating_sub(earlier.canvases),
            sheet_paints: self.sheet_paints.saturating_sub(earlier.sheet_paints),
        }
    }

    pub(crate) fn total_view_renders(&self) -> u64 {
        self.shell
            + self.modal
            + self.workspace
            + self.title_bar
            + self.menu_bar
            + self.toolbar
            + self.tab_strip
            + self.status_bar
            + self.readouts
            + self.toast_layer
            + self.instrument_strip
            + self.panels
            + self.canvases
    }

    pub(crate) fn to_json(&self) -> Value {
        json!({
            "shell": self.shell,
            "modal": self.modal,
            "workspace": self.workspace,
            "title_bar": self.title_bar,
            "menu_bar": self.menu_bar,
            "toolbar": self.toolbar,
            "tab_strip": self.tab_strip,
            "status_bar": self.status_bar,
            "readouts": self.readouts,
            "toast_layer": self.toast_layer,
            "instrument_strip": self.instrument_strip,
            "panels": self.panels,
            "canvases": self.canvases,
            "sheet_paints": self.sheet_paints,
        })
    }
}

// ---- UINV8 document state snapshot (UB6 / tabs) --------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct DocStateOracle {
    zoom_bits: u64,
    origin_x_bits: u64,
    origin_y_bits: u64,
    selection: Vec<ItemId>,
    tool: Tool,
    tool_state: ToolState,
    cursor: u64,
    can_undo: bool,
    can_redo: bool,
    modified: bool,
    revision: u64,
}

impl DocStateOracle {
    fn capture(doc: &Entity<Document>, cx: &App) -> Result<Self, String> {
        let d = doc.read(cx);
        let canvas = d.canvas().read(cx);
        let cam = canvas.camera();
        let origin = cam.world_to_screen(Pt::ZERO);
        let overlay = canvas
            .overlay()
            .ok_or("active document canvas has no OverlayView")?;
        let raw_doc = d.doc().read(cx);
        Ok(Self {
            zoom_bits: cam.zoom().to_bits(),
            origin_x_bits: origin.x.to_bits(),
            origin_y_bits: origin.y.to_bits(),
            selection: overlay.read(cx).selection().to_vec(),
            tool: canvas.tool(cx),
            tool_state: canvas.tool_state(cx),
            cursor: raw_doc.history_cursor(),
            can_undo: raw_doc.can_undo(),
            can_redo: raw_doc.can_redo(),
            modified: d.is_modified(cx),
            revision: raw_doc.revision(),
        })
    }
}

// ---- bench idle --shell (UB4 / UTC-idle / S4.4 SB8) ---------------------------------------

/// Runs `bench idle --shell` (`UB4`, `UTC-idle`, and `S4.4` `SB8` with `--sim-idle`): mounts
/// the full `Shell` + `Workspace` with `config.docs` open documents (and the first modified when
/// `config.modified` is set; plus static `XSC1` and `Results` dock populated from a completed
/// Wien transient when `config.sim_idle` is set), settles, then measures frames drawn and every
/// shell view render over `config.seconds`.
pub fn idle_shell(config: ShellIdleConfig) -> Result<Value, String> {
    let config = config.validate()?;
    let sim_idle_data = if config.sim_idle {
        let engine_kind = config.engine.unwrap_or_else(|| {
            if std::env::var_os("OMNIA_NGSPICE_WORKER").is_some()
                || std::env::var_os("OMNIA_NGSPICE_LIB").is_some()
            {
                EngineKind::Ngspice
            } else {
                EngineKind::RisC
            }
        });
        Some(prepare_wien_live_with_stop(
            engine_kind,
            WIEN_SIM_QUICK_STOP_S,
            WIEN_SIM_STREAM_STOP_S,
        )?)
    } else {
        None
    };
    let state = Rc::new(TempStateDir::new("idle-shell")?);
    let measure = Duration::from_secs_f64(config.seconds);
    watchdog(
        "idle --shell",
        config.settle + measure + Duration::from_secs(30),
    );

    let state_for_app = state.clone();
    let result = run_shell_app("idle --shell", state.clone(), move |cx, outcome| {
        install_shell_globals(&state_for_app, true, cx)?;
        let options = shell_window_options(config.size, cx, false);
        let shell_slot: Rc<RefCell<Option<Entity<Shell>>>> = Rc::new(RefCell::new(None));
        let shell_out = shell_slot.clone();

        let handle = cx
            .open_window(options, move |window, cx| {
                #[cfg(not(target_os = "linux"))]
                window.resize(size(px(config.size.0), px(config.size.1)));
                let ws = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
                let shell = cx.new(|cx| Shell::new(ws.clone(), window, cx));
                *shell_out.borrow_mut() = Some(shell.clone());
                shell
            })
            .map_err(|e| format!("open shell window: {e}"))?;
        cx.activate(true);

        let shell = shell_slot
            .borrow()
            .clone()
            .ok_or("shell entity was not created")?;
        let window: AnyWindowHandle = handle.into();
        let setup_res = cx.update_window(window, |_, window, cx| -> Result<(), String> {
            let ws = shell
                .read(cx)
                .workspace()
                .cloned()
                .ok_or("shell has no workspace")?;
            for i in 0..config.docs {
                let doc = build_doc(config.sheet, i as u64)?;
                let doc_entity = cx.new(|_| doc);
                let name = format!("Sheet {}", i + 1);
                let opened = ws
                    .update(cx, |ws, cx| {
                        ws.open_doc(doc_entity, None, name.into(), window, cx)
                    })
                    .ok_or("failed to open idle document")?;
                if i == 0 && config.modified {
                    apply_dirty_edit(&opened, "IDLE_MODIFIED", cx)?;
                }
            }
            ws.update(cx, |ws, cx| ws.activate(0, window, cx));
            // Verify modified state before starting idle measurement.
            if config.modified {
                let is_mod = ws
                    .read(cx)
                    .documents()
                    .first()
                    .is_some_and(|d| d.read(cx).is_modified(cx));
                if !is_mod {
                    return Err("idle --modified setup failed to mark doc 0 modified".into());
                }
            }
            Ok(())
        });
        match setup_res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(e),
            Err(e) => return Err(format!("idle setup window update failed: {e}")),
        }

        let state_keep = state_for_app.clone();
        cx.spawn(async move |cx| {
            let _keep_temp = state_keep;
            let report = measure_idle_shell(cx, window, shell, config, sim_idle_data).await;
            *outcome.borrow_mut() = Some(report);
            cx.update(|cx| cx.quit());
        })
        .detach();
        Ok(())
    });
    drop(state);
    result
}

#[derive(Clone, Copy, Default)]
struct SimIdleViewSnapshot {
    scope_ticks: u64,
    scope_paints: u64,
    scope_renders: u64,
    results_renders: u64,
    inst_layer_renders: u64,
}

impl SimIdleViewSnapshot {
    fn capture(shell: &Entity<Shell>, cx: &App) -> Self {
        let Some(ws_entity) = shell.read(cx).workspace() else {
            return Self::default();
        };
        let ws = ws_entity.read(cx);
        let (scope_ticks, scope_paints, scope_renders) =
            ws.oscilloscope_view().map_or((0, 0, 0), |s| {
                let s = s.read(cx);
                (s.tick_count(), s.paint_count(), s.render_count())
            });
        let results_renders = ws.results_panel().map_or(0, |r| r.read(cx).render_count());
        let inst_layer_renders = ws
            .instrument_layer()
            .map_or(0, |l| l.read(cx).render_count());
        Self {
            scope_ticks,
            scope_paints,
            scope_renders,
            results_renders,
            inst_layer_renders,
        }
    }

    fn extra_renders_since(self, earlier: Self) -> u64 {
        self.scope_renders.saturating_sub(earlier.scope_renders)
            + self.results_renders.saturating_sub(earlier.results_renders)
            + self
                .inst_layer_renders
                .saturating_sub(earlier.inst_layer_renders)
    }
}

fn mount_sim_idle_views(
    shell: &Entity<Shell>,
    wien: &PreparedWienLive,
    window: &mut Window,
    cx: &mut App,
) -> Result<(), String> {
    let ws = shell
        .read(cx)
        .workspace()
        .cloned()
        .ok_or("shell has no workspace")?;
    let is_idle = ws
        .read(cx)
        .sim_controller()
        .is_some_and(|sc| matches!(sc.read(cx).phase(), SimPhase::Idle));
    if !is_idle {
        return Err("sim-idle requires SimController to start in SimPhase::Idle".into());
    }
    let fixed_ms = (WIEN_SIM_QUICK_STOP_S * 1_000.0).round().max(0.0) as u64;
    ws.update(cx, |ws, cx| {
        ws.open_live_instrument(InstrumentKind::Oscilloscope, window, cx);
        if !ws.docks().is_some_and(|d| d.results) {
            ws.toggle_panel(Panel::Results, cx);
        }
        if let Some(readouts) = ws.readouts().cloned() {
            readouts.update(cx, |r, cx| r.set_sim_time_ms(Some(fixed_ms), cx));
        }
        if let Some(cmd_state) = ws.command_state().cloned() {
            cmd_state.update(cx, |s, cx| {
                s.sim_time_ms = Some(fixed_ms);
                cx.notify();
            });
        }
    });
    let scope = ws
        .read(cx)
        .oscilloscope_view()
        .cloned()
        .ok_or("sim-idle failed to mount OscilloscopeView")?;
    scope.update(cx, |s, cx| {
        s.load_static_traces(&wien.ch_a, &wien.ch_b, cx);
        s.set_subtitle("Ch A: V(OUT) · Ch B: V(N+)", cx);
    });
    let results = ws
        .read(cx)
        .results_panel()
        .cloned()
        .ok_or("sim-idle failed to mount ResultsPanel")?;
    results.update(cx, |r, cx| {
        r.set_result(Some(&wien.initial_result), false, cx)
    });
    Ok(())
}

async fn measure_idle_shell(
    cx: &mut AsyncApp,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    config: ShellIdleConfig,
    sim_idle_data: Option<PreparedWienLive>,
) -> Result<Value, String> {
    let draws = |cx: &mut AsyncApp| {
        cx.update_window(window, |_, window, _| {
            window
                .frame_duration_snapshot()
                .draw_duration_histogram
                .len()
        })
        .map_err(|e| e.to_string())
    };
    let snap_renders = |cx: &mut AsyncApp| cx.update(|cx| ShellRenderSnapshot::capture(&shell, cx));

    let sim_meta = if let Some(wien) = sim_idle_data {
        let engine_kind = wien.engine_kind;
        let worker_pid = wien.quick_worker_pid;
        // Wait for the initial debounced ERC on the open active document to complete so
        // ErcChanged cannot clear ResultsPanel after static Wien results are mounted.
        let mut waited_ms = 0u64;
        loop {
            let erc_done = cx.update(|cx| {
                shell.read(cx).workspace().is_some_and(|ws| {
                    let ws_ref = ws.read(cx);
                    let doc_pair = ws_ref.active_document().map(|d| {
                        let raw = d.read(cx).doc().read(cx);
                        (raw.lineage(), raw.revision())
                    });
                    ws_ref.sim_controller().is_some_and(|sc| {
                        let pair = sc.read(cx).erc_pair();
                        pair.is_some() && pair == doc_pair
                    })
                })
            });
            if erc_done {
                break;
            }
            if waited_ms >= 10_000 {
                return Err("sim-idle timed out waiting for initial debounced ERC".into());
            }
            cx.background_executor()
                .timer(Duration::from_millis(20))
                .await;
            waited_ms += 20;
        }
        let mount_res = cx.update_window(window, |_, window, cx| {
            mount_sim_idle_views(&shell, &wien, window, cx)
        });
        match mount_res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(e),
            Err(e) => return Err(format!("sim-idle mount window update failed: {e}")),
        }
        Some((engine_kind, worker_pid))
    } else {
        None
    };

    cx.background_executor().timer(config.settle).await;

    let startup_draws = draws(cx)?;
    let startup_snap = snap_renders(cx);
    let startup_sim = cx.update(|cx| SimIdleViewSnapshot::capture(&shell, cx));
    let start_cpu = sys::cpu_time();
    let start_wall = Instant::now();

    cx.background_executor()
        .timer(Duration::from_secs_f64(config.seconds))
        .await;

    let wall = start_wall.elapsed();
    let end_cpu = sys::cpu_time();
    let end_draws = draws(cx)?;
    let end_snap = snap_renders(cx);
    let end_sim = cx.update(|cx| SimIdleViewSnapshot::capture(&shell, cx));
    let delta = end_snap.delta(&startup_snap);

    let (
        modified_count,
        toast_count,
        autosave_timer_armed,
        toast_timer_armed,
        sim_idle_phase_idle,
        scope_open,
        results_open,
        fixed_sim_time_ms,
    ) = cx.update(|cx| {
        let Some(ws) = shell.read(cx).workspace() else {
            return (0usize, 0usize, false, false, false, false, false, None);
        };
        let ws_ref = ws.read(cx);
        let modified = ws_ref
            .documents()
            .iter()
            .filter(|d| d.read(cx).is_modified(cx))
            .count();
        let toasts = ws_ref
            .toast_layer()
            .map_or(0, |t| t.read(cx).toasts().len());
        let toast_timer = ws_ref
            .toast_layer()
            .is_some_and(|t| t.read(cx).has_active_timer());
        let phase_idle = ws_ref
            .sim_controller()
            .is_some_and(|sc| matches!(sc.read(cx).phase(), SimPhase::Idle));
        let scope_open = ws_ref
            .instrument_layer()
            .is_some_and(|l| l.read(cx).is_open(InstrumentKind::Oscilloscope));
        let results_open = ws_ref.docks().is_some_and(|d| d.results)
            && ws_ref
                .results_panel()
                .is_some_and(|r| r.read(cx).plot_model().is_some());
        let cmd_sim_time = ws_ref.command_state().and_then(|s| s.read(cx).sim_time_ms);
        let readout_sim_time = ws_ref.readouts().and_then(|r| r.read(cx).sim_time_ms());
        let fixed_sim_time = if cmd_sim_time == readout_sim_time {
            cmd_sim_time
        } else {
            None
        };
        (
            modified,
            toasts,
            ws_ref.has_active_autosave_timer(),
            toast_timer,
            phase_idle,
            scope_open,
            results_open,
            fixed_sim_time,
        )
    });

    let extra_sim_renders = if config.sim_idle {
        end_sim.extra_renders_since(startup_sim)
    } else {
        0
    };
    let mut metrics = Map::new();
    metrics.insert(
        "frames".into(),
        json!(end_draws.saturating_sub(startup_draws)),
    );
    metrics.insert(
        "renders".into(),
        json!(delta.total_view_renders() + extra_sim_renders),
    );
    if let (Some(a), Some(b)) = (start_cpu, end_cpu) {
        let percent = (b - a).as_secs_f64() / wall.as_secs_f64() * 100.0;
        metrics.insert("cpu_percent".into(), json!(round(percent)));
    }
    memory_metrics(&mut metrics);

    let environment = cx
        .update_window(window, |_, window, cx| environment(window, cx))
        .map_err(|e| e.to_string())?;

    let mut cfg = json!({
        "sheet": config.sheet.name(),
        "shell": true,
        "docs": config.docs,
        "modified": config.modified,
        "seconds": config.seconds,
        "settle_ms": config.settle.as_millis() as u64,
        "window_logical": [config.size.0, config.size.1],
    });
    if let Some((engine_kind, _)) = sim_meta {
        cfg["sim_idle"] = json!(true);
        cfg["engine"] = json!(sim_engine_name(engine_kind));
    }

    let mut report = json!({
        "schema": SCHEMA,
        "kind": "idle",
        "config": cfg,
        "environment": environment,
        "startup": {
            "frames": startup_draws,
            "renders": startup_snap.total_view_renders(),
        },
        "shell": {
            "docs": config.docs,
            "modified_docs": modified_count,
            "toasts": toast_count,
            "toast_timer_armed": toast_timer_armed,
            "autosave_timer_armed": autosave_timer_armed,
            "view_renders": delta.to_json(),
        },
        "measured_s": round(wall.as_secs_f64()),
        "metrics": metrics,
    });
    if let Some((engine_kind, worker_pid)) = sim_meta {
        let worker_orphan_alive = worker_pid.is_some_and(|pid| pid_is_alive(pid).unwrap_or(true));
        report["sim_idle"] = json!({
            "engine": sim_engine_name(engine_kind),
            "phase": if sim_idle_phase_idle { "idle" } else { "non-idle" },
            "fixed_sim_time_ms": fixed_sim_time_ms,
            "scope_open": scope_open,
            "results_open": results_open,
            "scope_ticks": end_sim.scope_ticks.saturating_sub(startup_sim.scope_ticks),
            "scope_paints": end_sim.scope_paints.saturating_sub(startup_sim.scope_paints),
            "scope_renders": end_sim.scope_renders.saturating_sub(startup_sim.scope_renders),
            "results_renders": end_sim.results_renders.saturating_sub(startup_sim.results_renders),
            "instrument_layer_renders": end_sim
                .inst_layer_renders
                .saturating_sub(startup_sim.inst_layer_renders),
            "worker_pid": worker_pid,
            "worker_orphan_alive": worker_orphan_alive,
        });
    }
    Ok(report)
}

// ---- bench ui (UB2 tabs, UB6 tabs, UB9 memory, UB10 open/save/autosave) --------------------

/// Runs `bench ui --sheet S --script open|save|autosave|tabs|menus|panels|chrome-hover|resize|theme|
/// popovers|dialogs|instrument-drag|sim-live`.
pub fn run_ui(config: UiConfig) -> Result<Value, String> {
    let config = config.validate()?;
    let timeout_secs = match config.script {
        UiScript::Open => 120 + u64::from(config.iterations + config.warmup) * 15,
        UiScript::Save | UiScript::Autosave => {
            120 + u64::from(config.iterations + config.warmup) * 10
        }
        UiScript::Tabs => 120 + u64::from(config.iterations + config.warmup) * 2,
        UiScript::Menus
        | UiScript::Panels
        | UiScript::ChromeHover
        | UiScript::Resize
        | UiScript::Popovers
        | UiScript::Dialogs
        | UiScript::InstrumentDrag => 60 + u64::from(config.iterations + config.warmup) / 10,
        UiScript::Theme => 120 + u64::from(config.iterations + config.warmup) / 10,
        UiScript::InstrumentAnim => {
            120 + (u64::from(config.iterations) + u64::from(config.warmup)) / 5
        }
        UiScript::SimLive => 120 + u64::from(config.iterations + config.warmup) / 5,
    };
    watchdog("ui", Duration::from_secs(timeout_secs));
    match config.script {
        UiScript::Open => run_open(config),
        UiScript::Save => run_save(config),
        UiScript::Autosave => run_autosave(config),
        UiScript::Tabs => run_tabs(config),
        UiScript::Menus
        | UiScript::Panels
        | UiScript::ChromeHover
        | UiScript::Resize
        | UiScript::Popovers
        | UiScript::Dialogs
        | UiScript::InstrumentDrag => run_chrome(config),
        UiScript::Theme => run_theme(config),
        UiScript::InstrumentAnim => crate::instrument_anim::run_instrument_anim(config),
        UiScript::SimLive => run_sim_live(config),
    }
}

pub(crate) fn schedule_driver<D: 'static>(
    window: &Window,
    driver: Rc<RefCell<D>>,
    step_fn: fn(&mut D, &mut Window, &mut App) -> bool,
) {
    window.on_next_frame(move |window, cx| {
        let keep_going = step_fn(&mut driver.borrow_mut(), window, cx);
        if keep_going {
            schedule_driver(window, driver, step_fn);
        }
    });
}

// ---- Script: open (UB10) -------------------------------------------------------------------

enum OpenPhase {
    Startup(u32),
    KickOff {
        iteration: u32,
        measured: bool,
    },
    WaitReady {
        iteration: u32,
        measured: bool,
        started: Instant,
        last_step_at: Instant,
        max_step_gap_ms: f64,
        ui_call_ms: f64,
        span_start: Box<FrameDurationSnapshot>,
        frames_during_load: u64,
    },
    SettleAfterReady {
        iteration: u32,
        measured: bool,
        load_wall_ms: f64,
        last_step_at: Instant,
        max_step_gap_ms: f64,
        ui_call_ms: f64,
        span_start: Box<FrameDurationSnapshot>,
        frames_during_load: u64,
        loaded_doc: Entity<Document>,
    },
    Done,
}

struct OpenDriver {
    config: UiConfig,
    ws: Entity<Workspace>,
    recovery_dir: PathBuf,
    fixture_path: PathBuf,
    fixture_bytes: usize,
    expected_parts: usize,
    expected_nets: usize,
    phase: OpenPhase,
    acc: FrameAccumulator,
    ui_stall_ms: Vec<f64>,
    load_wall_ms: Vec<f64>,
    step_gap_ms: Vec<f64>,
    max_ui_call_ms: f64,
    max_step_gap_ms: f64,
    frames_during_load: Vec<u64>,
    started: Instant,
    outcome: Outcome,
}

impl OpenDriver {
    fn step(&mut self, window: &mut Window, cx: &mut App) -> bool {
        match std::mem::replace(&mut self.phase, OpenPhase::Done) {
            OpenPhase::Startup(remaining) => {
                if remaining > 0 {
                    self.phase = OpenPhase::Startup(remaining - 1);
                    self.ws.update(cx, |_, cx| cx.notify());
                    return true;
                }
                let first_measured = self.config.warmup == 0;
                self.phase = OpenPhase::KickOff {
                    iteration: 0,
                    measured: first_measured,
                };
                self.ws.update(cx, |_, cx| cx.notify());
                true
            }
            OpenPhase::KickOff {
                iteration,
                measured,
            } => {
                let span_start = Box::new(window.frame_duration_snapshot());
                let t0 = Instant::now();
                self.ws.update(cx, |ws, cx| {
                    ws.open_paths(vec![self.fixture_path.clone()], window, cx);
                });
                let now = Instant::now();
                let ui_call_ms = now.duration_since(t0).as_secs_f64() * 1000.0;
                self.phase = OpenPhase::WaitReady {
                    iteration,
                    measured,
                    started: t0,
                    last_step_at: now,
                    max_step_gap_ms: ui_call_ms,
                    ui_call_ms,
                    span_start,
                    frames_during_load: 0,
                };
                true
            }
            OpenPhase::WaitReady {
                iteration,
                measured,
                started,
                last_step_at,
                mut max_step_gap_ms,
                ui_call_ms,
                span_start,
                mut frames_during_load,
            } => {
                let now = Instant::now();
                let gap_ms = now.duration_since(last_step_at).as_secs_f64() * 1000.0;
                if measured {
                    self.step_gap_ms.push(gap_ms);
                }
                max_step_gap_ms = max_step_gap_ms.max(gap_ms);

                if let Some(err) = self.ws.read(cx).last_file_error() {
                    return self.fail(
                        format!("open failed: {} ({})", err.title, err.reason),
                        window,
                    );
                }
                let active = self.ws.read(cx).active_document().cloned();
                let Some(doc_handle) = active else {
                    return self.fail("open lost active document".into(), window);
                };
                match doc_handle.read(cx).state() {
                    DocState::Loading => {
                        frames_during_load += 1;
                        self.phase = OpenPhase::WaitReady {
                            iteration,
                            measured,
                            started,
                            last_step_at: now,
                            max_step_gap_ms,
                            ui_call_ms,
                            span_start,
                            frames_during_load,
                        };
                        // Keep the UI thread actively pumping frames while the background load runs.
                        self.ws.update(cx, |_, cx| cx.notify());
                        true
                    }
                    DocState::Ready => {
                        let load_wall_ms = started.elapsed().as_secs_f64() * 1000.0;
                        let (parts, nets) = doc_handle.read(cx).counts(cx);
                        if parts != self.expected_parts || nets != self.expected_nets {
                            return self.fail(
                                format!(
                                    "opened doc counts ({parts}, {nets}) != expected ({}, {})",
                                    self.expected_parts, self.expected_nets
                                ),
                                window,
                            );
                        }
                        self.phase = OpenPhase::SettleAfterReady {
                            iteration,
                            measured,
                            load_wall_ms,
                            last_step_at: now,
                            max_step_gap_ms,
                            ui_call_ms,
                            span_start,
                            frames_during_load,
                            loaded_doc: doc_handle,
                        };
                        self.ws.update(cx, |_, cx| cx.notify());
                        true
                    }
                    other => self.fail(
                        format!("unexpected doc state during open: {other:?}"),
                        window,
                    ),
                }
            }
            OpenPhase::SettleAfterReady {
                iteration,
                measured,
                load_wall_ms,
                last_step_at,
                mut max_step_gap_ms,
                ui_call_ms,
                span_start,
                frames_during_load,
                loaded_doc,
            } => {
                let now = Instant::now();
                let gap_ms = now.duration_since(last_step_at).as_secs_f64() * 1000.0;
                if measured {
                    self.step_gap_ms.push(gap_ms);
                }
                max_step_gap_ms = max_step_gap_ms.max(gap_ms);

                let span_end = window.frame_duration_snapshot();
                if measured {
                    match self.acc.record_span(&span_start, &span_end) {
                        Ok(span) => {
                            let iter_stall = ui_call_ms.max(span.max_frame_ms).max(max_step_gap_ms);
                            self.ui_stall_ms.push(iter_stall);
                            self.load_wall_ms.push(load_wall_ms);
                            self.max_ui_call_ms = self.max_ui_call_ms.max(ui_call_ms);
                            self.max_step_gap_ms = self.max_step_gap_ms.max(max_step_gap_ms);
                            self.frames_during_load.push(frames_during_load);
                        }
                        Err(e) => return self.fail(e, window),
                    }
                }
                let total = self.config.warmup + self.config.iterations;
                let next_iter = iteration + 1;
                if next_iter >= total {
                    // Keep the last opened doc mounted while capturing memory metrics.
                    let report = self.build_report(window, cx);
                    *self.outcome.borrow_mut() = Some(report);
                    self.ws.update(cx, |ws, cx| {
                        ws.force_close_document(&loaded_doc, window, cx);
                    });
                    window.on_next_frame(|_, cx| cx.quit());
                    return false;
                }
                self.ws.update(cx, |ws, cx| {
                    ws.force_close_document(&loaded_doc, window, cx);
                });
                self.phase = OpenPhase::KickOff {
                    iteration: next_iter,
                    measured: next_iter >= self.config.warmup,
                };
                true
            }
            OpenPhase::Done => false,
        }
    }

    fn fail(&mut self, error: String, window: &Window) -> bool {
        *self.outcome.borrow_mut() = Some(Err(error));
        window.on_next_frame(|_, cx| cx.quit());
        false
    }

    fn build_report(&mut self, window: &Window, cx: &mut App) -> Result<Value, String> {
        let mut metrics = Map::new();
        let present_max_ms = if self.acc.present_interval.is_empty() {
            0.0
        } else {
            self.acc.present_interval.max() as f64 / 1e6
        };
        let extra_max = self
            .max_ui_call_ms
            .max(self.max_step_gap_ms)
            .max(present_max_ms);
        let mut warnings = self.acc.write_metrics(&mut metrics, window, cx, extra_max);
        if !recovery_dir_is_empty(&self.recovery_dir) {
            warnings.push("unexpected recovery files written during open script".into());
        }
        insert_summary(
            &mut metrics,
            "step_gap_ms",
            Summary::from_samples(&mut self.step_gap_ms),
        );
        insert_summary(
            &mut metrics,
            "ui_stall_ms",
            Summary::from_samples(&mut self.ui_stall_ms),
        );
        insert_summary(
            &mut metrics,
            "load_wall_ms",
            Summary::from_samples(&mut self.load_wall_ms),
        );
        memory_metrics(&mut metrics);

        let min_frames_during_load = self.frames_during_load.iter().copied().min().unwrap_or(0);
        let max_frames_during_load = self.frames_during_load.iter().copied().max().unwrap_or(0);

        Ok(json!({
            "schema": SCHEMA,
            "kind": "ui",
            "config": self.config.to_json(),
            "environment": environment(window, cx),
            "frames": {
                "drawn": self.acc.draw.len(),
                "on_time": self.acc.on_time,
                "late": self.acc.late,
                "unmeasured": self.acc.unmeasured,
                "wall_s": round(self.started.elapsed().as_secs_f64()),
            },
            "details": {
                "fixture_bytes": self.fixture_bytes,
                "parts": self.expected_parts,
                "nets": self.expected_nets,
                "iterations_completed": self.load_wall_ms.len(),
                "frames_during_load_min": min_frames_during_load,
                "frames_during_load_max": max_frames_during_load,
            },
            "warnings": warnings,
            "metrics": metrics,
        }))
    }
}

fn run_open(config: UiConfig) -> Result<Value, String> {
    let state = Rc::new(TempStateDir::new("ui-open")?);
    let doc = build_doc(config.sheet, 0)?;
    let expected_parts = doc.part_count();
    let expected_nets = doc.net_count();
    let (bytes, _) = files::serialize_doc(&doc).map_err(|e| format!("serialize fixture: {e}"))?;
    let fixture_bytes = bytes.len();
    let fixture_path = state.root().join("open-fixture.omnia");
    files::save_bytes(&fixture_path, &bytes).map_err(|e| format!("write fixture: {e}"))?;
    drop(doc);

    let state_for_app = state.clone();
    let recovery_dir = state.recovery_dir();
    let result = run_shell_app("ui open", state.clone(), move |cx, outcome| {
        install_shell_globals(&state_for_app, false, cx)?;
        let options = shell_window_options(config.size, cx, true);
        let ws_slot: Rc<RefCell<Option<Entity<Workspace>>>> = Rc::new(RefCell::new(None));
        let ws_out = ws_slot.clone();

        cx.open_window(options, move |window, cx| {
            #[cfg(not(target_os = "linux"))]
            window.resize(size(px(config.size.0), px(config.size.1)));
            let ws = cx.new(|cx| Workspace::new(None).with_sheet(cx));
            let shell = cx.new(|cx| Shell::new(ws.clone(), window, cx));
            *ws_out.borrow_mut() = Some(ws.clone());

            let driver = Rc::new(RefCell::new(OpenDriver {
                config,
                ws,
                recovery_dir,
                fixture_path,
                fixture_bytes,
                expected_parts,
                expected_nets,
                phase: OpenPhase::Startup(3),
                acc: FrameAccumulator::new(),
                ui_stall_ms: Vec::with_capacity(config.iterations as usize),
                load_wall_ms: Vec::with_capacity(config.iterations as usize),
                step_gap_ms: Vec::with_capacity((config.iterations as usize) * 8),
                max_ui_call_ms: 0.0,
                max_step_gap_ms: 0.0,
                frames_during_load: Vec::with_capacity(config.iterations as usize),
                started: Instant::now(),
                outcome,
            }));
            schedule_driver(window, driver, OpenDriver::step);
            shell
        })
        .map_err(|e| format!("open shell window: {e}"))?;
        cx.activate(true);
        Ok(())
    });
    drop(state);
    result
}

// ---- Script: save (UB10) -------------------------------------------------------------------

enum SavePhase {
    Startup(u32),
    PrepareDirty {
        iteration: u32,
        measured: bool,
    },
    KickSave {
        iteration: u32,
        measured: bool,
    },
    WaitSaved {
        iteration: u32,
        measured: bool,
        started: Instant,
        ui_stall_ms: f64,
        span_start: FrameDurationSnapshot,
    },
    SettleAfterSave {
        iteration: u32,
        measured: bool,
        save_wall_ms: f64,
        ui_stall_ms: f64,
        span_start: FrameDurationSnapshot,
    },
    Done,
}

struct SaveDriver {
    config: UiConfig,
    ws: Entity<Workspace>,
    recovery_dir: PathBuf,
    doc_handle: Entity<Document>,
    target_path: PathBuf,
    parts: usize,
    nets: usize,
    saved_bytes: u64,
    phase: SavePhase,
    acc: FrameAccumulator,
    ui_stall_ms: Vec<f64>,
    save_wall_ms: Vec<f64>,
    max_ui_stall_ms: f64,
    started: Instant,
    outcome: Outcome,
}

impl SaveDriver {
    fn step(&mut self, window: &mut Window, cx: &mut App) -> bool {
        match std::mem::replace(&mut self.phase, SavePhase::Done) {
            SavePhase::Startup(remaining) => {
                if remaining > 0 {
                    self.phase = SavePhase::Startup(remaining - 1);
                    self.ws.update(cx, |_, cx| cx.notify());
                    return true;
                }
                self.phase = SavePhase::PrepareDirty {
                    iteration: 0,
                    measured: self.config.warmup == 0,
                };
                self.ws.update(cx, |_, cx| cx.notify());
                true
            }
            SavePhase::PrepareDirty {
                iteration,
                measured,
            } => {
                // Keep document size constant across iterations: iteration 0 already has the
                // setup dirty label; subsequent iterations alternate undo/redo so cursor != saved.
                if iteration > 0 {
                    let do_undo = iteration % 2 == 1;
                    if let Err(e) = toggle_undo_redo_dirty(&self.doc_handle, do_undo, cx) {
                        return self.fail(e, window);
                    }
                }
                if !self.doc_handle.read(cx).is_modified(cx) {
                    return self.fail(
                        format!("save iteration {iteration}: document is not modified"),
                        window,
                    );
                }
                if let Some(bar) = self.ws.read(cx).status_bar().cloned() {
                    bar.update(cx, |bar, cx| bar.clear_message(cx));
                }
                self.phase = SavePhase::KickSave {
                    iteration,
                    measured,
                };
                self.ws.update(cx, |_, cx| cx.notify());
                true
            }
            SavePhase::KickSave {
                iteration,
                measured,
            } => {
                let span_start = window.frame_duration_snapshot();
                let t0 = Instant::now();
                self.ws.update(cx, |ws, cx| ws.save_active(window, cx));
                let ui_stall_ms = t0.elapsed().as_secs_f64() * 1000.0;
                self.phase = SavePhase::WaitSaved {
                    iteration,
                    measured,
                    started: t0,
                    ui_stall_ms,
                    span_start,
                };
                self.ws.update(cx, |_, cx| cx.notify());
                true
            }
            SavePhase::WaitSaved {
                iteration,
                measured,
                started,
                ui_stall_ms,
                span_start,
            } => {
                if let Some(err) = self.ws.read(cx).last_file_error() {
                    return self.fail(
                        format!("save failed: {} ({})", err.title, err.reason),
                        window,
                    );
                }
                let (state, modified) = {
                    let d = self.doc_handle.read(cx);
                    (d.state(), d.is_modified(cx))
                };
                if state == DocState::Saving || modified {
                    self.phase = SavePhase::WaitSaved {
                        iteration,
                        measured,
                        started,
                        ui_stall_ms,
                        span_start,
                    };
                    self.ws.update(cx, |_, cx| cx.notify());
                    return true;
                }
                if state != DocState::Ready {
                    return self.fail(
                        format!("unexpected doc state after save: {state:?}"),
                        window,
                    );
                }
                let save_wall_ms = started.elapsed().as_secs_f64() * 1000.0;
                match std::fs::metadata(&self.target_path) {
                    Ok(meta) if meta.len() > 0 => self.saved_bytes = meta.len(),
                    Ok(_) => return self.fail("saved file is empty".into(), window),
                    Err(e) => return self.fail(format!("stat saved file: {e}"), window),
                }
                self.phase = SavePhase::SettleAfterSave {
                    iteration,
                    measured,
                    save_wall_ms,
                    ui_stall_ms,
                    span_start,
                };
                self.ws.update(cx, |_, cx| cx.notify());
                true
            }
            SavePhase::SettleAfterSave {
                iteration,
                measured,
                save_wall_ms,
                ui_stall_ms,
                span_start,
            } => {
                let span_end = window.frame_duration_snapshot();
                if measured {
                    if let Err(e) = self.acc.record_span(&span_start, &span_end) {
                        return self.fail(e, window);
                    }
                    self.ui_stall_ms.push(ui_stall_ms);
                    self.save_wall_ms.push(save_wall_ms);
                    self.max_ui_stall_ms = self.max_ui_stall_ms.max(ui_stall_ms);
                }
                let total = self.config.warmup + self.config.iterations;
                let next_iter = iteration + 1;
                if next_iter >= total {
                    let report = self.build_report(window, cx);
                    *self.outcome.borrow_mut() = Some(report);
                    window.on_next_frame(|_, cx| cx.quit());
                    return false;
                }
                self.phase = SavePhase::PrepareDirty {
                    iteration: next_iter,
                    measured: next_iter >= self.config.warmup,
                };
                self.ws.update(cx, |_, cx| cx.notify());
                true
            }
            SavePhase::Done => false,
        }
    }

    fn fail(&mut self, error: String, window: &Window) -> bool {
        *self.outcome.borrow_mut() = Some(Err(error));
        window.on_next_frame(|_, cx| cx.quit());
        false
    }

    fn build_report(&mut self, window: &Window, cx: &mut App) -> Result<Value, String> {
        let mut metrics = Map::new();
        let mut warnings = self
            .acc
            .write_metrics(&mut metrics, window, cx, self.max_ui_stall_ms);
        if !recovery_dir_is_empty(&self.recovery_dir) {
            warnings.push("unexpected recovery files written during save script".into());
        }
        insert_summary(
            &mut metrics,
            "ui_stall_ms",
            Summary::from_samples(&mut self.ui_stall_ms),
        );
        insert_summary(
            &mut metrics,
            "save_wall_ms",
            Summary::from_samples(&mut self.save_wall_ms),
        );
        memory_metrics(&mut metrics);

        Ok(json!({
            "schema": SCHEMA,
            "kind": "ui",
            "config": self.config.to_json(),
            "environment": environment(window, cx),
            "frames": {
                "drawn": self.acc.draw.len(),
                "on_time": self.acc.on_time,
                "late": self.acc.late,
                "unmeasured": self.acc.unmeasured,
                "wall_s": round(self.started.elapsed().as_secs_f64()),
            },
            "details": {
                "saved_bytes": self.saved_bytes,
                "parts": self.parts,
                "nets": self.nets,
                "iterations_completed": self.ui_stall_ms.len(),
            },
            "warnings": warnings,
            "metrics": metrics,
        }))
    }
}

fn run_save(config: UiConfig) -> Result<Value, String> {
    let state = Rc::new(TempStateDir::new("ui-save")?);
    let doc = build_doc(config.sheet, 0)?;
    let parts = doc.part_count();
    let nets = doc.net_count();
    let target_path = state.root().join("save-target.omnia");

    let state_for_app = state.clone();
    let recovery_dir = state.recovery_dir();
    let result = run_shell_app("ui save", state.clone(), move |cx, outcome| {
        install_shell_globals(&state_for_app, false, cx)?;
        let options = shell_window_options(config.size, cx, true);
        let mut doc_opt = Some(doc);

        cx.open_window(options, move |window, cx| {
            #[cfg(not(target_os = "linux"))]
            window.resize(size(px(config.size.0), px(config.size.1)));
            let ws = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
            let shell = cx.new(|cx| Shell::new(ws.clone(), window, cx));

            let doc_entity = cx.new(|_| doc_opt.take().expect("doc built once"));
            let name = Document::name_for_path(&target_path);
            let doc_handle = ws
                .update(cx, |ws, cx| {
                    ws.open_doc(doc_entity, Some(target_path.clone()), name, window, cx)
                })
                .expect("workspace mounts document");
            if let Err(err) = apply_dirty_edit(&doc_handle, "SAVE_DIRTY", cx) {
                *outcome.borrow_mut() = Some(Err(err));
                window.on_next_frame(|_, cx| cx.quit());
                return shell;
            }

            let driver = Rc::new(RefCell::new(SaveDriver {
                config,
                ws,
                recovery_dir,
                doc_handle,
                target_path,
                parts,
                nets,
                saved_bytes: 0,
                phase: SavePhase::Startup(3),
                acc: FrameAccumulator::new(),
                ui_stall_ms: Vec::with_capacity(config.iterations as usize),
                save_wall_ms: Vec::with_capacity(config.iterations as usize),
                max_ui_stall_ms: 0.0,
                started: Instant::now(),
                outcome,
            }));
            schedule_driver(window, driver, SaveDriver::step);
            shell
        })
        .map_err(|e| format!("open shell window: {e}"))?;
        cx.activate(true);
        Ok(())
    });
    drop(state);
    result
}

// ---- Script: autosave (UB10) ---------------------------------------------------------------

struct AutosaveBgResult {
    recovery_id: String,
    lock: Option<File>,
    bytes_written: usize,
    result: Result<bool, String>,
}

enum AutosavePhase {
    Startup(u32),
    CheckGestureGuard,
    KickAutosave {
        iteration: u32,
        measured: bool,
    },
    WaitWritten {
        iteration: u32,
        measured: bool,
        started: Instant,
        ui_stall_ms: f64,
        span_start: FrameDurationSnapshot,
        slot: Rc<RefCell<Option<AutosaveBgResult>>>,
    },
    SettleAfterWrite {
        iteration: u32,
        measured: bool,
        autosave_wall_ms: f64,
        ui_stall_ms: f64,
        span_start: FrameDurationSnapshot,
    },
    VerifyCleanDisarm,
    Done,
}

struct AutosaveDriver {
    config: UiConfig,
    ws: Entity<Workspace>,
    doc_handle: Entity<Document>,
    recovery_dir: PathBuf,
    parts: usize,
    nets: usize,
    recovery_bytes: usize,
    gesture_predicate_active_during_drag: bool,
    timer_armed_while_dirty: bool,
    phase: AutosavePhase,
    acc: FrameAccumulator,
    ui_stall_ms: Vec<f64>,
    autosave_wall_ms: Vec<f64>,
    max_ui_stall_ms: f64,
    started: Instant,
    outcome: Outcome,
}

impl AutosaveDriver {
    fn step(&mut self, window: &mut Window, cx: &mut App) -> bool {
        match std::mem::replace(&mut self.phase, AutosavePhase::Done) {
            AutosavePhase::Startup(remaining) => {
                if remaining > 0 {
                    self.phase = AutosavePhase::Startup(remaining - 1);
                    self.ws.update(cx, |_, cx| cx.notify());
                    return true;
                }
                // Record UINV9/UD9 timer arm status instead of aborting the campaign on false so
                // summarize.py can emit an explicit FAIL verdict.
                self.timer_armed_while_dirty = self.ws.read(cx).has_active_autosave_timer();
                self.phase = AutosavePhase::CheckGestureGuard;
                self.ws.update(cx, |_, cx| cx.notify());
                true
            }
            AutosavePhase::CheckGestureGuard => {
                // Verify the public gesture predicate `canvas_has_active_gesture` turns true
                // during a live middle-mouse drag and returns false on release (the full 60 s
                // timer deferral during gestures is proved by U2.7's fake-clock tests in
                // `omnia-app/src/recovery.rs`).
                let canvas = self.doc_handle.read(cx).canvas().clone();
                let viewport = canvas.read(cx).viewport();
                if f32::from(viewport.size.width) <= 0.0 || f32::from(viewport.size.height) <= 0.0 {
                    return self.fail("autosave canvas viewport was not laid out".into(), window);
                }
                let center = point(
                    viewport.origin.x + viewport.size.width * 0.5,
                    viewport.origin.y + viewport.size.height * 0.5,
                );
                let before = canvas_has_active_gesture(canvas.read(cx), cx);
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Middle,
                        position: center,
                        modifiers: Modifiers::none(),
                        click_count: 1,
                        first_mouse: false,
                    }),
                    cx,
                );
                let during = canvas_has_active_gesture(canvas.read(cx), cx);
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Middle,
                        position: center,
                        modifiers: Modifiers::none(),
                        click_count: 1,
                    }),
                    cx,
                );
                let after = canvas_has_active_gesture(canvas.read(cx), cx);
                self.gesture_predicate_active_during_drag = !before && during && !after;
                self.phase = AutosavePhase::KickAutosave {
                    iteration: 0,
                    measured: self.config.warmup == 0,
                };
                self.ws.update(cx, |_, cx| cx.notify());
                true
            }
            AutosavePhase::KickAutosave {
                iteration,
                measured,
            } => {
                let span_start = window.frame_duration_snapshot();
                let t0 = Instant::now();

                // Times the public UI-thread autosave serialization + recovery-write path
                // (`canvas_has_active_gesture`, `files::serialize_doc`, `RecoveryMeta`, background
                // `try_lock_recovery_id` + `write_recovery_copy`). `AutosaveState::on_timer` is
                // `pub(crate)` and runs on UK12's 60 s timer; its multi-document scheduling,
                // input-idle deferral, and failure-toast coalescing are verified by U2.7's
                // fake-clock tests (see Deviations in `docs/measurements/U2.8.md`).
                let doc = self.doc_handle.read(cx);
                if canvas_has_active_gesture(doc.canvas().read(cx), cx) {
                    return self.fail(
                        "unexpected active gesture during autosave iteration".into(),
                        window,
                    );
                }
                let doc_entity = doc.doc().clone();
                let origin = match doc.path() {
                    Some(p) => RecoveryOrigin::Path(p.to_path_buf()),
                    None => RecoveryOrigin::Untitled,
                };
                let display_name = doc.name().to_string();
                let serialized = files::serialize_doc(doc_entity.read(cx));
                let (doc_bytes, _) = match serialized {
                    Ok(pair) => pair,
                    Err(e) => return self.fail(format!("autosave serialize failed: {e}"), window),
                };
                let bytes_len = doc_bytes.len();
                let recovery_id = next_recovery_id();
                let meta = RecoveryMeta {
                    origin,
                    display_name,
                    saved_at: SystemTime::now(),
                };
                let dir = self.recovery_dir.clone();
                let slot: Rc<RefCell<Option<AutosaveBgResult>>> = Rc::new(RefCell::new(None));
                let slot_bg = slot.clone();
                cx.spawn(async move |cx| {
                    let cancelled = AtomicBool::new(false);
                    let id_bg = recovery_id.clone();
                    let dir_bg = dir.clone();
                    let bg_out = cx
                        .background_executor()
                        .spawn(async move {
                            let lock = match try_lock_recovery_id(&dir_bg, &id_bg) {
                                Ok(Some(f)) => Some(f),
                                Ok(None) => {
                                    return AutosaveBgResult {
                                        recovery_id: id_bg,
                                        lock: None,
                                        bytes_written: 0,
                                        result: Err("recovery id lock unexpectedly held".into()),
                                    };
                                }
                                Err(e) => {
                                    return AutosaveBgResult {
                                        recovery_id: id_bg,
                                        lock: None,
                                        bytes_written: 0,
                                        result: Err(format!("lock recovery id: {e}")),
                                    };
                                }
                            };
                            let write_res =
                                write_recovery_copy(&dir_bg, &id_bg, &doc_bytes, &meta, &cancelled)
                                    .map_err(|e| format!("write recovery copy: {e}"));
                            AutosaveBgResult {
                                recovery_id: id_bg,
                                lock,
                                bytes_written: bytes_len,
                                result: write_res,
                            }
                        })
                        .await;
                    *slot_bg.borrow_mut() = Some(bg_out);
                })
                .detach();

                let ui_stall_ms = t0.elapsed().as_secs_f64() * 1000.0;
                self.phase = AutosavePhase::WaitWritten {
                    iteration,
                    measured,
                    started: t0,
                    ui_stall_ms,
                    span_start,
                    slot,
                };
                self.ws.update(cx, |_, cx| cx.notify());
                true
            }
            AutosavePhase::WaitWritten {
                iteration,
                measured,
                started,
                ui_stall_ms,
                span_start,
                slot,
            } => {
                let done = slot.borrow_mut().take();
                let Some(bg) = done else {
                    self.phase = AutosavePhase::WaitWritten {
                        iteration,
                        measured,
                        started,
                        ui_stall_ms,
                        span_start,
                        slot,
                    };
                    self.ws.update(cx, |_, cx| cx.notify());
                    return true;
                };
                let autosave_wall_ms = started.elapsed().as_secs_f64() * 1000.0;
                let (doc_path, meta_path) =
                    recovery::recovery_paths(&self.recovery_dir, &bg.recovery_id);
                let ok_files = doc_path.is_file() && meta_path.is_file();
                // Release lock before deleting files so Windows can remove the lock file.
                drop(bg.lock);
                delete_recovery_files(&self.recovery_dir, &bg.recovery_id);

                match bg.result {
                    Ok(true) if ok_files => self.recovery_bytes = bg.bytes_written,
                    Ok(true) => {
                        return self
                            .fail("recovery pair missing on disk after write".into(), window);
                    }
                    Ok(false) => {
                        return self.fail("autosave write unexpectedly cancelled".into(), window);
                    }
                    Err(e) => return self.fail(e, window),
                }

                self.phase = AutosavePhase::SettleAfterWrite {
                    iteration,
                    measured,
                    autosave_wall_ms,
                    ui_stall_ms,
                    span_start,
                };
                self.ws.update(cx, |_, cx| cx.notify());
                true
            }
            AutosavePhase::SettleAfterWrite {
                iteration,
                measured,
                autosave_wall_ms,
                ui_stall_ms,
                span_start,
            } => {
                let span_end = window.frame_duration_snapshot();
                if measured {
                    if let Err(e) = self.acc.record_span(&span_start, &span_end) {
                        return self.fail(e, window);
                    }
                    self.ui_stall_ms.push(ui_stall_ms);
                    self.autosave_wall_ms.push(autosave_wall_ms);
                    self.max_ui_stall_ms = self.max_ui_stall_ms.max(ui_stall_ms);
                }
                let total = self.config.warmup + self.config.iterations;
                let next_iter = iteration + 1;
                if next_iter >= total {
                    // Transition doc clean; verify UINV9 timer disarm on the next frame after
                    // GPUI flushes the `DocumentEvent::Modified(false)` subscription to Workspace.
                    self.doc_handle.update(cx, |doc, cx| doc.mark_saved(cx));
                    self.phase = AutosavePhase::VerifyCleanDisarm;
                    self.ws.update(cx, |_, cx| cx.notify());
                    return true;
                }
                self.phase = AutosavePhase::KickAutosave {
                    iteration: next_iter,
                    measured: next_iter >= self.config.warmup,
                };
                self.ws.update(cx, |_, cx| cx.notify());
                true
            }
            AutosavePhase::VerifyCleanDisarm => {
                let report = self.build_report(window, cx);
                *self.outcome.borrow_mut() = Some(report);
                window.on_next_frame(|_, cx| cx.quit());
                false
            }
            AutosavePhase::Done => false,
        }
    }

    fn fail(&mut self, error: String, window: &Window) -> bool {
        *self.outcome.borrow_mut() = Some(Err(error));
        window.on_next_frame(|_, cx| cx.quit());
        false
    }

    fn build_report(&mut self, window: &Window, cx: &mut App) -> Result<Value, String> {
        let mut metrics = Map::new();
        let warnings = self
            .acc
            .write_metrics(&mut metrics, window, cx, self.max_ui_stall_ms);
        insert_summary(
            &mut metrics,
            "ui_stall_ms",
            Summary::from_samples(&mut self.ui_stall_ms),
        );
        insert_summary(
            &mut metrics,
            "autosave_wall_ms",
            Summary::from_samples(&mut self.autosave_wall_ms),
        );
        memory_metrics(&mut metrics);

        // Record UINV9 clean-document timer disarm status so summarize.py emits FAIL on false
        // instead of aborting the campaign as INCOMPLETE.
        let timer_cleared = !self.ws.read(cx).has_active_autosave_timer();

        Ok(json!({
            "schema": SCHEMA,
            "kind": "ui",
            "config": self.config.to_json(),
            "environment": environment(window, cx),
            "frames": {
                "drawn": self.acc.draw.len(),
                "on_time": self.acc.on_time,
                "late": self.acc.late,
                "unmeasured": self.acc.unmeasured,
                "wall_s": round(self.started.elapsed().as_secs_f64()),
            },
            "details": {
                "recovery_bytes": self.recovery_bytes,
                "parts": self.parts,
                "nets": self.nets,
                "gesture_predicate_active_during_drag": self.gesture_predicate_active_during_drag,
                "autosave_timer_armed_while_dirty": self.timer_armed_while_dirty,
                "autosave_timer_cleared_after_clean": timer_cleared,
                "iterations_completed": self.ui_stall_ms.len(),
            },
            "warnings": warnings,
            "metrics": metrics,
        }))
    }
}

fn run_autosave(config: UiConfig) -> Result<Value, String> {
    let state = Rc::new(TempStateDir::new("ui-autosave")?);
    let recovery_dir = state.recovery_dir();
    let doc = build_doc(config.sheet, 0)?;
    let parts = doc.part_count();
    let nets = doc.net_count();

    let state_for_app = state.clone();
    let result = run_shell_app("ui autosave", state.clone(), move |cx, outcome| {
        install_shell_globals(&state_for_app, true, cx)?;
        let options = shell_window_options(config.size, cx, true);
        let mut doc_opt = Some(doc);

        cx.open_window(options, move |window, cx| {
            #[cfg(not(target_os = "linux"))]
            window.resize(size(px(config.size.0), px(config.size.1)));
            let ws = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
            let shell = cx.new(|cx| Shell::new(ws.clone(), window, cx));

            let doc_entity = cx.new(|_| doc_opt.take().expect("doc built once"));
            let doc_handle = ws
                .update(cx, |ws, cx| {
                    ws.open_doc(doc_entity, None, "AutosaveBench".into(), window, cx)
                })
                .expect("workspace mounts document");
            if let Err(err) = apply_dirty_edit(&doc_handle, "AUTOSAVE_DIRTY", cx) {
                *outcome.borrow_mut() = Some(Err(err));
                window.on_next_frame(|_, cx| cx.quit());
                return shell;
            }

            let driver = Rc::new(RefCell::new(AutosaveDriver {
                config,
                ws,
                doc_handle,
                recovery_dir,
                parts,
                nets,
                recovery_bytes: 0,
                gesture_predicate_active_during_drag: false,
                timer_armed_while_dirty: false,
                phase: AutosavePhase::Startup(3),
                acc: FrameAccumulator::new(),
                ui_stall_ms: Vec::with_capacity(config.iterations as usize),
                autosave_wall_ms: Vec::with_capacity(config.iterations as usize),
                max_ui_stall_ms: 0.0,
                started: Instant::now(),
                outcome,
            }));
            schedule_driver(window, driver, AutosaveDriver::step);
            shell
        })
        .map_err(|e| format!("open shell window: {e}"))?;
        cx.activate(true);
        Ok(())
    });
    drop(state);
    result
}

// ---- Script: tabs (UB2 / UB6 / UB9 / UINV8) ------------------------------------------------

enum TabsPhase {
    Startup(u32),
    ActivateForSeed(usize),
    ApplySeed(usize),
    CaptureOracle,
    Switching {
        step: u32,
        baseline: Option<Box<FrameDurationSnapshot>>,
        sheet_paints_start: u64,
    },
    Done,
}

struct TabsDriver {
    config: UiConfig,
    ws: Entity<Workspace>,
    recovery_dir: PathBuf,
    docs: Vec<Entity<Document>>,
    oracle: Vec<DocStateOracle>,
    phase: TabsPhase,
    dispatch_ms: Vec<f64>,
    started: Instant,
    outcome: Outcome,
}

impl TabsDriver {
    fn total_sheet_paints(&self, cx: &App) -> u64 {
        self.docs
            .iter()
            .filter_map(|d| d.read(cx).canvas().read(cx).overlay())
            .map(|o| o.read(cx).sheet_paint_count(cx))
            .sum()
    }

    fn step(&mut self, window: &mut Window, cx: &mut App) -> bool {
        match std::mem::replace(&mut self.phase, TabsPhase::Done) {
            TabsPhase::Startup(remaining) => {
                if remaining > 0 {
                    self.phase = TabsPhase::Startup(remaining - 1);
                    self.ws.update(cx, |_, cx| cx.notify());
                    return true;
                }
                self.phase = TabsPhase::ActivateForSeed(0);
                self.ws.update(cx, |_, cx| cx.notify());
                true
            }
            TabsPhase::ActivateForSeed(idx) => {
                if idx < self.docs.len() {
                    self.ws.update(cx, |ws, cx| ws.activate(idx, window, cx));
                    self.ws.update(cx, |_, cx| cx.notify());
                    self.phase = TabsPhase::ApplySeed(idx);
                    return true;
                }
                // Return to tab 0 and wait one frame so tab 0 is rendered before oracle capture.
                self.ws.update(cx, |ws, cx| ws.activate(0, window, cx));
                self.ws.update(cx, |_, cx| cx.notify());
                self.phase = TabsPhase::CaptureOracle;
                true
            }
            TabsPhase::ApplySeed(idx) => {
                let doc = self.docs[idx].clone();
                let canvas = doc.read(cx).canvas().clone();
                let viewport = canvas.read(cx).viewport();
                if f32::from(viewport.size.width) <= 0.0 || f32::from(viewport.size.height) <= 0.0 {
                    return self.fail(
                        format!("tab {idx} canvas viewport was not laid out before seeding"),
                        window,
                    );
                }
                let center = point(
                    viewport.origin.x + viewport.size.width * 0.5,
                    viewport.origin.y + viewport.size.height * 0.5,
                );
                if idx == 0 {
                    // Pan and zoom tab 0 using real input so SheetCanvas + OverlayView stay in sync.
                    let pan_to = point(center.x + px(48.0), center.y - px(24.0));
                    window.dispatch_event(
                        PlatformInput::MouseDown(MouseDownEvent {
                            button: MouseButton::Middle,
                            position: center,
                            modifiers: Modifiers::none(),
                            click_count: 1,
                            first_mouse: false,
                        }),
                        cx,
                    );
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: pan_to,
                            pressed_button: Some(MouseButton::Middle),
                            modifiers: Modifiers::none(),
                        }),
                        cx,
                    );
                    window.dispatch_event(
                        PlatformInput::MouseUp(MouseUpEvent {
                            button: MouseButton::Middle,
                            position: pan_to,
                            modifiers: Modifiers::none(),
                            click_count: 1,
                        }),
                        cx,
                    );
                    window.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position: center,
                            delta: ScrollDelta::Lines(point(0.0, 3.0)),
                            ..Default::default()
                        }),
                        cx,
                    );
                    // Select the first part (when present) and build both undo + redo depth.
                    let first_part = doc
                        .read(cx)
                        .doc()
                        .read(cx)
                        .parts()
                        .next()
                        .map(|(id, _)| ItemId::Part(id));
                    if let Some(item) = first_part
                        && let Some(overlay) = canvas.read(cx).overlay()
                    {
                        overlay.update(cx, |o, cx| o.set_selection(vec![item], cx));
                    }
                    if let Err(e) = apply_dirty_edit(&doc, "UINV8_A", cx)
                        .and_then(|()| apply_dirty_edit(&doc, "UINV8_B", cx))
                        .and_then(|()| toggle_undo_redo_dirty(&doc, true, cx))
                    {
                        return self.fail(e, window);
                    }
                } else if idx == 1 {
                    // Distinct zoom and tool on tab 1.
                    window.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position: center,
                            delta: ScrollDelta::Lines(point(0.0, -3.0)),
                            ..Default::default()
                        }),
                        cx,
                    );
                    canvas.update(cx, |c, cx| c.set_tool(Tool::Wire, cx));
                }
                self.phase = TabsPhase::ActivateForSeed(idx + 1);
                self.ws.update(cx, |_, cx| cx.notify());
                true
            }
            TabsPhase::CaptureOracle => {
                let mut oracle = Vec::with_capacity(self.docs.len());
                for doc in &self.docs {
                    match DocStateOracle::capture(doc, cx) {
                        Ok(snap) => oracle.push(snap),
                        Err(e) => return self.fail(e, window),
                    }
                }
                self.oracle = oracle;
                self.phase = TabsPhase::Switching {
                    step: 0,
                    baseline: None,
                    sheet_paints_start: 0,
                };
                self.ws.update(cx, |_, cx| cx.notify());
                true
            }
            TabsPhase::Switching {
                step,
                mut baseline,
                mut sheet_paints_start,
            } => {
                let warmup = self.config.warmup;
                let last = warmup + self.config.iterations;

                if step == warmup {
                    baseline = Some(Box::new(window.frame_duration_snapshot()));
                    sheet_paints_start = self.total_sheet_paints(cx);
                    self.started = Instant::now();
                }

                if step == last {
                    let Some(base) = baseline.as_deref() else {
                        return self.fail("tabs baseline snapshot missing".into(), window);
                    };
                    let report = self.build_report(window, cx, base, sheet_paints_start);
                    *self.outcome.borrow_mut() = Some(report);
                    window.on_next_frame(|_, cx| cx.quit());
                    return false;
                }

                let prev_active = self.ws.read(cx).active_index().unwrap_or(0);
                let expected_active = (prev_active + 1) % self.docs.len();
                let t0 = Instant::now();
                self.ws.update(cx, |ws, cx| ws.next_tab(window, cx));
                let dt_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let actual_active = self.ws.read(cx).active_index();
                if actual_active != Some(expected_active) {
                    return self.fail(
                        format!(
                            "next_tab switched to {actual_active:?}, expected Some({expected_active})"
                        ),
                        window,
                    );
                }
                if step >= warmup {
                    self.dispatch_ms.push(dt_ms);
                }
                self.phase = TabsPhase::Switching {
                    step: step + 1,
                    baseline,
                    sheet_paints_start,
                };
                true
            }
            TabsPhase::Done => false,
        }
    }

    fn fail(&mut self, error: String, window: &Window) -> bool {
        *self.outcome.borrow_mut() = Some(Err(error));
        window.on_next_frame(|_, cx| cx.quit());
        false
    }

    fn build_report(
        &mut self,
        window: &Window,
        cx: &App,
        baseline: &FrameDurationSnapshot,
        sheet_paints_start: u64,
    ) -> Result<Value, String> {
        let end = window.frame_duration_snapshot();
        let mut acc = FrameAccumulator::new();
        acc.record_span(baseline, &end)?;

        // UINV8: record mismatches in the report rather than aborting the campaign as INCOMPLETE
        // so summarize.py emits an explicit FAIL verdict.
        let mut uinv8_failures = Vec::new();
        for (i, (doc, expected)) in self.docs.iter().zip(self.oracle.iter()).enumerate() {
            let actual = DocStateOracle::capture(doc, cx)?;
            if &actual != expected {
                uinv8_failures.push(format!(
                    "tab {i} mismatch after {} switches: expected {expected:?}, actual {actual:?}",
                    self.config.iterations
                ));
            }
        }
        let uinv8_preserved = uinv8_failures.is_empty();

        let sheet_paints = self
            .total_sheet_paints(cx)
            .saturating_sub(sheet_paints_start);

        let mut metrics = Map::new();
        let mut warnings = acc.write_metrics(&mut metrics, window, cx, 0.0);
        if !recovery_dir_is_empty(&self.recovery_dir) {
            warnings.push("unexpected recovery files written during tabs script".into());
        }
        insert_summary(
            &mut metrics,
            "dispatch_ms",
            Summary::from_samples(&mut self.dispatch_ms),
        );
        memory_metrics(&mut metrics);

        if acc.draw.len() != u64::from(self.config.iterations) {
            warnings.push(format!(
                "GPUI drew {} frames during {} tab switches",
                acc.draw.len(),
                self.config.iterations
            ));
        }

        let counts = sheet_item_counts(self.config.sheet);
        Ok(json!({
            "schema": SCHEMA,
            "kind": "ui",
            "config": self.config.to_json(),
            "environment": environment(window, cx),
            "frames": {
                "drawn": acc.draw.len(),
                "on_time": acc.on_time,
                "late": acc.late,
                "unmeasured": acc.unmeasured,
                "wall_s": round(self.started.elapsed().as_secs_f64()),
            },
            "details": {
                "docs": self.docs.len(),
                "switches": self.config.iterations,
                "parts_per_doc": counts.map(|(p, _)| p),
                "wires_per_doc": counts.map(|(_, w)| w),
                "uinv8_preserved": uinv8_preserved,
                "uinv8_failures": uinv8_failures,
                "sheet_paints": sheet_paints,
                "sheet_kind": match self.config.sheet {
                    Sheet::Stress(kind) => Some(sheet_kind_name(kind)),
                    _ => None,
                },
            },
            "warnings": warnings,
            "metrics": metrics,
        }))
    }
}

fn run_tabs(config: UiConfig) -> Result<Value, String> {
    let state = Rc::new(TempStateDir::new("ui-tabs")?);
    let mut built_docs = Vec::with_capacity(config.docs);
    for i in 0..config.docs {
        built_docs.push(build_doc(config.sheet, i as u64)?);
    }

    let state_for_app = state.clone();
    let recovery_dir = state.recovery_dir();
    let result = run_shell_app("ui tabs", state.clone(), move |cx, outcome| {
        install_shell_globals(&state_for_app, false, cx)?;
        let options = shell_window_options(config.size, cx, true);

        cx.open_window(options, move |window, cx| {
            #[cfg(not(target_os = "linux"))]
            window.resize(size(px(config.size.0), px(config.size.1)));
            let ws = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
            let shell = cx.new(|cx| Shell::new(ws.clone(), window, cx));

            let mut docs = Vec::with_capacity(built_docs.len());
            for (i, doc) in built_docs.into_iter().enumerate() {
                let doc_entity = cx.new(|_| doc);
                let name = format!("Tab {}", i + 1);
                let handle = ws
                    .update(cx, |ws, cx| {
                        ws.open_doc(doc_entity, None, name.into(), window, cx)
                    })
                    .expect("workspace mounts tab document");
                docs.push(handle);
            }
            ws.update(cx, |ws, cx| ws.activate(0, window, cx));

            let driver = Rc::new(RefCell::new(TabsDriver {
                config,
                ws,
                recovery_dir,
                docs,
                oracle: Vec::new(),
                phase: TabsPhase::Startup(3),
                dispatch_ms: Vec::with_capacity(config.iterations as usize),
                started: Instant::now(),
                outcome,
            }));
            schedule_driver(window, driver, TabsDriver::step);
            shell
        })
        .map_err(|e| format!("open shell window: {e}"))?;
        cx.activate(true);
        Ok(())
    });
    drop(state);
    result
}

// ---- Chrome scripts: menus, panels, chrome-hover, resize (U1.10), popovers, dialogs and
// instrument-drag (U4.7): UB2, UB3 -----------------------------------------------------

/// The nine top menus in `TopMenu::ALL` order, by their Alt+letter binding (UD2).
const MENU_KEYS: [&str; 9] = [
    "alt-f", "alt-e", "alt-v", "alt-p", "alt-s", "alt-t", "alt-r", "alt-w", "alt-h",
];

/// Horizontal step of the chrome-hover sweep, in logical pixels.
const HOVER_STEP_PX: f32 = 16.0;

/// Logical pixels the resize script moves the Toolbox splitter per frame.
const RESIZE_STEP_PX: f32 = 4.0;

/// The resize script's triangle wave: the splitter travels this far right of its start and back.
/// The Toolbox opens at 260 px (UK11), so it stays inside 200..=480 and moves on every frame.
const RESIZE_AMPLITUDE_PX: f32 = 160.0;

/// The `instrument-drag` script drags a frame this far (logical pixels) over one leg (`U4.7`,
/// UTC-instrument: "drag one 200 px over 30 frames") and back over the next.
const INSTRUMENT_DRAG_PX: f32 = 200.0;

/// Frames per leg of the `instrument-drag` triangle wave.
const INSTRUMENT_DRAG_LEG: u32 = 30;

/// Where the script grabs a frame's header, from the frame origin: inside the header's exposed
/// top edge even with the second frame above it (the UTC-instrument test grabs the same point).
const INSTRUMENT_GRAB: (f32, f32) = (16.0, 12.0);

/// The two frames `instrument-drag` opens, first the one that is dragged, then the one above it
/// (UTC-instrument opens two and drags the first).
const INSTRUMENT_FRAMES: [InstrumentKind; 2] =
    [InstrumentKind::FunctionGenerator, InstrumentKind::Wattmeter];

/// The pointer's x offset from the grab point at `step` of `instrument-drag`: a triangle wave
/// from 0 to `INSTRUMENT_DRAG_PX` in `INSTRUMENT_DRAG_LEG` equal steps and back.
fn instrument_drag_offset(step: u32) -> f32 {
    let t = step % (2 * INSTRUMENT_DRAG_LEG);
    let units = if t <= INSTRUMENT_DRAG_LEG {
        t
    } else {
        2 * INSTRUMENT_DRAG_LEG - t
    };
    INSTRUMENT_DRAG_PX * units as f32 / INSTRUMENT_DRAG_LEG as f32
}

/// The dialog `dialogs` opens at open step `n`: Shortcuts, About, Preferences, repeating.
fn dialog_action(n: u32) -> Box<dyn gpui::Action> {
    match n % 3 {
        0 => Box::new(ShowShortcuts),
        1 => Box::new(About),
        _ => Box::new(Preferences),
    }
}

/// The x offset of the Toolbox splitter at `step` of the resize script: a triangle wave from 0 to
/// `+RESIZE_AMPLITUDE_PX` and back to 0, `RESIZE_STEP_PX` per step.
fn resize_offset(step: u32) -> f32 {
    let half = (RESIZE_AMPLITUDE_PX / RESIZE_STEP_PX) as u32;
    let t = step % (2 * half);
    let units = if t <= half { t } else { 2 * half - t };
    units as f32 * RESIZE_STEP_PX
}

/// The chrome-hover sweep (UB3): left to right along the title and menu row, both toolbar rows, the
/// tab row and the status bar, `HOVER_STEP_PX` apart, never over the sheet. `sheet` is the sheet
/// area's bounds and `window` the window's logical size.
fn chrome_hover_points(sheet: Bounds<Pixels>, window: (f32, f32)) -> Vec<gpui::Point<Pixels>> {
    let rows = [
        TITLE_BAR_HEIGHT * 0.5,
        TITLE_BAR_HEIGHT + TOOLBAR_ROW_1_HEIGHT * 0.5,
        TITLE_BAR_HEIGHT + TOOLBAR_ROW_1_HEIGHT + TOOLBAR_ROW_2_HEIGHT * 0.5,
        f32::from(sheet.bottom()) + TAB_ROW_GAP + TAB_ROW_HEIGHT * 0.5,
        window.1 - STATUS_BAR_HEIGHT * 0.5,
    ];
    let left = EDGE_INSET + 4.0;
    let right = window.0 - EDGE_INSET - 4.0;
    let mut points = Vec::new();
    for y in rows {
        if y >= f32::from(sheet.top()) && y <= f32::from(sheet.bottom()) {
            continue;
        }
        let mut x = left;
        while x <= right {
            points.push(point(px(x), px(y)));
            x += HOVER_STEP_PX;
        }
    }
    points
}

enum ChromePhase {
    Startup(u32),
    Prepare,
    Prepared,
    Measuring {
        step: u32,
        baseline: Option<Box<FrameDurationSnapshot>>,
    },
    Done,
}

/// Counters for one measured span of a chrome script.
#[derive(Default)]
struct ChromeCounts {
    sheet_paints_start: u64,
    last_sheet_paints: u64,
    max_sheet_paints_per_frame: u64,
    modality_switches: u64,
    menu_mismatches: u64,
    dock_mismatches: u64,
    popover_mismatches: u64,
    dialog_mismatches: u64,
    drag_mismatches: u64,
    draws_start: u64,
}

struct ChromeDriver {
    config: UiConfig,
    shell: Entity<Shell>,
    ws: Entity<Workspace>,
    docs: Vec<Entity<Document>>,
    recovery_dir: PathBuf,
    phase: ChromePhase,
    hover_points: Vec<gpui::Point<Pixels>>,
    /// Where the held mouse button went down: the Toolbox splitter (`resize`) or the dragged
    /// frame's header (`instrument-drag`).
    drag_from: Option<gpui::Point<Pixels>>,
    /// The picker popover whose trigger holds focus in the `popovers` script.
    picker_popover: Option<PickerPopover>,
    /// The dragged frame's origin x, smallest and largest seen (`instrument-drag`).
    frame_x_min: f32,
    frame_x_max: f32,
    toolbox_width_start: f32,
    toolbox_width_min: f32,
    toolbox_width_max: f32,
    counts: ChromeCounts,
    dispatch_ms: Vec<f64>,
    renders_start: ShellRenderSnapshot,
    started: Instant,
    outcome: Outcome,
}

impl ChromeDriver {
    fn new(config: UiConfig, mounted: MountedShell, outcome: Outcome) -> Self {
        Self {
            config,
            shell: mounted.shell,
            ws: mounted.ws,
            docs: mounted.docs,
            recovery_dir: mounted.recovery_dir,
            phase: ChromePhase::Startup(3),
            hover_points: Vec::new(),
            drag_from: None,
            picker_popover: None,
            frame_x_min: 0.0,
            frame_x_max: 0.0,
            toolbox_width_start: 0.0,
            toolbox_width_min: 0.0,
            toolbox_width_max: 0.0,
            counts: ChromeCounts::default(),
            dispatch_ms: Vec::with_capacity(config.iterations as usize),
            renders_start: ShellRenderSnapshot::default(),
            started: Instant::now(),
            outcome,
        }
    }

    fn total_sheet_paints(&self, cx: &App) -> u64 {
        self.docs
            .iter()
            .filter_map(|d| d.read(cx).canvas().read(cx).overlay())
            .map(|o| o.read(cx).sheet_paint_count(cx))
            .sum()
    }

    fn sheet_bounds(&self, cx: &App) -> Option<Bounds<Pixels>> {
        let doc = self.docs.first()?;
        let viewport = doc.read(cx).canvas().read(cx).viewport();
        (f32::from(viewport.size.width) > 0.0 && f32::from(viewport.size.height) > 0.0)
            .then_some(viewport)
    }

    fn toolbox_width(&self, cx: &App) -> f32 {
        self.ws
            .read(cx)
            .docks()
            .map_or(0.0, |docks| docks.toolbox_width)
    }

    fn picker(&self, cx: &App) -> Option<Entity<PartPicker>> {
        let ws = self.ws.read(cx);
        ws.toolbar()
            .map(|toolbar| toolbar.read(cx).picker().clone())
    }

    fn instrument_layer(&self, cx: &App) -> Option<Entity<InstrumentLayer>> {
        self.ws.read(cx).instrument_layer().cloned()
    }

    fn modal_is_open(&self, cx: &App) -> bool {
        self.shell.read(cx).modal_layer().read(cx).is_open()
    }

    /// Where the held pointer is at `step` of a dragging script, from `at` (the press point).
    fn drag_pointer(&self, at: gpui::Point<Pixels>, step: u32) -> gpui::Point<Pixels> {
        let dx = match self.config.script {
            UiScript::InstrumentDrag => instrument_drag_offset(step),
            _ => resize_offset(step),
        };
        point(at.x + px(dx), at.y)
    }

    fn menu_mode(&self, cx: &App) -> Option<MenuBarMode> {
        let ws = self.ws.read(cx);
        ws.menu_bar().map(|bar| bar.read(cx).mode())
    }

    fn step(&mut self, window: &mut Window, cx: &mut App) -> bool {
        match std::mem::replace(&mut self.phase, ChromePhase::Done) {
            ChromePhase::Startup(remaining) => {
                self.phase = if remaining > 0 {
                    ChromePhase::Startup(remaining - 1)
                } else {
                    ChromePhase::Prepare
                };
                self.ws.update(cx, |_, cx| cx.notify());
                true
            }
            ChromePhase::Prepare => {
                let Some(sheet) = self.sheet_bounds(cx) else {
                    return self.fail("the sheet area was not laid out".into(), window);
                };
                let centre = point(
                    sheet.origin.x + sheet.size.width * 0.5,
                    sheet.origin.y + sheet.size.height * 0.5,
                );
                match self.config.script {
                    // Keyboard modality for the whole run: an unbound key, as the focus tests do.
                    UiScript::Menus => {
                        window.dispatch_keystroke(parse_keystroke("f19"), cx);
                    }
                    UiScript::Panels => {
                        window.dispatch_event(mouse_move(centre, None), cx);
                    }
                    UiScript::ChromeHover => {
                        let viewport = window.viewport_size();
                        self.hover_points = chrome_hover_points(
                            sheet,
                            (f32::from(viewport.width), f32::from(viewport.height)),
                        );
                        if self.hover_points.is_empty() {
                            return self.fail("no chrome hover points".into(), window);
                        }
                        window.dispatch_event(mouse_move(centre, None), cx);
                    }
                    UiScript::Resize => {
                        window.dispatch_event(mouse_move(centre, None), cx);
                        if !self.ws.read(cx).docks().is_some_and(|d| d.toolbox) {
                            window.dispatch_action(Box::new(ToggleToolbox), cx);
                        }
                    }
                    // Keyboard modality, then the "In use" trigger holds focus (keyboard traversal
                    // is the one way focus moves, UQ14). Enter opens the popover and Esc closes
                    // it, with no focus change inside the measured span.
                    UiScript::Popovers => {
                        window.dispatch_keystroke(parse_keystroke("f19"), cx);
                        let Some(picker) = self.picker(cx) else {
                            return self.fail("the toolbar has no part picker".into(), window);
                        };
                        if picker.read(cx).in_use_total() == 0 {
                            return self.fail(
                                "the \"In use\" popover needs a sheet with parts (use --sheet 1k)"
                                    .into(),
                                window,
                            );
                        }
                        let handle = picker.read(cx).trigger_focus(PickerPopover::InUse).clone();
                        window.focus(&handle, cx);
                        self.picker_popover = Some(PickerPopover::InUse);
                    }
                    // Keyboard modality: Esc after the first open is then no modality switch.
                    UiScript::Dialogs => {
                        window.dispatch_keystroke(parse_keystroke("f19"), cx);
                    }
                    // Mouse modality for the whole run: the drag is pointer input only.
                    UiScript::InstrumentDrag => {
                        window.dispatch_event(mouse_move(centre, None), cx);
                        for kind in INSTRUMENT_FRAMES {
                            window.dispatch_action(Box::new(ToggleInstrument { kind }), cx);
                        }
                    }
                    _ => return self.fail("not a chrome script".into(), window),
                }
                self.ws.update(cx, |_, cx| cx.notify());
                self.phase = ChromePhase::Prepared;
                true
            }
            ChromePhase::Prepared => {
                if self.config.script == UiScript::Resize {
                    if !self.ws.read(cx).docks().is_some_and(|d| d.toolbox) {
                        return self.fail("the Toolbox did not open".into(), window);
                    }
                    let Some(sheet) = self.sheet_bounds(cx) else {
                        return self.fail("the sheet area was not laid out".into(), window);
                    };
                    // The splitter's 6 px hit area sits immediately left of the sheet area (UK11).
                    let at = point(
                        sheet.origin.x - px(SPLITTER_HIT_SIZE * 0.5),
                        sheet.origin.y + sheet.size.height * 0.5,
                    );
                    self.drag_from = Some(at);
                    self.toolbox_width_start = self.toolbox_width(cx);
                    self.toolbox_width_min = self.toolbox_width_start;
                    self.toolbox_width_max = self.toolbox_width_start;
                    window.dispatch_event(mouse_move(at, None), cx);
                    window.dispatch_event(
                        PlatformInput::MouseDown(MouseDownEvent {
                            button: MouseButton::Left,
                            position: at,
                            modifiers: Modifiers::none(),
                            click_count: 1,
                            first_mouse: false,
                        }),
                        cx,
                    );
                }
                if self.config.script == UiScript::InstrumentDrag {
                    let Some(layer) = self.instrument_layer(cx) else {
                        return self.fail("the workspace has no instrument layer".into(), window);
                    };
                    let Some(sheet) = self.sheet_bounds(cx) else {
                        return self.fail("the sheet area was not laid out".into(), window);
                    };
                    let layer = layer.read(cx);
                    let origin = INSTRUMENT_FRAMES
                        .first()
                        .and_then(|kind| layer.frame_origin(*kind));
                    let Some(origin) = origin.filter(|_| layer.open_count() == 2) else {
                        return self.fail("the two instrument frames did not open".into(), window);
                    };
                    // The layer fills the sheet area; frame origins are relative to it (UD5).
                    let at = point(
                        sheet.origin.x + origin.x + px(INSTRUMENT_GRAB.0),
                        sheet.origin.y + origin.y + px(INSTRUMENT_GRAB.1),
                    );
                    self.drag_from = Some(at);
                    self.frame_x_min = f32::from(origin.x);
                    self.frame_x_max = f32::from(origin.x);
                    window.dispatch_event(mouse_move(at, None), cx);
                    window.dispatch_event(
                        PlatformInput::MouseDown(MouseDownEvent {
                            button: MouseButton::Left,
                            position: at,
                            modifiers: Modifiers::none(),
                            click_count: 1,
                            first_mouse: false,
                        }),
                        cx,
                    );
                }
                self.ws.update(cx, |_, cx| cx.notify());
                self.phase = ChromePhase::Measuring {
                    step: 0,
                    baseline: None,
                };
                true
            }
            ChromePhase::Measuring { step, mut baseline } => {
                let warmup = self.config.warmup;
                let last = warmup + self.config.iterations;
                let paints = self.total_sheet_paints(cx);
                // Actions dispatch through GPUI's effect queue, so the previous step's
                // result is checked here, one frame later, before this step's input.
                if step > warmup {
                    self.check(step - 1, cx);
                }

                if step == warmup {
                    let snapshot = window.frame_duration_snapshot();
                    self.counts.draws_start = snapshot.draw_duration_histogram.len();
                    baseline = Some(Box::new(snapshot));
                    self.counts.sheet_paints_start = paints;
                    self.counts.last_sheet_paints = paints;
                    self.renders_start = ShellRenderSnapshot::capture(&self.shell, cx);
                    self.started = Instant::now();
                } else if step > warmup {
                    // One driver step per frame, so this is the sheet paints of one frame.
                    let frame_paints = paints.saturating_sub(self.counts.last_sheet_paints);
                    self.counts.max_sheet_paints_per_frame =
                        self.counts.max_sheet_paints_per_frame.max(frame_paints);
                    self.counts.last_sheet_paints = paints;
                }

                if step == last {
                    if let Some(at) = self.drag_from {
                        window.dispatch_event(
                            PlatformInput::MouseUp(MouseUpEvent {
                                button: MouseButton::Left,
                                position: self.drag_pointer(at, step),
                                modifiers: Modifiers::none(),
                                click_count: 1,
                            }),
                            cx,
                        );
                    }
                    let Some(base) = baseline.as_deref() else {
                        return self.fail("chrome baseline snapshot missing".into(), window);
                    };
                    let report = self.build_report(window, cx, base);
                    *self.outcome.borrow_mut() = Some(report);
                    window.on_next_frame(|_, cx| cx.quit());
                    return false;
                }

                let keyboard_before = window.last_input_was_keyboard();
                let t0 = Instant::now();
                self.drive(step, window, cx);
                let dt_ms = t0.elapsed().as_secs_f64() * 1000.0;
                if step >= warmup {
                    self.dispatch_ms.push(dt_ms);
                    if window.last_input_was_keyboard() != keyboard_before {
                        self.counts.modality_switches += 1;
                    }
                }
                self.phase = ChromePhase::Measuring {
                    step: step + 1,
                    baseline,
                };
                true
            }
            ChromePhase::Done => false,
        }
    }

    /// Dispatches one step of the script's input.
    fn drive(&mut self, step: u32, window: &mut Window, cx: &mut App) {
        match self.config.script {
            UiScript::Menus => {
                let key = if step.is_multiple_of(2) {
                    MENU_KEYS[(step / 2) as usize % MENU_KEYS.len()]
                } else {
                    "escape"
                };
                window.dispatch_keystroke(parse_keystroke(key), cx);
            }
            UiScript::Panels => {
                let action: Box<dyn gpui::Action> = match (step / 2) % 3 {
                    0 => Box::new(ToggleToolbox),
                    1 => Box::new(ToggleSpreadsheet),
                    _ => Box::new(ToggleResults),
                };
                window.dispatch_action(action, cx);
            }
            UiScript::ChromeHover => {
                let at = self.hover_points[step as usize % self.hover_points.len()];
                window.dispatch_event(mouse_move(at, None), cx);
            }
            UiScript::Resize | UiScript::InstrumentDrag => {
                if let Some(at) = self.drag_from {
                    let to = self.drag_pointer(at, step + 1);
                    window.dispatch_event(mouse_move(to, Some(MouseButton::Left)), cx);
                }
            }
            // Even steps open, odd steps close. The "In use" trigger opens on Enter's key-down. A
            // place category's icon button is a click, which GPUI completes on the key-up, and
            // dispatching that key-up leaves the open step's frame unmeasured (finding 1).
            UiScript::Popovers => {
                if step.is_multiple_of(2) {
                    window.dispatch_keystroke(parse_keystroke("enter"), cx);
                } else {
                    window.dispatch_keystroke(parse_keystroke("escape"), cx);
                }
            }
            UiScript::Dialogs => {
                if step.is_multiple_of(2) {
                    window.dispatch_action(dialog_action(step / 2), cx);
                } else {
                    window.dispatch_keystroke(parse_keystroke("escape"), cx);
                }
            }
            _ => {}
        }
    }

    /// Checks that the step did what the script expects, counting mismatches for the report.
    fn check(&mut self, step: u32, cx: &App) {
        match self.config.script {
            UiScript::Menus => {
                let menu = (step / 2) as usize % MENU_KEYS.len();
                let expected_open = step.is_multiple_of(2);
                let ok = match self.menu_mode(cx) {
                    Some(MenuBarMode::Open(open)) => {
                        expected_open && TopMenu::ALL.iter().position(|m| *m == open) == Some(menu)
                    }
                    Some(MenuBarMode::Closed) => !expected_open,
                    _ => false,
                };
                if !ok {
                    self.counts.menu_mismatches += 1;
                }
            }
            UiScript::Panels => {
                let Some(docks) = self.ws.read(cx).docks() else {
                    self.counts.dock_mismatches += 1;
                    return;
                };
                let panel = match (step / 2) % 3 {
                    0 => Panel::Toolbox,
                    1 => Panel::Spreadsheet,
                    _ => Panel::Results,
                };
                if docks.is_open(panel) != step.is_multiple_of(2) {
                    self.counts.dock_mismatches += 1;
                }
            }
            UiScript::Resize => {
                let width = self.toolbox_width(cx);
                self.toolbox_width_min = self.toolbox_width_min.min(width);
                self.toolbox_width_max = self.toolbox_width_max.max(width);
            }
            UiScript::Popovers => {
                let expected = self.picker_popover.filter(|_| step.is_multiple_of(2));
                let open = self.picker(cx).and_then(|p| p.read(cx).open_popover());
                if open != expected {
                    self.counts.popover_mismatches += 1;
                }
            }
            UiScript::Dialogs => {
                if self.modal_is_open(cx) != step.is_multiple_of(2) {
                    self.counts.dialog_mismatches += 1;
                }
            }
            UiScript::InstrumentDrag => {
                let layer = self.instrument_layer(cx);
                let layer = layer.as_ref().map(|l| l.read(cx));
                if !layer.is_some_and(|l| l.is_dragging()) {
                    self.counts.drag_mismatches += 1;
                }
                if let Some(origin) = layer.and_then(|l| l.frame_origin(INSTRUMENT_FRAMES[0])) {
                    self.frame_x_min = self.frame_x_min.min(f32::from(origin.x));
                    self.frame_x_max = self.frame_x_max.max(f32::from(origin.x));
                }
            }
            _ => {}
        }
    }

    fn fail(&mut self, error: String, window: &Window) -> bool {
        *self.outcome.borrow_mut() = Some(Err(error));
        window.on_next_frame(|_, cx| cx.quit());
        false
    }

    fn build_report(
        &mut self,
        window: &Window,
        cx: &App,
        baseline: &FrameDurationSnapshot,
    ) -> Result<Value, String> {
        let end = window.frame_duration_snapshot();
        let mut acc = FrameAccumulator::new();
        acc.record_span(baseline, &end)?;
        let draws = end
            .draw_duration_histogram
            .len()
            .saturating_sub(self.counts.draws_start);

        let sheet_paints = self
            .total_sheet_paints(cx)
            .saturating_sub(self.counts.sheet_paints_start);
        // UQ15: a switch between mouse and keyboard input may paint the sheet once.
        let modality_paints = sheet_paints.min(self.counts.modality_switches);
        let shell_sheet_paints = sheet_paints - modality_paints;
        let renders = ShellRenderSnapshot::capture(&self.shell, cx).delta(&self.renders_start);

        let mut metrics = Map::new();
        let mut warnings = acc.write_metrics(&mut metrics, window, cx, 0.0);
        insert_summary(
            &mut metrics,
            "dispatch_ms",
            Summary::from_samples(&mut self.dispatch_ms),
        );
        metrics.insert("sheet_paints".into(), json!(sheet_paints));
        metrics.insert("shell_sheet_paints".into(), json!(shell_sheet_paints));
        metrics.insert("modality_paints".into(), json!(modality_paints));
        metrics.insert(
            "max_sheet_paints_per_frame".into(),
            json!(self.counts.max_sheet_paints_per_frame),
        );
        memory_metrics(&mut metrics);

        if !recovery_dir_is_empty(&self.recovery_dir) {
            warnings.push("unexpected recovery files written during a chrome script".into());
        }
        if self.counts.menu_mismatches > 0 {
            warnings.push(format!(
                "{} menu steps did not leave the expected menu open or closed",
                self.counts.menu_mismatches
            ));
        }
        if self.counts.dock_mismatches > 0 {
            warnings.push(format!(
                "{} panel steps did not leave the expected dock open or closed",
                self.counts.dock_mismatches
            ));
        }
        if self.counts.popover_mismatches > 0 {
            warnings.push(format!(
                "{} popover steps did not leave the picker popover open or closed",
                self.counts.popover_mismatches
            ));
        }
        if self.counts.dialog_mismatches > 0 {
            warnings.push(format!(
                "{} dialog steps did not leave the modal layer open or closed",
                self.counts.dialog_mismatches
            ));
        }
        if self.counts.drag_mismatches > 0 {
            warnings.push(format!(
                "{} instrument-drag steps found no frame header drag in progress",
                self.counts.drag_mismatches
            ));
        }
        let mut details = Map::new();
        details.insert(
            "modality_switches".into(),
            json!(self.counts.modality_switches),
        );
        details.insert(
            "refresh_interval_ms".into(),
            json!(
                window
                    .refresh_interval(cx)
                    .map(|r| round(r.as_secs_f64() * 1000.0))
            ),
        );
        details.insert("view_renders".into(), renders.to_json());
        match self.config.script {
            UiScript::ChromeHover => {
                details.insert("hover_points".into(), json!(self.hover_points.len()));
            }
            UiScript::Resize => {
                let travel = self.toolbox_width_max - self.toolbox_width_min;
                details.insert(
                    "toolbox_width".into(),
                    json!({
                        "start": round(f64::from(self.toolbox_width_start)),
                        "min": round(f64::from(self.toolbox_width_min)),
                        "max": round(f64::from(self.toolbox_width_max)),
                    }),
                );
                if travel < RESIZE_STEP_PX {
                    warnings.push(format!(
                        "the Toolbox splitter did not move (width travel {travel} px)"
                    ));
                }
            }
            UiScript::Popovers => {
                details.insert(
                    "picker_popover".into(),
                    json!(self.picker_popover.map(|p| format!("{p:?}"))),
                );
            }
            UiScript::InstrumentDrag => {
                let travel = self.frame_x_max - self.frame_x_min;
                details.insert(
                    "frame_x".into(),
                    json!({
                        "min": round(f64::from(self.frame_x_min)),
                        "max": round(f64::from(self.frame_x_max)),
                        "travel": round(f64::from(travel)),
                    }),
                );
                // The frame is clamped inside the sheet area, so a full 200 px travel needs
                // room; anything short of it means the drag did not do what UB3 measures.
                if travel < INSTRUMENT_DRAG_PX - 1.0 {
                    warnings.push(format!(
                        "the instrument frame moved {travel} px, short of {INSTRUMENT_DRAG_PX} px"
                    ));
                }
            }
            _ => {}
        }
        // Menus, panels, popovers and dialogs change the chrome on every step; hover, resize
        // and the drag draw only when a hovered control, the clamped width or a frame moves.
        let every_step = matches!(
            self.config.script,
            UiScript::Menus | UiScript::Panels | UiScript::Popovers | UiScript::Dialogs
        );
        if every_step && draws < u64::from(self.config.iterations) {
            warnings.push(format!(
                "GPUI drew {draws} frames during {} steps",
                self.config.iterations
            ));
        }

        Ok(json!({
            "schema": SCHEMA,
            "kind": "ui",
            "config": self.config.to_json(),
            "environment": environment(window, cx),
            "frames": {
                "drawn": draws,
                "on_time": acc.on_time,
                "late": acc.late,
                "unmeasured": acc.unmeasured,
                "wall_s": round(self.started.elapsed().as_secs_f64()),
            },
            "details": details,
            "warnings": warnings,
            "metrics": metrics,
        }))
    }
}

fn parse_keystroke(text: &'static str) -> Keystroke {
    Keystroke::parse(text).expect("bench keystrokes parse")
}

pub(crate) fn mouse_move(
    position: gpui::Point<Pixels>,
    pressed_button: Option<MouseButton>,
) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent {
        position,
        pressed_button,
        modifiers: Modifiers::none(),
    })
}

/// Mounts `Shell` + `Workspace` with `config.docs` documents of `config.sheet`, autosave off and
/// isolated state, and hands the window to `driver` on the next frame.
fn mount_shell<D: 'static>(
    what: &'static str,
    sheet: Sheet,
    docs: usize,
    window_size: (f32, f32),
    build: impl FnOnce(
        MountedShell,
        Outcome,
        &mut App,
    ) -> (Rc<RefCell<D>>, fn(&mut D, &mut Window, &mut App) -> bool)
    + 'static,
) -> Result<Value, String> {
    let state = Rc::new(TempStateDir::new(what)?);
    let mut built_docs = Vec::with_capacity(docs);
    for i in 0..docs {
        built_docs.push(build_doc(sheet, i as u64)?);
    }
    let state_for_app = state.clone();
    let recovery_dir = state.recovery_dir();
    let result = run_shell_app(what, state.clone(), move |cx, outcome| {
        install_shell_globals(&state_for_app, false, cx)?;
        let options = shell_window_options(window_size, cx, true);
        cx.open_window(options, move |window, cx| {
            #[cfg(not(target_os = "linux"))]
            window.resize(size(px(window_size.0), px(window_size.1)));
            let ws = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
            let shell = cx.new(|cx| Shell::new(ws.clone(), window, cx));
            let mut docs = Vec::with_capacity(built_docs.len());
            for (i, doc) in built_docs.into_iter().enumerate() {
                let doc_entity = cx.new(|_| doc);
                let name = format!("Sheet {}", i + 1);
                let handle = ws
                    .update(cx, |ws, cx| {
                        ws.open_doc(doc_entity, None, name.into(), window, cx)
                    })
                    .expect("workspace mounts the bench document");
                docs.push(handle);
            }
            ws.update(cx, |ws, cx| ws.activate(0, window, cx));
            let mounted = MountedShell {
                shell: shell.clone(),
                ws,
                docs,
                recovery_dir,
            };
            let (driver, step) = build(mounted, outcome, cx);
            schedule_driver(window, driver, step);
            shell
        })
        .map_err(|e| format!("open shell window: {e}"))?;
        cx.activate(true);
        Ok(())
    });
    drop(state);
    result
}

pub(crate) struct MountedShell {
    pub(crate) shell: Entity<Shell>,
    pub(crate) ws: Entity<Workspace>,
    pub(crate) docs: Vec<Entity<Document>>,
    pub(crate) recovery_dir: PathBuf,
}

fn run_chrome(config: UiConfig) -> Result<Value, String> {
    mount_shell(
        "ui-chrome",
        config.sheet,
        config.docs,
        config.size,
        move |mounted, outcome, _cx| {
            let driver = Rc::new(RefCell::new(ChromeDriver::new(config, mounted, outcome)));
            (
                driver,
                ChromeDriver::step as fn(&mut ChromeDriver, &mut Window, &mut App) -> bool,
            )
        },
    )
}

// ---- Theme script (U3.8: UB7) --------------------------------------------------------------

/// Frames between theme switches in the `theme` script.
pub const THEME_SWITCH_PERIOD: u32 = 30;
/// Frames before and after a switch inside its measured window: ten around the switch (UB7).
const THEME_WINDOW_BEFORE: u32 = 5;
const THEME_WINDOW_AFTER: u32 = 5;
/// The measured step, within a period, where the switch is dispatched.
const THEME_SWITCH_AT: u32 = THEME_SWITCH_PERIOD / 2;

/// The theme the `n`th switch (from 0) selects: Gray first, then back, from the default Graphite.
fn theme_switch_target(n: u32) -> ThemeChoice {
    if n.is_multiple_of(2) {
        ThemeChoice::Gray
    } else {
        ThemeChoice::Graphite
    }
}

enum ThemePhase {
    Startup(u32),
    Measuring(u32),
    Done,
}

/// One switch's measured window.
struct ThemeWindow {
    max_present_interval_ns: u64,
    sheet_paints: u64,
}

struct ThemeDriver {
    config: UiConfig,
    shell: Entity<Shell>,
    ws: Entity<Workspace>,
    docs: Vec<Entity<Document>>,
    recovery_dir: PathBuf,
    phase: ThemePhase,
    acc: FrameAccumulator,
    window_start: Option<Box<FrameDurationSnapshot>>,
    windows: Vec<ThemeWindow>,
    switches: u32,
    /// The theme the last switch must have produced, checked one frame later.
    expected: Option<ThemeChoice>,
    paints_at_switch: u64,
    mismatches: u32,
    renders_start: ShellRenderSnapshot,
    draws_start: u64,
    started: Instant,
    outcome: Outcome,
}

impl ThemeDriver {
    fn total_sheet_paints(&self, cx: &App) -> u64 {
        self.docs
            .iter()
            .filter_map(|d| d.read(cx).canvas().read(cx).overlay())
            .map(|o| o.read(cx).sheet_paint_count(cx))
            .sum()
    }

    fn step(&mut self, window: &mut Window, cx: &mut App) -> bool {
        match std::mem::replace(&mut self.phase, ThemePhase::Done) {
            ThemePhase::Startup(remaining) => {
                self.phase = if remaining > 0 {
                    ThemePhase::Startup(remaining - 1)
                } else {
                    ThemePhase::Measuring(0)
                };
                self.ws.update(cx, |_, cx| cx.notify());
                true
            }
            ThemePhase::Measuring(step) => {
                let warmup = self.config.warmup;
                let last = warmup + self.config.iterations;
                if step == warmup {
                    let snapshot = window.frame_duration_snapshot();
                    self.draws_start = snapshot.draw_duration_histogram.len();
                    self.renders_start = ShellRenderSnapshot::capture(&self.shell, cx);
                    self.started = Instant::now();
                }
                // Actions dispatch through GPUI's effect queue, so a switch is checked one frame
                // later.
                if let Some(expected) = self.expected.take()
                    && cx.global::<ActiveTheme>().choice != expected
                {
                    self.mismatches += 1;
                }
                if step == last {
                    let report = self.build_report(window, cx);
                    *self.outcome.borrow_mut() = Some(report);
                    window.on_next_frame(|_, cx| cx.quit());
                    return false;
                }
                if step >= warmup {
                    let m = (step - warmup) % THEME_SWITCH_PERIOD;
                    if m == THEME_SWITCH_AT - THEME_WINDOW_BEFORE {
                        self.window_start = Some(Box::new(window.frame_duration_snapshot()));
                    }
                    if m == THEME_SWITCH_AT {
                        let choice = theme_switch_target(self.switches);
                        self.switches += 1;
                        self.paints_at_switch = self.total_sheet_paints(cx);
                        self.expected = Some(choice);
                        window.dispatch_action(Box::new(SetTheme { choice }), cx);
                    }
                    if m == THEME_SWITCH_AT + THEME_WINDOW_AFTER
                        && let Some(start) = self.window_start.take()
                    {
                        let end = window.frame_duration_snapshot();
                        let spanned = self.acc.record_span(&start, &end);
                        let present = stats::delta(
                            &end.present_interval_histogram,
                            &start.present_interval_histogram,
                        );
                        match (spanned, present) {
                            (Ok(_), Some(present)) => {
                                let sheet_paints = self
                                    .total_sheet_paints(cx)
                                    .saturating_sub(self.paints_at_switch);
                                self.windows.push(ThemeWindow {
                                    max_present_interval_ns: if present.is_empty() {
                                        0
                                    } else {
                                        present.max()
                                    },
                                    sheet_paints,
                                });
                            }
                            (Err(error), _) => return self.fail(error, window),
                            (_, None) => {
                                return self.fail(
                                    "present-interval histogram subtraction failed".into(),
                                    window,
                                );
                            }
                        }
                    }
                }
                // Every step draws a frame, so the present intervals around a switch are the
                // refresh cadence plus whatever the switch costs.
                self.ws.update(cx, |_, cx| cx.notify());
                self.phase = ThemePhase::Measuring(step + 1);
                true
            }
            ThemePhase::Done => false,
        }
    }

    fn fail(&mut self, error: String, window: &Window) -> bool {
        *self.outcome.borrow_mut() = Some(Err(error));
        window.on_next_frame(|_, cx| cx.quit());
        false
    }

    fn build_report(&mut self, window: &Window, cx: &App) -> Result<Value, String> {
        let end = window.frame_duration_snapshot();
        let draws = end
            .draw_duration_histogram
            .len()
            .saturating_sub(self.draws_start);
        let refresh_nanos = window
            .refresh_interval(cx)
            .map(|interval| interval.as_nanos() as u64);
        let renders = ShellRenderSnapshot::capture(&self.shell, cx).delta(&self.renders_start);

        let mut metrics = Map::new();
        let mut warnings = self.acc.write_metrics(&mut metrics, window, cx, 0.0);
        if let Some(refresh) = refresh_nanos {
            metrics.insert(
                "present_intervals_over_2_refreshes".into(),
                json!(stats::count_over_refreshes(
                    &self.acc.present_interval,
                    refresh,
                    2.0
                )),
            );
            let worst = self
                .windows
                .iter()
                .map(|w| w.max_present_interval_ns)
                .max()
                .unwrap_or(0);
            metrics.insert(
                "switch_max_present_interval_refreshes".into(),
                json!(round(worst as f64 / refresh as f64)),
            );
        }
        metrics.insert("theme_switches".into(), json!(self.switches));
        metrics.insert("switch_windows".into(), json!(self.windows.len()));
        metrics.insert("theme_mismatches".into(), json!(self.mismatches));
        let paints: Vec<u64> = self.windows.iter().map(|w| w.sheet_paints).collect();
        metrics.insert(
            "sheet_paints_per_switch".into(),
            json!({
                "min": paints.iter().min().copied().unwrap_or(0),
                "max": paints.iter().max().copied().unwrap_or(0),
            }),
        );
        memory_metrics(&mut metrics);

        if !recovery_dir_is_empty(&self.recovery_dir) {
            warnings.push("unexpected recovery files written during the theme script".into());
        }
        if self.acc.present_interval.is_empty() {
            warnings.push("no present intervals were recorded in the switch windows".into());
        }
        let expected_switches = self.config.iterations / THEME_SWITCH_PERIOD;
        if self.windows.len() as u32 != expected_switches {
            warnings.push(format!(
                "measured {} switch windows, expected {expected_switches}",
                self.windows.len()
            ));
        }
        if self.mismatches > 0 {
            warnings.push(format!(
                "{} switches did not leave the expected theme active",
                self.mismatches
            ));
        }
        if paints.iter().any(|&p| p != 1) {
            warnings.push(format!(
                "a switch did not repaint the open sheet exactly once (per-switch sheet paints {}..={})",
                paints.iter().min().copied().unwrap_or(0),
                paints.iter().max().copied().unwrap_or(0)
            ));
        }
        let mut details = Map::new();
        details.insert(
            "refresh_interval_ms".into(),
            json!(refresh_nanos.map(|r| round(r as f64 / 1e6))),
        );
        details.insert("switch_period_frames".into(), json!(THEME_SWITCH_PERIOD));
        details.insert(
            "window_frames_around_switch".into(),
            json!(THEME_WINDOW_BEFORE + THEME_WINDOW_AFTER),
        );
        details.insert(
            "per_switch_max_present_interval_ms".into(),
            json!(
                self.windows
                    .iter()
                    .map(|w| round(w.max_present_interval_ns as f64 / 1e6))
                    .collect::<Vec<_>>()
            ),
        );
        details.insert("view_renders".into(), renders.to_json());

        Ok(json!({
            "schema": SCHEMA,
            "kind": "ui",
            "config": self.config.to_json(),
            "environment": environment(window, cx),
            "frames": {
                "drawn": draws,
                "on_time": self.acc.on_time,
                "late": self.acc.late,
                "unmeasured": self.acc.unmeasured,
                "wall_s": round(self.started.elapsed().as_secs_f64()),
            },
            "details": details,
            "warnings": warnings,
            "metrics": metrics,
        }))
    }
}

fn run_theme(config: UiConfig) -> Result<Value, String> {
    mount_shell(
        "ui-theme",
        config.sheet,
        config.docs,
        config.size,
        move |mounted, outcome, _cx| {
            let driver = Rc::new(RefCell::new(ThemeDriver {
                config,
                shell: mounted.shell,
                ws: mounted.ws,
                docs: mounted.docs,
                recovery_dir: mounted.recovery_dir,
                phase: ThemePhase::Startup(3),
                acc: FrameAccumulator::new(),
                window_start: None,
                windows: Vec::new(),
                switches: 0,
                expected: None,
                paints_at_switch: 0,
                mismatches: 0,
                renders_start: ShellRenderSnapshot::default(),
                draws_start: 0,
                started: Instant::now(),
                outcome,
            }));
            (
                driver,
                ThemeDriver::step as fn(&mut ThemeDriver, &mut Window, &mut App) -> bool,
            )
        },
    )
}

// ---- bench run --shell (UB5) ---------------------------------------------------------------

/// Configuration for `bench run --shell` (UB5): the full shell around a real `SheetCanvas`.
#[derive(Clone, Copy, Debug)]
pub struct ShellRunConfig {
    pub sheet: Sheet,
    pub script: Script,
    pub frames: u32,
    pub warmup: u32,
    pub size: (f32, f32),
    pub instrument: Option<InstrumentRate>,
}

impl ShellRunConfig {
    pub fn validate(self) -> Result<Self, String> {
        if !matches!(self.sheet, Sheet::Empty | Sheet::Stress(_)) {
            return Err(format!(
                "bench run --shell --sheet `{}` is unsupported (use empty or a generated stress sheet)",
                self.sheet.name()
            ));
        }
        if !matches!(self.script, Script::Pan | Script::Zoom | Script::Hover) {
            return Err("bench run --shell supports --script pan|zoom|hover".into());
        }
        if self.script == Script::Hover && !matches!(self.sheet, Sheet::Stress(_)) {
            return Err(
                "bench run --shell --script hover requires a generated stress sheet (e.g. 100, 1k, 10k)"
                    .into(),
            );
        }
        if self.instrument.is_some() && self.script != Script::Pan {
            return Err("--instrument requires --script pan".into());
        }
        if self.frames == 0 || self.warmup == 0 {
            return Err("--frames and --warmup must be at least 1".into());
        }
        if self.frames.checked_add(self.warmup).is_none() {
            return Err("--frames + --warmup exceeds u32::MAX".into());
        }
        Ok(self)
    }
}

/// Frames the zoom script spends zooming in, then the same out, by one wheel line per frame.
const SHELL_ZOOM_HALF_PERIOD: u32 = 30;

/// Logical pixels the pan script moves the sheet per frame.
const SHELL_PAN_STEP_PX: f32 = 2.0;

/// Frames per leg of the pan script's back-and-forth pan.
const SHELL_PAN_LEG: u32 = 60;

const INSTRUMENT_PAN_CLEARANCE_PX: f32 = 32.0;
const INSTRUMENT_VIEWPORT_MARGIN_PX: f32 = 16.0;
pub(crate) fn shell_pan_anchor_outside_frame(
    viewport: Bounds<Pixels>,
    frame_origin: Option<gpui::Point<Pixels>>,
) -> Result<gpui::Point<Pixels>, String> {
    let Some(origin) = frame_origin else {
        return Err("missing open floating instrument frame origin".into());
    };
    let (stub_w, stub_h) = DEFAULT_INSTRUMENT_SIZE;
    let vp_left = f32::from(viewport.origin.x);
    let vp_top = f32::from(viewport.origin.y);
    let vp_right = vp_left + f32::from(viewport.size.width);
    let vp_bottom = vp_top + f32::from(viewport.size.height);
    let frame_max_x = vp_left + f32::from(origin.x) + stub_w;
    let frame_max_y = vp_top + f32::from(origin.y) + stub_h;
    let right_x = frame_max_x + INSTRUMENT_PAN_CLEARANCE_PX;
    let center_y = vp_top + f32::from(viewport.size.height) * 0.5;
    if right_x <= vp_right - INSTRUMENT_VIEWPORT_MARGIN_PX
        && center_y >= vp_top + INSTRUMENT_VIEWPORT_MARGIN_PX
        && center_y <= vp_bottom - INSTRUMENT_VIEWPORT_MARGIN_PX
    {
        return Ok(point(px(right_x), px(center_y)));
    }
    let below_y = frame_max_y + INSTRUMENT_PAN_CLEARANCE_PX;
    let center_x = vp_left + f32::from(viewport.size.width) * 0.5;
    if below_y <= vp_bottom - INSTRUMENT_VIEWPORT_MARGIN_PX
        && center_x >= vp_left + INSTRUMENT_VIEWPORT_MARGIN_PX
        && center_x <= vp_right - INSTRUMENT_VIEWPORT_MARGIN_PX
    {
        return Ok(point(px(center_x), px(below_y)));
    }
    Err("no scroll anchor outside floating instrument frame inside sheet viewport".into())
}

pub(crate) fn shell_pan_anchor_valid(
    anchor: gpui::Point<Pixels>,
    viewport: Bounds<Pixels>,
    frame_origin: Option<gpui::Point<Pixels>>,
    open_count: usize,
) -> Result<(), String> {
    let Some(origin) = frame_origin else {
        return Err("floating instrument frame disappeared during pan".into());
    };
    if open_count != 1 {
        return Err(format!(
            "expected only {:?} open during instrumented pan (open_count={open_count})",
            crate::instrument_anim::ANIM_INSTRUMENT_KIND
        ));
    }
    let (stub_w, stub_h) = DEFAULT_INSTRUMENT_SIZE;
    let vp_left = f32::from(viewport.origin.x);
    let vp_top = f32::from(viewport.origin.y);
    let vp_right = vp_left + f32::from(viewport.size.width);
    let vp_bottom = vp_top + f32::from(viewport.size.height);
    let ax = f32::from(anchor.x);
    let ay = f32::from(anchor.y);
    if ax < vp_left + INSTRUMENT_VIEWPORT_MARGIN_PX
        || ax > vp_right - INSTRUMENT_VIEWPORT_MARGIN_PX
        || ay < vp_top + INSTRUMENT_VIEWPORT_MARGIN_PX
        || ay > vp_bottom - INSTRUMENT_VIEWPORT_MARGIN_PX
    {
        return Err(format!(
            "pan scroll anchor ({ax}, {ay}) fell outside sheet viewport margins"
        ));
    }
    let frame_left = vp_left + f32::from(origin.x);
    let frame_top = vp_top + f32::from(origin.y);
    let frame_right = frame_left + stub_w;
    let frame_bottom = frame_top + stub_h;
    if (frame_left..=frame_right).contains(&ax) && (frame_top..=frame_bottom).contains(&ay) {
        return Err(format!(
            "pan scroll anchor ({ax}, {ay}) is covered by floating instrument frame"
        ));
    }
    Ok(())
}

struct ShellRunDriver {
    config: ShellRunConfig,
    shell: Entity<Shell>,
    ws: Entity<Workspace>,
    docs: Vec<Entity<Document>>,
    instrument_stub: Option<WeakEntity<InstrumentStub>>,
    frame_opened: bool,
    erc_settled: bool,
    erc_deadline: Option<Instant>,
    step: u32,
    startup: u32,
    anchor: Option<gpui::Point<Pixels>>,
    anchor_geometry: Option<(Bounds<Pixels>, gpui::Point<Pixels>)>,
    hover_targets: Vec<HoverTarget>,
    hover_transitions: u64,
    hover_mismatches: u64,
    net_highlight_frames: u64,
    last_hovered: Option<ItemId>,
    expected_hovered: Option<ItemId>,
    baseline: Option<Box<FrameDurationSnapshot>>,
    draws_before_warmup: u64,
    draws_start: u64,
    sheet_paints_start: u64,
    overlay_paints_start: u64,
    renders_start: ShellRenderSnapshot,
    inst_layer_renders_start: u64,
    stub_ticks_start: u64,
    stub_paints_start: u64,
    stub_renders_start: u64,
    previous_counts: AllocCounts,
    allocs: Vec<AllocCounts>,
    started: Instant,
    trace: Option<FrameTrace>,
    outcome: Outcome,
}

impl ShellRunDriver {
    fn new(
        config: ShellRunConfig,
        shell: Entity<Shell>,
        ws: Entity<Workspace>,
        docs: Vec<Entity<Document>>,
        trace: Option<FrameTrace>,
        outcome: Outcome,
    ) -> Self {
        let frames = config.frames as usize;
        Self {
            config,
            shell,
            ws,
            docs,
            instrument_stub: None,
            frame_opened: false,
            erc_settled: false,
            erc_deadline: None,
            step: 0,
            startup: 3,
            anchor: None,
            anchor_geometry: None,
            hover_targets: Vec::new(),
            hover_transitions: 0,
            hover_mismatches: 0,
            net_highlight_frames: 0,
            last_hovered: None,
            expected_hovered: None,
            baseline: None,
            draws_before_warmup: 0,
            draws_start: 0,
            sheet_paints_start: 0,
            overlay_paints_start: 0,
            renders_start: ShellRenderSnapshot::default(),
            inst_layer_renders_start: 0,
            stub_ticks_start: 0,
            stub_paints_start: 0,
            stub_renders_start: 0,
            previous_counts: AllocCounts::now(),
            allocs: Vec::with_capacity(frames),
            started: Instant::now(),
            trace,
            outcome,
        }
    }

    fn total_sheet_paints(&self, cx: &App) -> u64 {
        self.docs
            .iter()
            .filter_map(|d| d.read(cx).canvas().read(cx).overlay())
            .map(|o| o.read(cx).sheet_paint_count(cx))
            .sum()
    }

    fn instrument_layer(&self, cx: &App) -> Option<Entity<InstrumentLayer>> {
        self.ws.read(cx).instrument_layer().cloned()
    }

    fn step(&mut self, window: &mut Window, cx: &mut App) -> bool {
        if self.startup > 0 {
            self.startup -= 1;
            self.ws.update(cx, |_, cx| cx.notify());
            return true;
        }
        let Some(doc) = self.docs.first().cloned() else {
            return self.fail("no bench document".into(), window);
        };
        if self.anchor.is_none() {
            let viewport = doc.read(cx).canvas().read(cx).viewport();
            if f32::from(viewport.size.width) <= 0.0 || f32::from(viewport.size.height) <= 0.0 {
                return self.fail("the sheet area was not laid out".into(), window);
            }
            if let Some(rate) = self.config.instrument {
                if !self.frame_opened {
                    // B10 / Q5: attribute overlay paint and hover work to Omnia, GPUI's to GPUI.
                    if let Some(overlay) = doc.read(cx).canvas().read(cx).overlay() {
                        overlay.update(cx, |o, _| {
                            o.set_paint_scope(Some(Rc::new(crate::hover::BenchOverlayScope)));
                        });
                    }
                    window.dispatch_action(
                        Box::new(ToggleInstrument {
                            kind: crate::instrument_anim::ANIM_INSTRUMENT_KIND,
                        }),
                        cx,
                    );
                    self.ws.update(cx, |_, cx| cx.notify());
                    self.frame_opened = true;
                    return true;
                }
                if self.instrument_stub.is_none() {
                    let Some(layer) = self.instrument_layer(cx) else {
                        return self.fail("the workspace has no instrument layer".into(), window);
                    };
                    if !layer
                        .read(cx)
                        .is_open(crate::instrument_anim::ANIM_INSTRUMENT_KIND)
                        || layer.read(cx).open_count() != 1
                    {
                        return self.fail(
                            format!(
                                "{:?} floating frame failed to open",
                                crate::instrument_anim::ANIM_INSTRUMENT_KIND
                            ),
                            window,
                        );
                    }
                    let current_theme = theme::theme(cx);
                    let stub = cx.new(|_| {
                        InstrumentStub::new(current_theme)
                            .with_rate(rate)
                            .with_paint_scope(Rc::new(BenchInstrumentScope))
                    });
                    self.instrument_stub = Some(stub.downgrade());
                    layer.update(cx, |layer, cx| {
                        layer.set_content(
                            crate::instrument_anim::ANIM_INSTRUMENT_KIND,
                            stub.into(),
                            cx,
                        );
                    });
                    self.erc_deadline = Some(Instant::now() + Duration::from_secs(10));
                    return true;
                }
                if !self.erc_settled {
                    if let Some(deadline) = self.erc_deadline
                        && Instant::now() > deadline
                    {
                        return self.fail(
                            "run --shell --instrument timed out waiting for initial debounced ERC and first stub paint"
                                .into(),
                            window,
                        );
                    }
                    let doc_pair = self.ws.read(cx).active_document().map(|d| {
                        let raw = d.read(cx).doc().read(cx);
                        (raw.lineage(), raw.revision())
                    });
                    let erc_ready = self.ws.read(cx).sim_controller().is_some_and(|sc| {
                        let pair = sc.read(cx).erc_pair();
                        pair.is_some() && pair == doc_pair
                    });
                    let stub_painted = self
                        .instrument_stub
                        .as_ref()
                        .and_then(WeakEntity::upgrade)
                        .is_some_and(|stub| stub.read(cx).paint_count() > 0);
                    if !(erc_ready && stub_painted) {
                        return true;
                    }
                    self.erc_settled = true;
                }
                let Some(layer) = self.instrument_layer(cx) else {
                    return self.fail("the workspace has no instrument layer".into(), window);
                };
                let (open_count, frame_origin) = {
                    let layer_ref = layer.read(cx);
                    (
                        layer_ref.open_count(),
                        layer_ref.frame_origin(crate::instrument_anim::ANIM_INSTRUMENT_KIND),
                    )
                };
                if open_count != 1 {
                    return self.fail(
                        format!(
                            "expected only {:?} open before instrumented pan (open_count={open_count})",
                            crate::instrument_anim::ANIM_INSTRUMENT_KIND
                        ),
                        window,
                    );
                }
                let anchor = match shell_pan_anchor_outside_frame(viewport, frame_origin) {
                    Ok(anchor) => anchor,
                    Err(err) => return self.fail(err, window),
                };
                self.anchor = Some(anchor);
                self.anchor_geometry = frame_origin.map(|origin| (viewport, origin));
                window.dispatch_event(mouse_move(anchor, None), cx);
                return true;
            }
            // B10 / Q5: attribute overlay paint and hover work to Omnia, GPUI's to GPUI.
            if let Some(overlay) = doc.read(cx).canvas().read(cx).overlay() {
                overlay.update(cx, |o, _| {
                    o.set_paint_scope(Some(Rc::new(crate::hover::BenchOverlayScope)))
                });
            }
            if self.config.script == Script::Hover {
                let camera = doc.read(cx).canvas().read(cx).camera().clone();
                let targets =
                    match build_hover_targets(doc.read(cx).doc().read(cx), &camera, viewport) {
                        Ok(targets) => targets,
                        Err(err) => return self.fail(err, window),
                    };
                // Park on the last target so step 0 (targets[0]) always changes hover and draws.
                let seed = targets.last().copied().unwrap_or(targets[0]).screen;
                self.hover_targets = targets;
                self.anchor = Some(seed);
                window.dispatch_event(mouse_move(seed, None), cx);
                return true;
            }
            let centre = point(
                viewport.origin.x + viewport.size.width * 0.5,
                viewport.origin.y + viewport.size.height * 0.5,
            );
            self.anchor = Some(centre);
            window.dispatch_event(mouse_move(centre, None), cx);
            return true;
        }

        let warmup = self.config.warmup;
        let last = warmup + self.config.frames;
        let step = self.step;
        if step == 0 {
            self.draws_before_warmup = window
                .frame_duration_snapshot()
                .draw_duration_histogram
                .len();
        }
        if step == warmup {
            let snapshot = window.frame_duration_snapshot();
            self.draws_start = snapshot.draw_duration_histogram.len();
            self.baseline = Some(Box::new(snapshot));
            self.sheet_paints_start = self.total_sheet_paints(cx);
            if let Some(overlay) = doc.read(cx).canvas().read(cx).overlay() {
                let overlay_ref = overlay.read(cx);
                self.overlay_paints_start = overlay_ref.overlay_paint_count();
                self.last_hovered = overlay_ref.hovered();
            }
            self.renders_start = ShellRenderSnapshot::capture(&self.shell, cx);
            if self.config.instrument.is_some() {
                let Some(layer) = self.instrument_layer(cx) else {
                    return self.fail("instrument layer disappeared".into(), window);
                };
                let Some(stub_entity) = self.instrument_stub.as_ref().and_then(WeakEntity::upgrade)
                else {
                    return self.fail("hosted InstrumentStub disappeared".into(), window);
                };
                self.inst_layer_renders_start = layer.read(cx).render_count();
                let stub = stub_entity.read(cx);
                self.stub_ticks_start = stub.tick_count();
                self.stub_paints_start = stub.paint_count();
                self.stub_renders_start = stub.render_count();
            }
            self.previous_counts = AllocCounts::now();
            self.started = Instant::now();
        } else if step > warmup && step <= last {
            let counts = AllocCounts::now();
            self.allocs.push(counts.since(self.previous_counts));
            self.previous_counts = counts;
            if self.config.script == Script::Hover
                && let Some(overlay) = doc.read(cx).canvas().read(cx).overlay()
            {
                let view = overlay.read(cx);
                let hovered = view.hovered();
                if hovered != self.expected_hovered {
                    self.hover_mismatches += 1;
                }
                if hovered != self.last_hovered {
                    self.hover_transitions += 1;
                    self.last_hovered = hovered;
                }
                if !view.highlighted_wires().is_empty() {
                    self.net_highlight_frames += 1;
                }
            }
        }
        if step == last {
            let report = self.report(window, cx);
            *self.outcome.borrow_mut() = Some(report);
            window.on_next_frame(|_, cx| cx.quit());
            return false;
        }

        let anchor = self.anchor.unwrap_or_default();
        if self.config.instrument.is_some() {
            let viewport = doc.read(cx).canvas().read(cx).viewport();
            let Some(layer) = self.instrument_layer(cx) else {
                return self.fail("instrument layer disappeared".into(), window);
            };
            let (open_count, frame_origin) = {
                let layer_ref = layer.read(cx);
                (
                    layer_ref.open_count(),
                    layer_ref.frame_origin(crate::instrument_anim::ANIM_INSTRUMENT_KIND),
                )
            };
            let current_geometry = frame_origin.map(|origin| (viewport, origin));
            if open_count != 1 || current_geometry != self.anchor_geometry {
                if let Err(err) = shell_pan_anchor_valid(anchor, viewport, frame_origin, open_count)
                {
                    return self.fail(err, window);
                }
                self.anchor_geometry = current_geometry;
            }
        }
        match self.config.script {
            Script::Pan => {
                // A touchpad pan under a still pointer, back and forth along a diagonal: the
                // world point under the pointer, and so the cursor readout, moves every frame
                // (a middle-button drag keeps it fixed).
                let before_camera = self.config.instrument.map(|_| {
                    doc.read(cx)
                        .canvas()
                        .read(cx)
                        .camera()
                        .world_to_screen(omnia_doc::Pt::ZERO)
                });
                let sign = if (step / SHELL_PAN_LEG).is_multiple_of(2) {
                    1.0
                } else {
                    -1.0
                };
                let d = px(sign * SHELL_PAN_STEP_PX);
                window.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position: anchor,
                        delta: ScrollDelta::Pixels(point(d, d * 0.5)),
                        ..Default::default()
                    }),
                    cx,
                );
                if let Some(before) = before_camera {
                    let after = doc
                        .read(cx)
                        .canvas()
                        .read(cx)
                        .camera()
                        .world_to_screen(omnia_doc::Pt::ZERO);
                    if (after.x - before.x).abs() < 1e-6 && (after.y - before.y).abs() < 1e-6 {
                        return self.fail(
                            format!(
                                "instrumented pan scroll at step {step} did not move sheet camera"
                            ),
                            window,
                        );
                    }
                }
            }
            Script::Zoom => {
                let inward = (step / SHELL_ZOOM_HALF_PERIOD).is_multiple_of(2);
                window.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position: anchor,
                        delta: ScrollDelta::Lines(point(0.0, if inward { 1.0 } else { -1.0 })),
                        ..Default::default()
                    }),
                    cx,
                );
            }
            Script::Hover => {
                let target = self.hover_targets[step as usize % self.hover_targets.len()];
                self.expected_hovered = target.expected;
                window.dispatch_event(mouse_move(target.screen, None), cx);
            }
            _ => {}
        }
        self.step += 1;
        true
    }

    fn fail(&mut self, error: String, window: &Window) -> bool {
        *self.outcome.borrow_mut() = Some(Err(error));
        window.on_next_frame(|_, cx| cx.quit());
        false
    }

    fn report(&mut self, window: &Window, cx: &App) -> Result<Value, String> {
        let base = self.baseline.as_deref().ok_or("no baseline snapshot")?;
        let end = window.frame_duration_snapshot();
        let warmup_draws = base
            .draw_duration_histogram
            .len()
            .checked_sub(self.draws_before_warmup)
            .ok_or("draw count regressed during warm-up")?;
        let mut acc = FrameAccumulator::new();
        acc.record_span(base, &end)?;
        let draws = end
            .draw_duration_histogram
            .len()
            .saturating_sub(self.draws_start);
        let renders = ShellRenderSnapshot::capture(&self.shell, cx).delta(&self.renders_start);
        let sheet_paints = self
            .total_sheet_paints(cx)
            .saturating_sub(self.sheet_paints_start);

        let mut metrics = Map::new();
        let mut warnings = acc.write_metrics(&mut metrics, window, cx, 0.0);
        if warmup_draws != u64::from(self.config.warmup) {
            warnings.push(format!(
                "baseline snapshot covers {warmup_draws} warm-up draws, expected {}",
                self.config.warmup
            ));
        }
        let mut ours: Vec<f64> = self.allocs.iter().map(|a| a.ours_allocs as f64).collect();
        let mut total: Vec<f64> = self.allocs.iter().map(|a| a.total_allocs as f64).collect();
        let mut ours_bytes: Vec<f64> = self.allocs.iter().map(|a| a.ours_bytes as f64).collect();
        let mut total_bytes: Vec<f64> = self.allocs.iter().map(|a| a.total_bytes as f64).collect();
        let summary = |samples: &mut Vec<f64>| {
            Summary::from_samples(samples).map_or(Value::Null, |s| s.to_json())
        };
        metrics.insert(
            "allocs_per_frame".into(),
            json!({ "ours": summary(&mut ours), "total": summary(&mut total) }),
        );
        metrics.insert(
            "alloc_bytes_per_frame".into(),
            json!({ "ours": summary(&mut ours_bytes), "total": summary(&mut total_bytes) }),
        );
        metrics.insert("sheet_paints".into(), json!(sheet_paints));
        memory_metrics(&mut metrics);

        // UB5 asks that the readouts change every frame while the allocations are counted.
        if renders.readouts < u64::from(self.config.frames) / 2 {
            warnings.push(format!(
                "the status readouts re-rendered {} times in {} frames",
                renders.readouts, self.config.frames
            ));
        }
        if draws < u64::from(self.config.frames) / 2 {
            warnings.push(format!(
                "GPUI drew {draws} frames during {} steps",
                self.config.frames
            ));
        }

        let diagnostic_trace = self.trace.as_mut().map(FrameTrace::collect);
        let mut cfg = json!({
            "sheet": self.config.sheet.name(),
            "script": self.config.script.name(),
            "shell": true,
            "frames": self.config.frames,
            "warmup": self.config.warmup,
            "window_logical": [self.config.size.0, self.config.size.1],
            // Q5 scope of `ours` here: the overlay's paint and hover work through
            // `OverlayPaintScope`, as drag-part does. `SheetCanvas` and `Readouts` paints
            // run outside any scope and count in `total` only (see U1.10.md).
            "ours_scope": "overlay",
        });
        if diagnostic_trace.is_some() {
            cfg["diagnostic_trace"] = json!(true);
        }
        let mut view_renders = renders.to_json();
        let mut details = Map::new();
        let mut instrument_report = None;
        if let Some(rate) = self.config.instrument {
            let layer = self
                .instrument_layer(cx)
                .ok_or("missing instrument layer during report")?;
            let inst_layer_renders = layer
                .read(cx)
                .render_count()
                .saturating_sub(self.inst_layer_renders_start);
            let frame_origin = layer
                .read(cx)
                .frame_origin(crate::instrument_anim::ANIM_INSTRUMENT_KIND)
                .map(|p| {
                    [
                        round(f64::from(f32::from(p.x))),
                        round(f64::from(f32::from(p.y))),
                    ]
                });
            let stub_entity = self
                .instrument_stub
                .as_ref()
                .and_then(WeakEntity::upgrade)
                .ok_or("hosted InstrumentStub missing during report")?;
            let stub = stub_entity.read(cx);
            let stub_ticks = stub.tick_count().saturating_sub(self.stub_ticks_start);
            let stub_paints = stub.paint_count().saturating_sub(self.stub_paints_start);
            let stub_renders = stub.render_count().saturating_sub(self.stub_renders_start);
            let stride = frame_stride(window.refresh_interval(cx), rate);
            let expected_inst = draws / u64::from(stride.max(1));
            if stub_ticks < expected_inst {
                warnings.push(format!(
                    "InstrumentStub ticked only {stub_ticks} times in {draws} drawn frames (expected >= {expected_inst})"
                ));
            }
            if stub_paints < expected_inst {
                warnings.push(format!(
                    "InstrumentStub painted only {stub_paints} times in {draws} drawn frames (expected >= {expected_inst})"
                ));
            }
            if stub_renders < expected_inst {
                warnings.push(format!(
                    "InstrumentStub rendered only {stub_renders} times in {draws} drawn frames (expected >= {expected_inst})"
                ));
            }
            cfg["instrument"] = json!(true);
            cfg["instrument_hz"] = json!(rate.hz());
            cfg["ours_scope"] = json!("overlay+stub");
            if let Some(obj) = view_renders.as_object_mut() {
                obj.insert("instrument_layer".into(), json!(inst_layer_renders));
            }
            details.insert(
                "refresh_interval_ms".into(),
                json!(
                    window
                        .refresh_interval(cx)
                        .map(|r| round(r.as_secs_f64() * 1000.0))
                ),
            );
            let (stub_w, stub_h) = DEFAULT_INSTRUMENT_SIZE;
            instrument_report = Some(json!({
                "kind": format!("{:?}", crate::instrument_anim::ANIM_INSTRUMENT_KIND),
                "hz": rate.hz(),
                "stride": stride,
                "ticks": stub_ticks,
                "paints": stub_paints,
                "renders": stub_renders,
                "layer_renders": inst_layer_renders,
                "frame_origin_logical": frame_origin,
                "size_logical": [stub_w, stub_h],
            }));
        }
        details.insert("view_renders".into(), view_renders);
        if self.config.script == Script::Hover {
            let overlay_paints = self
                .docs
                .first()
                .and_then(|d| d.read(cx).canvas().read(cx).overlay())
                .map_or(0, |o| {
                    o.read(cx)
                        .overlay_paint_count()
                        .saturating_sub(self.overlay_paints_start)
                });
            if self.hover_mismatches > 0 {
                warnings.push(format!(
                    "hover hit mismatches: {} of {} steps",
                    self.hover_mismatches, self.config.frames
                ));
            }
            if self.hover_transitions < u64::from(self.config.frames) / 2 {
                warnings.push(format!(
                    "hover transitioned only {} times in {} frames",
                    self.hover_transitions, self.config.frames
                ));
            }
            if self.net_highlight_frames == 0 {
                warnings.push("hover sweep never triggered NetHighlight on a wire".into());
            }
            details.insert("hover_targets".into(), json!(self.hover_targets.len()));
            details.insert("hover_transitions".into(), json!(self.hover_transitions));
            details.insert("hover_mismatches".into(), json!(self.hover_mismatches));
            details.insert(
                "net_highlight_frames".into(),
                json!(self.net_highlight_frames),
            );
            details.insert("overlay_paints".into(), json!(overlay_paints));
        }

        let mut report = json!({
            "schema": SCHEMA,
            "kind": "run",
            "config": cfg,
            "environment": environment(window, cx),
            "frames": {
                "startup_draws": self.draws_before_warmup,
                "drawn": draws,
                "on_time": acc.on_time,
                "late": acc.late,
                "unmeasured": acc.unmeasured,
                "wall_s": round(self.started.elapsed().as_secs_f64()),
            },
            "details": details,
            "warnings": warnings,
            "metrics": metrics,
            "diagnostic_trace": diagnostic_trace,
        });
        if let Some(instrument) = instrument_report {
            report["instrument"] = instrument;
        }
        Ok(report)
    }
}

/// Runs `bench run --shell --sheet S --script pan|zoom` (UB5) or `--script pan --instrument` (U5.5).
pub fn run_shell(config: ShellRunConfig) -> Result<Value, String> {
    let config = config.validate()?;
    let tracing = std::env::var_os("OMNIA_BENCH_TRACE").is_some();
    let enabled_trace = tracing && gpui::set_trace_enabled(true);
    watchdog(
        "run --shell",
        Duration::from_secs(60)
            + Duration::from_millis(
                100u64.saturating_mul(u64::from(config.frames) + u64::from(config.warmup)),
            ),
    );
    let result = mount_shell(
        "run-shell",
        config.sheet,
        1,
        config.size,
        move |mounted, outcome, cx| {
            let trace = tracing.then(|| FrameTrace::new(cx));
            let driver = Rc::new(RefCell::new(ShellRunDriver::new(
                config,
                mounted.shell,
                mounted.ws,
                mounted.docs,
                trace,
                outcome,
            )));
            (
                driver,
                ShellRunDriver::step as fn(&mut ShellRunDriver, &mut Window, &mut App) -> bool,
            )
        },
    );
    if enabled_trace {
        gpui::set_trace_enabled(false);
    }
    result
}

#[cfg(all(test, feature = "headless"))]
pub(crate) fn run_headless_shell_pan_instrument(
    what: &'static str,
    sheet: Sheet,
    rate: InstrumentRate,
    frames: u32,
    warmup: u32,
) -> Result<Value, String> {
    use gpui::{TestAppContext, VisualTestContext};

    let config = ShellRunConfig {
        sheet,
        script: Script::Pan,
        frames,
        warmup,
        size: SHELL_WINDOW,
        instrument: Some(rate),
    }
    .validate()?;
    let state = TempStateDir::new(what)?;
    let doc = build_doc(sheet, 0)?;
    let mut app = TestAppContext::single();
    app.update(|cx| install_shell_globals(&state, false, cx))?;
    let ws_slot = Rc::new(RefCell::new(None));
    let w_out = ws_slot.clone();
    let handle = app.add_window(move |window, cx| {
        let ws = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
        *w_out.borrow_mut() = Some(ws.clone());
        Shell::new(ws, window, cx)
    });
    let shell = handle.entity(&app).expect("shell entity");
    let mut cx = VisualTestContext::from_window(handle.into(), &app);
    cx.run_until_parked();
    let ws = ws_slot.borrow().clone().expect("workspace created");
    let doc_handle = cx.update(|window, cx| {
        let entity = cx.new(|_| doc);
        let handle = ws
            .update(cx, |ws, cx| {
                ws.open_doc(entity, None, "Sheet 1".into(), window, cx)
            })
            .expect("open doc");
        ws.update(cx, |ws, cx| ws.activate(0, window, cx));
        handle
    });
    cx.run_until_parked();

    let trace = Some(cx.update(|_, cx| FrameTrace::new(cx)));
    let outcome: Outcome = Rc::new(RefCell::new(None));
    let driver = Rc::new(RefCell::new(ShellRunDriver::new(
        config,
        shell,
        ws,
        vec![doc_handle],
        trace,
        outcome.clone(),
    )));
    cx.update(|window, _| schedule_driver(window, driver, ShellRunDriver::step));

    for _ in 0..400 {
        cx.background_executor
            .advance_clock(Duration::from_millis(20));
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
        });
        cx.run_until_parked();
        if let Some(res) = outcome.borrow_mut().take() {
            assert!(recovery_dir_is_empty(&state.recovery_dir()));
            return res;
        }
    }
    Err("headless shell pan+instrument driver did not finish within 400 simulated frames".into())
}

// ---- bench start --shell (UB1) -------------------------------------------------------------

/// The child of `bench start --shell`: mounts the full shell on an empty sheet with isolated
/// state, prints [`READY_LINE`] once its first frame has been drawn and presented, and quits.
///
/// The ready line is printed from a task spawned by the first next-frame callback; GPUI runs
/// that callback before the frame's draw and present, and the task after them, as
/// `StartView`'s spawned task does for `bench start`.
pub fn start_child_shell(window_size: (f32, f32)) -> Result<(), String> {
    watchdog("start child --shell", Duration::from_secs(30));
    let state = Rc::new(TempStateDir::new("start-shell")?);
    let state_for_app = state.clone();
    let result = run_shell_app("start --shell", state.clone(), move |cx, outcome| {
        install_shell_globals(&state_for_app, false, cx)?;
        let options = shell_window_options(window_size, cx, false);
        cx.open_window(options, move |window, cx| {
            #[cfg(not(target_os = "linux"))]
            window.resize(size(px(window_size.0), px(window_size.1)));
            let ws = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
            let shell = cx.new(|cx| Shell::new(ws, window, cx));
            report_ready_after_first_frame(window, cx, outcome);
            shell
        })
        .map_err(|e| format!("open shell window: {e}"))?;
        cx.activate(true);
        Ok(())
    });
    drop(state);
    match result {
        Err(error) => Err(error),
        Ok(_) => Ok(()),
    }
}

/// What the foreground journal says about presents: a present GPUI submitted, or the arrival of
/// the next frame request and where it came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PresentStep {
    Submitted,
    Request(FrameRequestSource),
    /// Entries were lost, so nothing before them proves anything.
    Lost,
}

fn present_steps(collector: &mut ForegroundJournalCollector, steps: &mut Vec<PresentStep>) {
    let entries = collector.collect_unseen().entries;
    steps.extend(entries.iter().filter_map(|entry| match entry {
        ForegroundJournalEntry::Boundary(IntervalBoundary::Presented(_))
        | ForegroundJournalEntry::Event(ForegroundEvent::Present(_)) => {
            Some(PresentStep::Submitted)
        }
        ForegroundJournalEntry::PlatformSignal(signal) => Some(PresentStep::Request(signal.source)),
        ForegroundJournalEntry::Discontinuity { .. } => Some(PresentStep::Lost),
        _ => None,
    }));
}

/// Whether the last present submitted within the first `at_ready` steps reached the compositor.
///
/// GPUI records a present as submitted even when the renderer could not present. Read at the
/// pinned revision (`gpui_linux/src/linux/wayland/window.rs`, `complete_frame` and
/// `frame_callback_fired`): after a first present that failed, Wayland asks for the next frame
/// from a retry timer (`LocalSchedule`); only after one that succeeded does it wait for the
/// compositor's frame callback (`NativeCallback`). Other platforms send native callbacks either
/// way, so this proves nothing there.
fn present_confirmed(steps: &[PresentStep], at_ready: usize) -> bool {
    let submitted = steps[..at_ready]
        .iter()
        .rposition(|step| *step == PresentStep::Submitted);
    submitted.is_some_and(|at| {
        steps.get(at + 1) == Some(&PresentStep::Request(FrameRequestSource::NativeCallback))
    })
}

/// Prints [`READY_LINE`] after the first frame, then waits for the frame request that follows it
/// to print the window's facts ([`WINDOW_LINE`]) and quit. The parent stops its clock at the
/// ready line, so what comes after is not timed. On Linux the run fails if that first frame was
/// not really presented.
fn report_ready_after_first_frame(window: &Window, cx: &App, outcome: Outcome) {
    let collector = cx.foreground_journal().collector();
    report_ready(window, collector, outcome);
}

fn report_ready(window: &Window, mut collector: ForegroundJournalCollector, outcome: Outcome) {
    window.on_next_frame(move |window, cx| {
        let handle = window.window_handle();
        // GPUI presents this frame straight after this callback, so these are the frame's own:
        // a configure that arrives later must not vouch for it.
        let (scale, viewport) = (window.scale_factor(), window.viewport_size());
        let fullscreen = window.is_fullscreen();
        cx.spawn(async move |cx| {
            let drawn = cx
                .update_window(handle, |_, window, _| {
                    window
                        .frame_duration_snapshot()
                        .draw_duration_histogram
                        .len()
                })
                .unwrap_or(0);
            if drawn == 0 {
                // No frame yet: wait for the next one.
                let _ = cx.update_window(handle, |_, window, _| {
                    report_ready(window, collector, outcome)
                });
                return;
            }
            {
                let mut stdout = std::io::stdout().lock();
                let _ = writeln!(stdout, "{READY_LINE}");
                let _ = stdout.flush();
            }
            let mut steps = Vec::new();
            present_steps(&mut collector, &mut steps);
            let at_ready = steps.len();
            let _ = cx.update_window(handle, |_, window, _| {
                window.on_next_frame(move |window, cx| {
                    present_steps(&mut collector, &mut steps);
                    let confirmed =
                        cfg!(target_os = "linux").then(|| present_confirmed(&steps, at_ready));
                    *outcome.borrow_mut() = Some(if confirmed == Some(false) {
                        Err(format!("the first frame was not presented: {steps:?}"))
                    } else {
                        let mut facts = environment(window, cx);
                        facts["present_confirmed"] = json!(confirmed);
                        facts["first_frame"] = json!({
                            "scale_factor": scale,
                            "viewport_logical":
                                [f32::from(viewport.width), f32::from(viewport.height)],
                            "fullscreen": fullscreen,
                        });
                        println!("{WINDOW_LINE}{facts}");
                        Ok(Value::Null)
                    });
                    cx.quit();
                });
            });
        })
        .detach();
    });
}

// ---- bench start --home --recent N (U3.8: UB1 Home) ------------------------------------------

/// The recent-files state `bench start --home --recent N` launches over. The preview is built
/// once, from a `10k` document, so each card carries the capped worst case (`MAX_PREVIEW_PRIMITIVES`,
/// `U4.6`). [`HomeSeed::materialize`] writes a fresh state directory for every run, before the
/// timed spawn, because the child deletes its state directory on quit.
pub struct HomeSeed {
    recent: usize,
    preview: Option<PreviewSummary>,
    parts: u32,
    doc_bytes: Vec<u8>,
    projects: ProjectList,
    /// Holds the project folders. Home only reads them, so every run uses the same ones.
    _project_files: Option<TempStateDir>,
}

/// What each saved project of `bench start --home --projects N` holds: exactly as much as a scan
/// examines (`UK19`), over every folder level it enters.
pub const PROJECT_LIMITS: ScanLimits = PROJECT_SCAN_LIMITS;
/// Enough to fill Home's scan slots many times; each project is 20,000 files.
const MAX_SEED_PROJECTS: usize = 8;

/// Writes a project of `PROJECT_LIMITS` size at `root`, and checks that a scan sees all of it.
fn write_project(root: &Path, design: &[u8]) -> Result<(), String> {
    let mut folders = vec![root.to_path_buf()];
    for depth in 1..=PROJECT_LIMITS.depth {
        folders.push(folders[depth - 1].join(format!("level-{depth}")));
    }
    let deepest = &folders[PROJECT_LIMITS.depth];
    std::fs::create_dir_all(deepest).map_err(|e| format!("create project: {e}"))?;
    // Each folder below the project is an entry as well.
    for i in 0..PROJECT_LIMITS.entries - PROJECT_LIMITS.depth {
        let folder = &folders[i % folders.len()];
        let (path, bytes) = if i < PROJECT_LIMITS.designs {
            (folder.join(format!("design-{i:05}.omnia")), design)
        } else {
            (folder.join(format!("notes-{i:05}.txt")), &b""[..])
        };
        std::fs::write(&path, bytes).map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    match scan_project(root, &PROJECT_LIMITS) {
        ProjectContents::Found { designs, complete } if complete => {
            if designs.len() == PROJECT_LIMITS.designs {
                return Ok(());
            }
            Err(format!("the seeded project has {} designs", designs.len()))
        }
        other => Err(format!("the seeded project scans as {}", other.label())),
    }
}

impl HomeSeed {
    pub fn new(recent: usize, projects: usize) -> Result<Self, String> {
        if projects > MAX_SEED_PROJECTS {
            return Err(format!("--projects must be 0..={MAX_SEED_PROJECTS}"));
        }
        if recent == 0 || recent > omnia_app::persist::RECENT_FILES_MAX {
            return Err(format!(
                "--recent must be 1..={} (UK13)",
                omnia_app::persist::RECENT_FILES_MAX
            ));
        }
        let big = build_doc(Sheet::Stress(StressSheet::Parts10k), 0)?;
        let preview = PreviewSummary::from_doc(&big);
        let parts = u32::try_from(big.part_count()).map_err(|_| "part count overflows u32")?;
        let (doc_bytes, _) = files::serialize_doc(&Doc::new()).map_err(|e| format!("{e:?}"))?;
        let mut list = ProjectList::new();
        let mut project_files = None;
        if projects > 0 {
            let files = TempStateDir::new("start-home-projects")?;
            for i in 0..projects {
                let root = files.root().join(format!("project-{i}"));
                write_project(&root, &doc_bytes)?;
                list.add(root).map_err(|e| format!("{e:?}"))?;
            }
            project_files = Some(files);
        }
        Ok(Self {
            recent,
            preview,
            parts,
            doc_bytes,
            projects: list,
            _project_files: project_files,
        })
    }

    /// Primitives (boxes plus wire runs) in each card's preview.
    pub fn preview_primitives(&self) -> usize {
        self.preview.as_ref().map_or(0, PreviewSummary::len)
    }

    pub fn recent(&self) -> usize {
        self.recent
    }

    /// Writes a fresh isolated state directory holding `recent` existing `.omnia` files and a
    /// `recent.ron` naming them, newest first. The child removes it when it quits; dropping the
    /// returned directory removes it too, whatever became of the child.
    pub(crate) fn materialize(&self) -> Result<TempStateDir, String> {
        let state = TempStateDir::new("start-home")?;
        let designs = state.root().join("designs");
        std::fs::create_dir_all(&designs).map_err(|e| format!("create designs dir: {e}"))?;
        let now = SystemTime::now();
        let mut recent = RecentFiles::default();
        // `record` puts the entry first, so record the oldest first.
        for i in (0..self.recent).rev() {
            let path = designs.join(format!("design-{i:02}.omnia"));
            files::save_bytes(&path, &self.doc_bytes)
                .map_err(|e| format!("write {}: {e:?}", path.display()))?;
            recent.record(RecentEntry {
                path,
                opened: now - Duration::from_secs(60 * (i as u64 + 1)),
                center: (0, 0),
                zoom: 1.0,
                parts: self.parts,
                preview: self.preview.clone(),
            });
        }
        recent
            .save(&state.root().join("recent.ron"))
            .map_err(|e| format!("write recent.ron: {e:?}"))?;
        if !self.projects.is_empty() {
            self.projects
                .save(&state.root().join("projects.ron"))
                .map_err(|e| format!("write projects.ron: {e:?}"))?;
        }
        Ok(state)
    }
}

/// The child of `bench start --home --recent N`: mounts `Shell` on Home over the seeded state in
/// `state_root`, loading `recent.ron` the way app startup does, prints [`READY_LINE`] once its
/// first frame has been drawn and presented, and quits.
pub fn start_child_home(
    window_size: (f32, f32),
    state_root: PathBuf,
    recent: usize,
    projects: usize,
) -> Result<(), String> {
    watchdog("start child --home", Duration::from_secs(30));
    let state = Rc::new(TempStateDir::adopt(state_root));
    let state_for_app = state.clone();
    let result = run_shell_app("start --home", state.clone(), move |cx, outcome| {
        install_shell_globals(&state_for_app, false, cx)?;
        // The real startup read of `recent.ron` (`install_recent_files`), inside the timed span.
        let loaded = RecentFiles::load_or_default(&state_for_app.root().join("recent.ron"));
        if let Some(error) = loaded.error() {
            return Err(format!("recent.ron is unreadable: {error:?}"));
        }
        let recent_files = loaded.into_value();
        if recent_files.len() != recent {
            return Err(format!(
                "recent.ron holds {} entries, expected {recent}",
                recent_files.len()
            ));
        }
        cx.set_global(recent_files);
        // Likewise `projects.ron` (`install_projects`). Home starts its scans when it is built.
        let loaded = ProjectList::load_or_default(&state_for_app.root().join("projects.ron"));
        if let Some(error) = loaded.error() {
            return Err(format!("projects.ron is unreadable: {error:?}"));
        }
        cx.set_global(loaded.into_value());
        let options = shell_window_options(window_size, cx, false);
        cx.open_window(options, move |window, cx| {
            #[cfg(not(target_os = "linux"))]
            window.resize(size(px(window_size.0), px(window_size.1)));
            let ws = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
            let shell = cx.new(|cx| Shell::new_on_home(ws, None, window, cx));
            let home = shell.read(cx).home().read(cx);
            let cards = home.recent_entries().len();
            let saved = home.saved_projects().len();
            if (cards, saved) != (recent, projects) {
                *outcome.borrow_mut() = Some(Err(format!(
                    "Home has {cards} recent designs and {saved} saved projects, expected \
                     {recent} and {projects}"
                )));
                cx.quit();
                return shell;
            }
            report_ready_after_first_frame(window, cx, outcome);
            shell
        })
        .map_err(|e| format!("open shell window: {e}"))?;
        cx.activate(true);
        Ok(())
    });
    drop(state);
    result.map(|_| ())
}

// ---- S4.4: Live Wien simulation streaming (`sim-live`, SB5, SB6) -------------------------

const WIEN_SIM_FIXTURE_BYTES: &[u8] =
    include_bytes!("../../../tests/sim/fixtures/wien-oscillator-sim.ron");
const WIEN_SIM_STEP_S: f64 = 20e-6;
const WIEN_SIM_QUICK_STOP_S: f64 = 40e-3;
const WIEN_SIM_STREAM_STOP_S: f64 = 4.0;

fn sim_engine_name(kind: EngineKind) -> &'static str {
    match kind {
        EngineKind::Ngspice => "ngspice",
        EngineKind::RisC => "risc",
    }
}

struct PreparedWienLive {
    engine_kind: EngineKind,
    ngspice: Option<NgspiceEngine>,
    quick_worker_pid: Option<u32>,
    ir: Arc<CircuitIr>,
    source_map: Arc<SourceMap>,
    stream_tran: Analysis,
    initial_result: SimResult,
    ch_a: Vec<Sample>,
    ch_b: Vec<Sample>,
}

fn prepare_wien_live_with_stop(
    engine_kind: EngineKind,
    quick_stop_s: f64,
    stream_stop_s: f64,
) -> Result<PreparedWienLive, String> {
    let doc = Doc::load(WIEN_SIM_FIXTURE_BYTES)
        .map_err(|e| format!("load wien-oscillator-sim.ron: {e:?}"))?;
    let symbols = SymbolLibrary::builtin();
    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit
        .bindings(&doc)
        .map_err(|e| format!("wien bindings failed: {e}"))?;
    let probes = vec![
        ProbeSpec::net_voltage("out", "OUT"),
        ProbeSpec::net_voltage("n_plus", "N+"),
    ];
    let mut diags = run_erc(&doc, &bindings).map_err(|e| format!("wien ERC failed: {e}"))?;
    diags.extend(
        validate_probes(&doc, &bindings, &probes)
            .map_err(|e| format!("wien probe validation failed: {e}"))?,
    );
    if blocks_run(&diags) {
        return Err(format!("wien fixture failed ERC preflight: {diags:?}"));
    }

    let quick_tran = Analysis::Tran {
        step_s: WIEN_SIM_STEP_S,
        stop_s: quick_stop_s,
        start_s: 0.0,
        max_step_s: Some(WIEN_SIM_STEP_S),
        uic: true,
    };
    let stream_tran = Analysis::Tran {
        step_s: WIEN_SIM_STEP_S,
        stop_s: stream_stop_s,
        start_s: 0.0,
        max_step_s: Some(WIEN_SIM_STEP_S),
        uic: true,
    };

    let (quick_ir, quick_sm) = CircuitIr::lower(&doc, &bindings, &quick_tran, &probes)
        .map_err(|e| format!("quick wien lowering failed: {e:?}"))?;
    let (stream_ir, stream_sm) = CircuitIr::lower(&doc, &bindings, &stream_tran, &probes)
        .map_err(|e| format!("stream wien lowering failed: {e:?}"))?;

    let ngspice = match engine_kind {
        EngineKind::Ngspice => {
            let cfg = NgspiceConfig {
                worker_bin: None,
                lib_path: None,
                options: SolverOptions::INTERACTIVE,
                batch_size: 256,
            };
            let engine = NgspiceEngine::with_config(cfg)
                .map_err(|e| format!("invalid ngspice config: {e:?}"))?;
            engine.resolve_paths().map_err(|_| {
                "ngspice worker or library not found; set OMNIA_NGSPICE_WORKER and \
                 OMNIA_NGSPICE_LIB"
                    .to_owned()
            })?;
            Some(engine)
        }
        EngineKind::RisC => None,
    };

    let quick_ir = Arc::new(quick_ir);
    let quick_sm = Arc::new(quick_sm);
    let (handle, quick_worker_pid) = match &ngspice {
        Some(engine) => {
            let (handle, pid) = engine
                .start_with_pid(quick_ir, Some(quick_sm), quick_tran, Vec::new(), Vec::new())
                .map_err(|e| format!("ngspice quick wien start failed: {e:?}"))?;
            (handle, Some(pid))
        }
        None => (
            RiscEngine::new()
                .start_with_source_map(quick_ir, quick_sm, quick_tran, Vec::new(), Vec::new())
                .map_err(|e| format!("RIS-C quick wien start failed: {e:?}"))?,
            None,
        ),
    };
    let initial_result = handle
        .wait()
        .map_err(|e| format!("quick wien run failed: {e:?}"))?;
    let ch_a = match initial_result
        .trace("out")
        .map_err(|e| format!("missing quick wien `out` trace: {e:?}"))?
    {
        Trace::Real(_, samples) => samples.clone(),
        Trace::Ac(_) => return Err("unexpected AC trace for quick wien `out`".into()),
    };
    let ch_b = match initial_result
        .trace("n_plus")
        .map_err(|e| format!("missing quick wien `n_plus` trace: {e:?}"))?
    {
        Trace::Real(_, samples) => samples.clone(),
        Trace::Ac(_) => return Err("unexpected AC trace for quick wien `n_plus`".into()),
    };

    Ok(PreparedWienLive {
        engine_kind,
        ngspice,
        quick_worker_pid,
        ir: Arc::new(stream_ir),
        source_map: Arc::new(stream_sm),
        stream_tran,
        initial_result,
        ch_a,
        ch_b,
    })
}

#[derive(Default)]
struct SimLiveWorkerShared {
    stop: AtomicBool,
    exited: AtomicBool,
    first_sample_ready: AtomicBool,
    samples_forwarded: AtomicU64,
    runs_started: AtomicU64,
    runs_completed: AtomicU64,
    worker_orphan_alive: AtomicBool,
    error: Mutex<Option<String>>,
}

struct WorkerExitGuard(Arc<SimLiveWorkerShared>);

impl Drop for WorkerExitGuard {
    fn drop(&mut self) {
        self.0.exited.store(true, Ordering::Release);
    }
}

impl SimLiveWorkerShared {
    fn set_error(&self, message: String) {
        let mut guard = self.error.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(message);
        }
    }

    fn take_error(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

struct SimLiveWorker {
    shared: Arc<SimLiveWorkerShared>,
    thread: Option<JoinHandle<()>>,
}

impl SimLiveWorker {
    fn spawn(
        engine_kind: EngineKind,
        ngspice: Option<NgspiceEngine>,
        ir: Arc<CircuitIr>,
        source_map: Arc<SourceMap>,
        stream_tran: Analysis,
        mut scope_tx_a: SampleRingProducer,
        mut scope_tx_b: SampleRingProducer,
    ) -> Result<Self, String> {
        let shared = Arc::new(SimLiveWorkerShared::default());
        let worker_shared = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("bench-sim-live".into())
            .spawn(move || {
                let _exit_guard = WorkerExitGuard(Arc::clone(&worker_shared));
                let risc = (engine_kind == EngineKind::RisC).then(RiscEngine::new);
                let mut t_offset = 0.0_f64;
                let mut last_emitted_a = f64::NEG_INFINITY;
                let mut last_emitted_b = f64::NEG_INFINITY;
                let mut seen_a = false;
                let mut seen_b = false;

                while !worker_shared.stop.load(Ordering::Acquire) {
                    let (eng_tx_a, mut eng_rx_a) = SampleRing::split();
                    let (eng_tx_b, mut eng_rx_b) = SampleRing::split();
                    let started: Result<(Box<dyn SimRunHandle>, Option<u32>), SimError> =
                        match (&ngspice, &risc) {
                            (Some(engine), _) => engine
                                .start_with_pid(
                                    Arc::clone(&ir),
                                    Some(Arc::clone(&source_map)),
                                    stream_tran.clone(),
                                    Vec::new(),
                                    vec![eng_tx_a, eng_tx_b],
                                )
                                .map(|(h, pid)| (h, Some(pid))),
                            (_, Some(engine)) => engine
                                .start_with_source_map(
                                    Arc::clone(&ir),
                                    Arc::clone(&source_map),
                                    stream_tran.clone(),
                                    Vec::new(),
                                    vec![eng_tx_a, eng_tx_b],
                                )
                                .map(|h| (h, None)),
                            _ => Err(SimError::EngineUnavailable),
                        };
                    let (handle, pid) = match started {
                        Ok(pair) => pair,
                        Err(err) => {
                            worker_shared.set_error(format!("sim-live start failed: {err:?}"));
                            break;
                        }
                    };
                    worker_shared.runs_started.fetch_add(1, Ordering::AcqRel);

                    let mut drain_pass = || -> bool {
                        let mut any = false;
                        while let Some(s) = eng_rx_a.pop() {
                            if s.t.is_finite() && s.y.is_finite() {
                                let t = t_offset + s.t;
                                if t > last_emitted_a {
                                    last_emitted_a = t;
                                    if scope_tx_a.push(Sample { t, y: s.y }) {
                                        seen_a = true;
                                        worker_shared
                                            .samples_forwarded
                                            .fetch_add(1, Ordering::Relaxed);
                                        any = true;
                                    }
                                }
                            }
                        }
                        while let Some(s) = eng_rx_b.pop() {
                            if s.t.is_finite() && s.y.is_finite() {
                                let t = t_offset + s.t;
                                if t > last_emitted_b {
                                    last_emitted_b = t;
                                    if scope_tx_b.push(Sample { t, y: s.y }) {
                                        seen_b = true;
                                        worker_shared
                                            .samples_forwarded
                                            .fetch_add(1, Ordering::Relaxed);
                                        any = true;
                                    }
                                }
                            }
                        }
                        if seen_a && seen_b {
                            worker_shared
                                .first_sample_ready
                                .store(true, Ordering::Release);
                        }
                        any
                    };

                    loop {
                        let drained = drain_pass();
                        if worker_shared.stop.load(Ordering::Acquire) {
                            handle.cancel();
                            if let Err(err) = handle.wait()
                                && err != SimError::Cancelled
                            {
                                worker_shared
                                    .set_error(format!("sim-live cancel wait failed: {err:?}"));
                            }
                            if let Some(worker_pid) = pid
                                && pid_is_alive(worker_pid).unwrap_or(true)
                            {
                                worker_shared
                                    .worker_orphan_alive
                                    .store(true, Ordering::Release);
                            }
                            return;
                        }
                        match handle.state() {
                            SimState::Completed => {
                                let _ = drain_pass();
                                match handle.wait() {
                                    Ok(_) | Err(SimError::Cancelled) => {}
                                    Err(err) => {
                                        worker_shared
                                            .set_error(format!("sim-live wait failed: {err:?}"));
                                        return;
                                    }
                                }
                                if let Some(worker_pid) = pid
                                    && pid_is_alive(worker_pid).unwrap_or(true)
                                {
                                    worker_shared
                                        .worker_orphan_alive
                                        .store(true, Ordering::Release);
                                }
                                worker_shared.runs_completed.fetch_add(1, Ordering::AcqRel);
                                t_offset =
                                    last_emitted_a.max(last_emitted_b).max(0.0) + WIEN_SIM_STEP_S;
                                break;
                            }
                            SimState::Failed(err) => {
                                worker_shared.set_error(format!("sim-live failed: {err:?}"));
                                let _ = handle.wait();
                                return;
                            }
                            SimState::Idle | SimState::Running { .. } | SimState::Paused { .. } => {
                                if !drained {
                                    std::thread::sleep(Duration::from_millis(1));
                                }
                            }
                        }
                    }
                }
            })
            .map_err(|e| format!("spawn sim-live worker thread: {e}"))?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    fn first_sample_ready(&self) -> bool {
        self.shared.first_sample_ready.load(Ordering::Acquire)
    }

    fn samples_forwarded(&self) -> u64 {
        self.shared.samples_forwarded.load(Ordering::Acquire)
    }

    fn exited_unexpectedly(&self) -> bool {
        self.shared.exited.load(Ordering::Acquire) && !self.shared.stop.load(Ordering::Acquire)
    }

    fn error(&self) -> Option<String> {
        self.shared.take_error()
    }

    fn stop_and_join(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take()
            && handle.join().is_err()
        {
            self.shared
                .set_error("sim-live worker thread panicked".into());
        }
    }
}

impl Drop for SimLiveWorker {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

enum SimLivePhase {
    Startup(u32),
    PrepareWait { deadline: Instant },
    SettleResults { remaining: u32, deadline: Instant },
    Measuring,
    Done,
}

struct SimLiveDriver {
    config: UiConfig,
    engine_kind: EngineKind,
    ngspice: Option<NgspiceEngine>,
    ir: Arc<CircuitIr>,
    source_map: Arc<SourceMap>,
    stream_tran: Analysis,
    initial_result: Option<SimResult>,
    shell: Entity<Shell>,
    ws: Entity<Workspace>,
    docs: Vec<Entity<Document>>,
    recovery_dir: PathBuf,
    worker: Option<SimLiveWorker>,
    phase: SimLivePhase,
    draws_before_warmup: u64,
    prev_draws: u64,
    step: u32,
    draws_start: u64,
    baseline: Option<Box<FrameDurationSnapshot>>,
    sheet_paints_start: u64,
    renders_start: ShellRenderSnapshot,
    scope_ticks_start: u64,
    scope_paints_start: u64,
    scope_renders_start: u64,
    results_renders_start: u64,
    inst_layer_renders_start: u64,
    samples_consumed_start: (u64, u64),
    solver_samples_forwarded_start: u64,
    previous_counts: AllocCounts,
    allocs: Vec<AllocCounts>,
    multi_draw_steps: u64,
    started: Instant,
    trace: Option<FrameTrace>,
    outcome: Outcome,
}

impl SimLiveDriver {
    fn total_sheet_paints(&self, cx: &App) -> u64 {
        self.docs
            .iter()
            .filter_map(|d| d.read(cx).canvas().read(cx).overlay())
            .map(|o| o.read(cx).sheet_paint_count(cx))
            .sum()
    }

    fn fail(&mut self, error: String, window: &Window, cx: &mut App) -> bool {
        if let Some(scope) = self.ws.read(cx).oscilloscope_view().cloned() {
            scope.update(cx, |s, cx| s.detach_channels(cx));
        }
        if let Some(worker) = &mut self.worker {
            worker.stop_and_join();
        }
        *self.outcome.borrow_mut() = Some(Err(error));
        window.on_next_frame(|_, cx| cx.quit());
        false
    }

    fn step(&mut self, window: &mut Window, cx: &mut App) -> bool {
        match std::mem::replace(&mut self.phase, SimLivePhase::Done) {
            SimLivePhase::Startup(remaining) => {
                if remaining > 0 {
                    self.ws.update(cx, |_, cx| cx.notify());
                    self.phase = SimLivePhase::Startup(remaining - 1);
                    return true;
                }
                let Some(doc) = self.docs.first().cloned() else {
                    return self.fail("no bench document".into(), window, cx);
                };
                let viewport = doc.read(cx).canvas().read(cx).viewport();
                if f32::from(viewport.size.width) <= 0.0 || f32::from(viewport.size.height) <= 0.0 {
                    return self.fail("the sheet area was not laid out".into(), window, cx);
                }
                if let Some(overlay) = doc.read(cx).canvas().read(cx).overlay() {
                    overlay.update(cx, |o, _| {
                        o.set_paint_scope(Some(Rc::new(crate::hover::BenchOverlayScope)));
                    });
                }
                let centre = point(
                    viewport.origin.x + viewport.size.width * 0.5,
                    viewport.origin.y + viewport.size.height * 0.5,
                );
                window.dispatch_event(mouse_move(centre, None), cx);
                self.ws.update(cx, |ws, cx| {
                    ws.open_live_instrument(InstrumentKind::Oscilloscope, window, cx);
                    if !ws.docks().is_some_and(|d| d.results) {
                        ws.toggle_panel(Panel::Results, cx);
                    }
                });
                let Some(scope) = self.ws.read(cx).oscilloscope_view().cloned() else {
                    return self.fail("OscilloscopeView was not mounted".into(), window, cx);
                };
                let (scope_tx_a, scope_rx_a) = SampleRing::split();
                let (scope_tx_b, scope_rx_b) = SampleRing::split();
                scope.update(cx, |s, cx| {
                    s.set_subtitle("Ch A: V(OUT) · Ch B: V(N+)", cx);
                    s.attach_channels(Some(scope_rx_a), Some(scope_rx_b), cx);
                    s.set_paint_scope(Some(Rc::new(BenchInstrumentScope)));
                });
                let worker = match SimLiveWorker::spawn(
                    self.engine_kind,
                    self.ngspice.take(),
                    Arc::clone(&self.ir),
                    Arc::clone(&self.source_map),
                    self.stream_tran.clone(),
                    scope_tx_a,
                    scope_tx_b,
                ) {
                    Ok(worker) => worker,
                    Err(err) => return self.fail(err, window, cx),
                };
                self.worker = Some(worker);
                self.ws.update(cx, |_, cx| cx.notify());
                self.phase = SimLivePhase::PrepareWait {
                    deadline: Instant::now() + Duration::from_secs(30),
                };
                true
            }
            SimLivePhase::PrepareWait { deadline } => {
                if let Some(err) = self.worker.as_ref().and_then(SimLiveWorker::error) {
                    return self.fail(err, window, cx);
                }
                if Instant::now() > deadline {
                    return self.fail(
                        "sim-live timed out waiting for ERC and first sample".into(),
                        window,
                        cx,
                    );
                }
                let first_sample = self
                    .worker
                    .as_ref()
                    .is_some_and(SimLiveWorker::first_sample_ready);
                let doc_pair = self.ws.read(cx).active_document().map(|d| {
                    let raw = d.read(cx).doc().read(cx);
                    (raw.lineage(), raw.revision())
                });
                let erc_ready = self.ws.read(cx).sim_controller().is_some_and(|sc| {
                    let pair = sc.read(cx).erc_pair();
                    pair.is_some() && pair == doc_pair
                });
                let scope_painted = self
                    .ws
                    .read(cx)
                    .oscilloscope_view()
                    .is_some_and(|s| s.read(cx).paint_count() > 0);
                if !(first_sample && erc_ready && scope_painted) {
                    self.phase = SimLivePhase::PrepareWait { deadline };
                    return true;
                }
                let Some(results) = self.ws.read(cx).results_panel().cloned() else {
                    return self.fail("ResultsPanel was not mounted".into(), window, cx);
                };
                if let Some(initial) = self.initial_result.take() {
                    results.update(cx, |r, cx| r.set_result(Some(&initial), false, cx));
                }
                self.phase = SimLivePhase::SettleResults {
                    remaining: 2,
                    deadline: Instant::now() + Duration::from_secs(15),
                };
                true
            }
            SimLivePhase::SettleResults {
                remaining,
                deadline,
            } => {
                if let Some(err) = self.worker.as_ref().and_then(SimLiveWorker::error) {
                    return self.fail(err, window, cx);
                }
                if Instant::now() > deadline {
                    return self.fail(
                        "sim-live timed out waiting for XSC1 sample drain".into(),
                        window,
                        cx,
                    );
                }
                let ready = {
                    let ws_ref = self.ws.read(cx);
                    let scope_ok = ws_ref.oscilloscope_view().is_some_and(|s| {
                        let s = s.read(cx);
                        let c = s.consumed_counts();
                        c.0 > 0 && c.1 > 0 && s.paint_count() > 0
                    });
                    let results_ok = ws_ref
                        .results_panel()
                        .is_some_and(|r| r.read(cx).plot_model().is_some());
                    scope_ok && results_ok
                };
                if remaining > 0 || !ready {
                    self.phase = SimLivePhase::SettleResults {
                        remaining: remaining.saturating_sub(1),
                        deadline,
                    };
                    return true;
                }
                let draws = window
                    .frame_duration_snapshot()
                    .draw_duration_histogram
                    .len();
                self.draws_before_warmup = draws;
                self.prev_draws = draws;
                self.step = 0;
                self.phase = SimLivePhase::Measuring;
                true
            }
            SimLivePhase::Measuring => {
                if let Some(err) = self.worker.as_ref().and_then(SimLiveWorker::error) {
                    return self.fail(err, window, cx);
                }
                if self
                    .worker
                    .as_ref()
                    .is_some_and(SimLiveWorker::exited_unexpectedly)
                {
                    return self.fail(
                        "sim-live worker exited unexpectedly during measurement".into(),
                        window,
                        cx,
                    );
                }
                let draws_now = window
                    .frame_duration_snapshot()
                    .draw_duration_histogram
                    .len();
                if draws_now > self.prev_draws {
                    let delta = (draws_now - self.prev_draws) as u32;
                    if delta > 1 {
                        self.multi_draw_steps += 1;
                    }
                    self.prev_draws = draws_now;
                    if self.step < self.config.warmup {
                        self.step += delta;
                        if self.step >= self.config.warmup {
                            let snapshot = window.frame_duration_snapshot();
                            self.draws_start = draws_now;
                            self.baseline = Some(Box::new(snapshot));
                            self.sheet_paints_start = self.total_sheet_paints(cx);
                            self.renders_start = ShellRenderSnapshot::capture(&self.shell, cx);
                            let sim_snap = SimIdleViewSnapshot::capture(&self.shell, cx);
                            self.scope_ticks_start = sim_snap.scope_ticks;
                            self.scope_paints_start = sim_snap.scope_paints;
                            self.scope_renders_start = sim_snap.scope_renders;
                            self.results_renders_start = sim_snap.results_renders;
                            self.inst_layer_renders_start = sim_snap.inst_layer_renders;
                            self.samples_consumed_start = self
                                .ws
                                .read(cx)
                                .oscilloscope_view()
                                .map_or((0, 0), |s| s.read(cx).consumed_counts());
                            self.solver_samples_forwarded_start = self
                                .worker
                                .as_ref()
                                .map_or(0, SimLiveWorker::samples_forwarded);
                            self.previous_counts = AllocCounts::now();
                            self.started = Instant::now();
                        }
                    } else {
                        let counts = AllocCounts::now();
                        self.allocs.push(counts.since(self.previous_counts));
                        self.previous_counts = counts;
                        self.step += delta;
                        if self.step >= self.config.warmup + self.config.iterations {
                            let mut report = self.build_report(window, cx);
                            if let Some(scope) = self.ws.read(cx).oscilloscope_view().cloned() {
                                scope.update(cx, |s, cx| s.detach_channels(cx));
                            }
                            if let Some(mut worker) = self.worker.take() {
                                worker.stop_and_join();
                                let orphan =
                                    worker.shared.worker_orphan_alive.load(Ordering::Acquire);
                                let err = worker.shared.take_error();
                                let starts = worker.shared.runs_started.load(Ordering::Acquire);
                                let completed =
                                    worker.shared.runs_completed.load(Ordering::Acquire);
                                let forwarded =
                                    worker.shared.samples_forwarded.load(Ordering::Acquire);
                                if let Ok(ref mut doc) = report {
                                    doc["sim_live"]["worker_orphan_alive"] = json!(orphan);
                                    doc["sim_live"]["solver_runs_started"] = json!(starts);
                                    doc["sim_live"]["solver_runs_completed"] = json!(completed);
                                    doc["sim_live"]["solver_samples_forwarded"] = json!(forwarded);
                                    doc["sim_live"]["solver_error"] = json!(err);
                                    if let Some(warnings) = doc["warnings"].as_array_mut() {
                                        if let Some(e) = err {
                                            warnings.push(json!(format!("solver error: {e}")));
                                        }
                                        if orphan {
                                            warnings.push(json!(
                                                "ngspice worker process remained alive after stop"
                                            ));
                                        }
                                    }
                                }
                            }
                            *self.outcome.borrow_mut() = Some(report);
                            window.on_next_frame(|_, cx| cx.quit());
                            return false;
                        }
                    }
                }
                self.phase = SimLivePhase::Measuring;
                true
            }
            SimLivePhase::Done => false,
        }
    }

    fn build_report(&mut self, window: &Window, cx: &App) -> Result<Value, String> {
        let base = self.baseline.as_deref().ok_or("no baseline snapshot")?;
        let end = window.frame_duration_snapshot();
        let warmup_draws = base
            .draw_duration_histogram
            .len()
            .checked_sub(self.draws_before_warmup)
            .ok_or("draw count regressed during warm-up")?;
        let mut acc = FrameAccumulator::new();
        acc.record_span(base, &end)?;
        let drawn = end
            .draw_duration_histogram
            .len()
            .saturating_sub(self.draws_start);
        let sheet_paints = self
            .total_sheet_paints(cx)
            .saturating_sub(self.sheet_paints_start);
        let renders = ShellRenderSnapshot::capture(&self.shell, cx).delta(&self.renders_start);
        let sim_end = SimIdleViewSnapshot::capture(&self.shell, cx);
        let scope_ticks = sim_end.scope_ticks.saturating_sub(self.scope_ticks_start);
        let scope_paints = sim_end.scope_paints.saturating_sub(self.scope_paints_start);
        let scope_renders = sim_end
            .scope_renders
            .saturating_sub(self.scope_renders_start);
        let results_renders = sim_end
            .results_renders
            .saturating_sub(self.results_renders_start);
        let inst_layer_renders = sim_end
            .inst_layer_renders
            .saturating_sub(self.inst_layer_renders_start);

        let mut metrics = Map::new();
        let mut warnings = acc.write_metrics(&mut metrics, window, cx, 0.0);
        let mut ours: Vec<f64> = self.allocs.iter().map(|a| a.ours_allocs as f64).collect();
        let mut total: Vec<f64> = self.allocs.iter().map(|a| a.total_allocs as f64).collect();
        let mut ours_bytes: Vec<f64> = self.allocs.iter().map(|a| a.ours_bytes as f64).collect();
        let mut total_bytes: Vec<f64> = self.allocs.iter().map(|a| a.total_bytes as f64).collect();
        let summary = |samples: &mut Vec<f64>| {
            Summary::from_samples(samples).map_or(Value::Null, |s| s.to_json())
        };
        metrics.insert(
            "allocs_per_frame".into(),
            json!({ "ours": summary(&mut ours), "total": summary(&mut total) }),
        );
        metrics.insert(
            "alloc_bytes_per_frame".into(),
            json!({ "ours": summary(&mut ours_bytes), "total": summary(&mut total_bytes) }),
        );
        metrics.insert("sheet_paints".into(), json!(sheet_paints));
        memory_metrics(&mut metrics);

        let ws_ref = self.ws.read(cx);
        let (consumed, dropped, triggered, freq_a_hz, vpp_a_v) =
            ws_ref
                .oscilloscope_view()
                .map_or(((0, 0), (0, 0), false, None, None), |s| {
                    let s = s.read(cx);
                    let m = s.measurements();
                    (
                        s.consumed_counts(),
                        s.dropped_counts(),
                        m.triggered,
                        m.ch_a.freq_hz.map(round),
                        m.ch_a.vpp.map(round),
                    )
                });
        let results_open = ws_ref.docks().is_some_and(|d| d.results);
        let results_traces = ws_ref
            .results_panel()
            .and_then(|r| r.read(cx).plot_model().map(|p| p.trace_names().len()))
            .unwrap_or(0);
        let measured_consumed = (
            consumed.0.saturating_sub(self.samples_consumed_start.0),
            consumed.1.saturating_sub(self.samples_consumed_start.1),
        );
        let forwarded_end = self
            .worker
            .as_ref()
            .map_or(0, SimLiveWorker::samples_forwarded);
        let measured_forwarded = forwarded_end.saturating_sub(self.solver_samples_forwarded_start);
        let stride = u64::from(frame_stride(
            window.refresh_interval(cx),
            InstrumentRate::Hz60,
        ));
        let expected_scope_updates = drawn / stride.max(1);

        if !recovery_dir_is_empty(&self.recovery_dir) {
            warnings.push("unexpected recovery files written during sim-live".into());
        }
        if warmup_draws != u64::from(self.config.warmup) {
            warnings.push(format!(
                "baseline snapshot covers {warmup_draws} warm-up draws, expected {}",
                self.config.warmup
            ));
        }
        if drawn != u64::from(self.config.iterations) {
            warnings.push(format!(
                "GPUI drew {drawn} frames, expected {}",
                self.config.iterations
            ));
        }
        if self.allocs.len() != self.config.iterations as usize {
            warnings.push(format!("sampled {} frames", self.allocs.len()));
        }
        if self.multi_draw_steps > 0 {
            warnings.push(format!(
                "observed {} steps spanning multiple draws",
                self.multi_draw_steps
            ));
        }
        if scope_ticks < expected_scope_updates {
            warnings.push(format!(
                "XSC1 ticked only {scope_ticks} times in {drawn} frames (expected >= {expected_scope_updates} at 60 Hz)"
            ));
        }
        if scope_paints < expected_scope_updates {
            warnings.push(format!(
                "XSC1 painted only {scope_paints} times in {drawn} frames (expected >= {expected_scope_updates} at 60 Hz)"
            ));
        }
        if consumed.0 == 0 || consumed.1 == 0 {
            warnings.push(format!(
                "XSC1 consumed samples {consumed:?} missing a channel"
            ));
        }
        if measured_consumed.0 == 0 || measured_consumed.1 == 0 {
            warnings.push(format!(
                "XSC1 consumed {measured_consumed:?} samples during measurement window"
            ));
        }
        if measured_forwarded == 0 {
            warnings.push("solver forwarded 0 samples during measurement window".into());
        }
        if !results_open || results_traces == 0 {
            warnings.push("Results dock is not open or holds 0 traces".into());
        }

        let diagnostic_trace = self.trace.as_mut().map(FrameTrace::collect);
        let mut cfg = self.config.to_json();
        cfg["ours_scope"] = json!("overlay+scope");
        if diagnostic_trace.is_some() {
            cfg["diagnostic_trace"] = json!(true);
        }

        Ok(json!({
            "schema": SCHEMA,
            "kind": "ui",
            "config": cfg,
            "environment": environment(window, cx),
            "frames": {
                "startup_draws": self.draws_before_warmup,
                "drawn": drawn,
                "on_time": acc.on_time,
                "late": acc.late,
                "unmeasured": acc.unmeasured,
                "wall_s": round(self.started.elapsed().as_secs_f64()),
            },
            "sim_live": {
                "engine": sim_engine_name(self.engine_kind),
                "expected_scope_updates": expected_scope_updates,
                "scope_ticks": scope_ticks,
                "scope_paints": scope_paints,
                "scope_renders": scope_renders,
                "results_renders": results_renders,
                "instrument_layer_renders": inst_layer_renders,
                "samples_consumed": [consumed.0, consumed.1],
                "measured_samples_consumed": [measured_consumed.0, measured_consumed.1],
                "samples_dropped": [dropped.0, dropped.1],
                "solver_runs_started": 0,
                "solver_runs_completed": 0,
                "solver_samples_forwarded": 0,
                "measured_solver_samples_forwarded": measured_forwarded,
                "solver_error": Value::Null,
                "worker_orphan_alive": false,
                "results_panel_open": results_open,
                "results_traces": results_traces,
                "triggered": triggered,
                "freq_a_hz": freq_a_hz,
                "vpp_a_v": vpp_a_v,
            },
            "details": { "view_renders": renders.to_json() },
            "warnings": warnings,
            "metrics": metrics,
            "diagnostic_trace": diagnostic_trace,
        }))
    }
}

fn run_sim_live(config: UiConfig) -> Result<Value, String> {
    let engine_kind = config.engine.unwrap_or(EngineKind::RisC);
    let prepared =
        prepare_wien_live_with_stop(engine_kind, WIEN_SIM_QUICK_STOP_S, WIEN_SIM_STREAM_STOP_S)?;
    let tracing = std::env::var_os("OMNIA_BENCH_TRACE").is_some();
    let enabled_trace = tracing && gpui::set_trace_enabled(true);

    let state = Rc::new(TempStateDir::new("ui-sim-live")?);
    let doc_value = build_doc(config.sheet, 0)?;
    let recovery_dir = state.recovery_dir();
    let state_for_app = state.clone();
    let frames = config.iterations as usize;

    let result = run_shell_app("ui-sim-live", state.clone(), move |cx, outcome| {
        install_shell_globals(&state_for_app, false, cx)?;
        let options = shell_window_options(config.size, cx, true);
        let mut prepared = Some(prepared);
        cx.open_window(options, move |window, cx| {
            #[cfg(not(target_os = "linux"))]
            window.resize(size(px(config.size.0), px(config.size.1)));
            let trace = tracing.then(|| FrameTrace::new(cx));
            let ws = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
            let shell = cx.new(|cx| Shell::new(ws.clone(), window, cx));
            let doc_entity = cx.new(|_| doc_value);
            let doc_handle = ws
                .update(cx, |ws, cx| {
                    ws.open_doc(doc_entity, None, "Sheet 1".into(), window, cx)
                })
                .expect("workspace mounts the bench document");
            ws.update(cx, |ws, cx| ws.activate(0, window, cx));
            let prep = prepared.take().expect("prepared wien once");
            let driver = Rc::new(RefCell::new(SimLiveDriver {
                config,
                engine_kind: prep.engine_kind,
                ngspice: prep.ngspice,
                ir: prep.ir,
                source_map: prep.source_map,
                stream_tran: prep.stream_tran,
                initial_result: Some(prep.initial_result),
                shell: shell.clone(),
                ws,
                docs: vec![doc_handle],
                recovery_dir,
                worker: None,
                phase: SimLivePhase::Startup(3),
                draws_before_warmup: 0,
                prev_draws: 0,
                step: 0,
                draws_start: 0,
                baseline: None,
                sheet_paints_start: 0,
                renders_start: ShellRenderSnapshot::default(),
                scope_ticks_start: 0,
                scope_paints_start: 0,
                scope_renders_start: 0,
                results_renders_start: 0,
                inst_layer_renders_start: 0,
                samples_consumed_start: (0, 0),
                solver_samples_forwarded_start: 0,
                previous_counts: AllocCounts::now(),
                allocs: Vec::with_capacity(frames),
                multi_draw_steps: 0,
                started: Instant::now(),
                trace,
                outcome,
            }));
            schedule_driver(window, driver, SimLiveDriver::step);
            shell
        })
        .map_err(|e| format!("open shell window: {e}"))?;
        cx.activate(true);
        Ok(())
    });

    drop(state);
    if enabled_trace {
        gpui::set_trace_enabled(false);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_script_parsing_and_defaults() {
        for name in UiScript::NAMES {
            let parsed = UiScript::parse(name).expect("valid script");
            assert_eq!(parsed.name(), name);
        }
        assert!(UiScript::parse("unknown").is_err());
        assert_eq!(UiScript::Tabs.default_docs(), 2);
        assert_eq!(UiScript::Open.default_docs(), 1);
        assert_eq!(UiScript::Save.default_docs(), 1);
        assert_eq!(UiScript::Autosave.default_docs(), 1);
    }

    #[test]
    fn u3_8_theme_script_defaults_validation_and_switch_schedule() {
        let script = UiScript::parse("theme").expect("theme script");
        assert!(!script.is_chrome());
        assert_eq!(script.default_docs(), 1);
        assert_eq!(script.default_iterations(), 600);
        assert_eq!(script.default_warmup(), 60);
        // Twenty switches fit in the default span, and their windows never overlap.
        assert_eq!(script.default_iterations() / THEME_SWITCH_PERIOD, 20);
        const {
            assert!(THEME_SWITCH_AT >= THEME_WINDOW_BEFORE);
            assert!(THEME_SWITCH_AT + THEME_WINDOW_AFTER < THEME_SWITCH_PERIOD);
        }
        assert_eq!(theme_switch_target(0), ThemeChoice::Gray);
        assert_eq!(theme_switch_target(1), ThemeChoice::Graphite);
        let base = UiConfig {
            sheet: Sheet::Stress(StressSheet::Parts1k),
            script,
            docs: 1,
            iterations: 600,
            warmup: 60,
            size: SHELL_WINDOW,
            engine: None,
        };
        assert!(base.validate().is_ok());
        assert!(
            UiConfig {
                iterations: THEME_SWITCH_PERIOD - 1,
                ..base
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn u3_8_home_seed_writes_recent_entries_that_load_back_as_existing_files() {
        assert!(HomeSeed::new(0, 0).is_err());
        assert!(HomeSeed::new(omnia_app::persist::RECENT_FILES_MAX + 1, 0).is_err());
        let seed = HomeSeed::new(20, 0).expect("seed");
        assert_eq!(seed.recent(), 20);
        assert!(seed.preview_primitives() > 0);
        let seeded = seed.materialize().expect("materialize");
        let root = seeded.root().to_path_buf();
        let loaded = RecentFiles::load(&root.join("recent.ron")).expect("recent.ron loads");
        assert_eq!(loaded.len(), 20);
        assert!(loaded.entries().iter().all(|e| e.path.is_file()));
        assert!(loaded.entries().iter().all(|e| e.preview.is_some()));
        // Newest first, strictly.
        assert!(
            loaded
                .entries()
                .windows(2)
                .all(|pair| pair[0].opened > pair[1].opened)
        );
        assert!(!root.join("projects.ron").exists());
        drop(seeded);
        assert!(!root.exists());
    }

    #[test]
    fn u9_5_only_a_native_callback_after_the_first_present_confirms_it() {
        use PresentStep::{Lost, Request, Submitted};
        let native = Request(FrameRequestSource::NativeCallback);
        let retry = Request(FrameRequestSource::LocalSchedule);
        assert!(present_confirmed(&[native, Submitted, native], 2));
        // The renderer could not present, and GPUI tries again from a timer.
        assert!(!present_confirmed(&[native, Submitted, retry], 2));
        // A later success does not make the ready line true.
        let late = [native, Submitted, retry, Submitted, native];
        assert!(!present_confirmed(&late, 2));
        assert!(present_confirmed(&late, 4));
        assert!(!present_confirmed(&[native, Submitted, Lost, native], 2));
        assert!(!present_confirmed(&[native, Submitted], 2));
        assert!(!present_confirmed(&[native, native], 1));
    }

    #[test]
    fn u9_5_home_seed_saves_projects_at_the_scan_limits() {
        assert!(HomeSeed::new(20, MAX_SEED_PROJECTS + 1).is_err());
        let seed = HomeSeed::new(1, 2).expect("seed");
        let seeded = seed.materialize().expect("materialize");
        let root = seeded.root().to_path_buf();
        let saved = ProjectList::load(&root.join("projects.ron")).expect("projects.ron loads");
        drop(seeded);
        assert_eq!(saved.entries().len(), 2);
        let project = saved.entries()[1].path.clone();
        let extra = project.join("one-more.txt");
        let complete = |project: &Path| match scan_project(project, &PROJECT_SCAN_LIMITS) {
            ProjectContents::Found { designs, complete } => (designs.len(), complete),
            other => panic!("{other:?}"),
        };
        assert_eq!(complete(&project), (2_000, true));
        // Nothing more fits, so the seed is at the limit rather than below it.
        std::fs::write(extra, b"").expect("one more file");
        assert!(!complete(&project).1);
        drop(seed);
        assert!(!project.exists(), "the seed removes its projects");
    }

    #[test]
    fn ui_config_validation_rejects_invalid_combinations() {
        let base = UiConfig {
            sheet: Sheet::Stress(StressSheet::Parts10k),
            script: UiScript::Open,
            docs: 1,
            iterations: 5,
            warmup: 1,
            size: SHELL_WINDOW,
            engine: None,
        };
        assert!(base.validate().is_ok());
        assert!(
            UiConfig {
                sheet: Sheet::Stress(StressSheet::Embedded10k),
                ..base
            }
            .validate()
            .is_ok()
        );
        assert!(
            UiConfig {
                sheet: Sheet::Placeholder,
                ..base
            }
            .validate()
            .is_err()
        );
        assert!(
            UiConfig {
                script: UiScript::Tabs,
                docs: 1,
                ..base
            }
            .validate()
            .is_err()
        );
        assert!(
            UiConfig {
                script: UiScript::Tabs,
                docs: 2,
                ..base
            }
            .validate()
            .is_ok()
        );
        assert!(
            UiConfig {
                iterations: 0,
                ..base
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn u1_10_chrome_scripts_parse_with_their_defaults() {
        for (name, docs, iterations) in [
            ("menus", 1, 180),
            ("panels", 1, 60),
            ("chrome-hover", 1, 600),
            ("resize", 1, 600),
        ] {
            let script = UiScript::parse(name).expect("chrome script");
            assert!(script.is_chrome());
            assert_eq!(script.default_docs(), docs);
            assert_eq!(script.default_iterations(), iterations);
        }
        assert!(!UiScript::Tabs.is_chrome());
        // Menus open and close each of the nine menus; panels open and close each dock.
        assert_eq!(
            UiScript::Menus.default_iterations() % (2 * MENU_KEYS.len() as u32),
            0
        );
        assert_eq!(UiScript::Panels.default_iterations() % 6, 0);
    }

    #[test]
    fn u4_7_new_scripts_parse_with_their_defaults() {
        for (name, script, iterations, warmup) in [
            ("popovers", UiScript::Popovers, 240, 12),
            ("dialogs", UiScript::Dialogs, 120, 6),
            ("instrument-drag", UiScript::InstrumentDrag, 600, 60),
        ] {
            assert_eq!(UiScript::parse(name), Ok(script));
            assert_eq!(script.name(), name);
            assert!(script.is_chrome(), "{name} runs on the chrome driver");
            assert_eq!(script.default_docs(), 1);
            assert_eq!(script.default_iterations(), iterations);
            assert_eq!(script.default_warmup(), warmup);
            let config = UiConfig {
                sheet: Sheet::Stress(StressSheet::Parts1k),
                script,
                docs: 1,
                iterations,
                warmup,
                size: SHELL_WINDOW,
                engine: None,
            };
            assert!(config.validate().is_ok());
        }
        // Whole open and close pairs: popovers open then close, dialogs cycle three, and the
        // drag covers whole there-and-back legs.
        assert_eq!(UiScript::Popovers.default_iterations() % 2, 0);
        assert_eq!(UiScript::Dialogs.default_iterations() % 6, 0);
        assert_eq!(
            UiScript::InstrumentDrag.default_iterations() % (2 * INSTRUMENT_DRAG_LEG),
            0
        );
    }

    #[test]
    fn u4_7_instrument_drag_wave_travels_200_px_in_30_frames_and_back() {
        // UTC-instrument: "drag one 200 px over 30 frames".
        assert_eq!(instrument_drag_offset(0), 0.0);
        assert_eq!(
            instrument_drag_offset(INSTRUMENT_DRAG_LEG),
            INSTRUMENT_DRAG_PX
        );
        assert_eq!(instrument_drag_offset(2 * INSTRUMENT_DRAG_LEG), 0.0);
        let step = INSTRUMENT_DRAG_PX / INSTRUMENT_DRAG_LEG as f32;
        let mut previous = instrument_drag_offset(0);
        for n in 1..300 {
            let offset = instrument_drag_offset(n);
            assert!(((offset - previous).abs() - step).abs() < 1e-3, "step {n}");
            assert!((0.0..=INSTRUMENT_DRAG_PX).contains(&offset));
            previous = offset;
        }
    }

    #[test]
    fn u4_7_dialog_cycle_opens_each_of_the_three_dialogs_in_turn() {
        let names: Vec<&str> = (0..6).map(|n| dialog_action(n).name()).collect();
        assert_eq!(names[0..3], names[3..6]);
        assert_eq!(
            names
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            3
        );
    }

    #[test]
    fn u1_10_resize_wave_moves_every_step_within_the_toolbox_limits() {
        // UB3 resize: the splitter moves on every frame and the width stays in 200..=480 (UK11).
        let start = omnia_app::panels::TOOLBOX_DEFAULT_WIDTH;
        let mut previous = resize_offset(0);
        assert_eq!(previous, 0.0);
        for step in 1..400 {
            let offset = resize_offset(step);
            assert_eq!((offset - previous).abs(), RESIZE_STEP_PX, "step {step}");
            let width = start + offset;
            assert!(
                (omnia_app::panels::TOOLBOX_MIN_WIDTH..=omnia_app::panels::TOOLBOX_MAX_WIDTH)
                    .contains(&width),
                "step {step}: width {width}"
            );
            previous = offset;
        }
    }

    #[test]
    fn u1_10_chrome_hover_points_never_land_on_the_sheet() {
        // UB3 chrome-hover: every point is on chrome, inside the window, at 1440x900.
        let sheet = Bounds::new(point(px(8.0), px(115.0)), size(px(1424.0), px(695.0)));
        let points = chrome_hover_points(sheet, SHELL_WINDOW);
        assert!(points.len() > 300);
        for p in &points {
            assert!(!sheet.contains(p), "{p:?} is on the sheet");
            let (x, y) = (f32::from(p.x), f32::from(p.y));
            assert!(x > 0.0 && x < SHELL_WINDOW.0 && y > 0.0 && y < SHELL_WINDOW.1);
        }
        let rows: std::collections::BTreeSet<u32> =
            points.iter().map(|p| f32::from(p.y) as u32).collect();
        assert_eq!(
            rows.len(),
            5,
            "title, two toolbar rows, tab row and status bar"
        );
    }

    #[test]
    fn u1_10_shell_run_config_validation() {
        let ok = ShellRunConfig {
            sheet: Sheet::Empty,
            script: Script::Pan,
            frames: 600,
            warmup: 60,
            size: SHELL_WINDOW,
            instrument: None,
        };
        assert!(ok.validate().is_ok());
        assert!(
            ShellRunConfig {
                script: Script::Zoom,
                sheet: Sheet::Stress(StressSheet::Parts1k),
                ..ok
            }
            .validate()
            .is_ok()
        );
        assert!(
            ShellRunConfig {
                script: Script::Hover,
                ..ok
            }
            .validate()
            .is_err()
        );
        assert!(
            ShellRunConfig {
                script: Script::Hover,
                sheet: Sheet::Stress(StressSheet::Parts1k),
                ..ok
            }
            .validate()
            .is_ok()
        );
        assert!(
            ShellRunConfig {
                script: Script::DragPart,
                sheet: Sheet::Stress(StressSheet::Parts1k),
                ..ok
            }
            .validate()
            .is_err()
        );
        assert!(
            ShellRunConfig {
                sheet: Sheet::T01,
                ..ok
            }
            .validate()
            .is_err()
        );
        assert!(ShellRunConfig { frames: 0, ..ok }.validate().is_err());
    }

    #[test]
    fn shell_idle_config_validation() {
        let ok = ShellIdleConfig {
            sheet: Sheet::Empty,
            docs: 2,
            modified: true,
            sim_idle: false,
            engine: None,
            size: SHELL_WINDOW,
            seconds: 10.0,
            settle: Duration::from_secs(1),
        };
        assert!(ok.validate().is_ok());
        assert!(ShellIdleConfig { docs: 0, ..ok }.validate().is_err());
        assert!(
            ShellIdleConfig {
                engine: Some(EngineKind::Ngspice),
                ..ok
            }
            .validate()
            .is_err()
        );
        assert!(
            ShellIdleConfig {
                sheet: Sheet::T01,
                ..ok
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn shell_render_snapshot_delta_and_total() {
        let start = ShellRenderSnapshot {
            shell: 2,
            modal: 1,
            workspace: 2,
            title_bar: 2,
            menu_bar: 1,
            toolbar: 2,
            tab_strip: 2,
            status_bar: 2,
            readouts: 2,
            toast_layer: 1,
            instrument_strip: 1,
            panels: 3,
            canvases: 2,
            sheet_paints: 2,
        };
        let same = start.delta(&start);
        assert_eq!(same.total_view_renders(), 0);
        assert_eq!(same.sheet_paints, 0);

        let mut after = start.clone();
        after.shell += 1;
        after.readouts += 2;
        let diff = after.delta(&start);
        assert_eq!(diff.shell, 1);
        assert_eq!(diff.readouts, 2);
        assert_eq!(diff.total_view_renders(), 3);
    }

    #[test]
    fn temp_state_dir_creates_and_cleans_up() {
        let path;
        {
            let dir = TempStateDir::new("unit-test").expect("create temp state dir");
            path = dir.root().to_path_buf();
            assert!(dir.recovery_dir().is_dir());
        }
        assert!(!path.exists(), "TempStateDir must clean up on Drop");
    }

    #[test]
    fn dirty_label_applies_cleanly_on_empty_and_1k_docs() {
        for sheet in [Sheet::Empty, Sheet::Stress(StressSheet::Parts1k)] {
            let mut doc = build_doc(sheet, 0).expect("build doc");
            let cursor_0 = doc.history_cursor();
            doc.apply(dirty_label("TEST_A")).expect("apply label");
            let cursor_1 = doc.history_cursor();
            assert_ne!(cursor_0, cursor_1);
            assert!(doc.can_undo());
            assert!(!doc.can_redo());
            assert!(doc.undo().is_some());
            assert_eq!(doc.history_cursor(), cursor_0);
            assert!(doc.can_redo());
            assert!(doc.redo().is_some());
            assert_eq!(doc.history_cursor(), cursor_1);
        }
    }

    #[test]
    fn embedded_10k_roundtrip_loads_and_matches_counts() {
        // Exercises the exact P3.1 UB10 sheet (`embedded-10k`) through `omnia-app`'s file path.
        let doc = build_doc(Sheet::Stress(StressSheet::Embedded10k), 0).expect("embedded-10k");
        assert_eq!(doc.part_count(), 10_000);
        assert_eq!(doc.part_defs().count(), 50);
        let expected_nets = doc.net_count();
        let (bytes, _) = files::serialize_doc(&doc).expect("serialize embedded-10k");
        assert!(!bytes.is_empty());
        let library = omnia_symbols::SymbolLibrary::builtin();
        let reloaded = files::load_doc_from_bytes(&bytes, &library).expect("load embedded-10k");
        assert_eq!(reloaded.part_count(), 10_000);
        assert_eq!(reloaded.net_count(), expected_nets);
        assert_eq!(reloaded.part_defs().count(), 50);
    }

    #[test]
    fn s4_4_sim_live_and_sim_idle_config_validation() {
        let parsed = UiScript::parse("sim-live").expect("sim-live script parses");
        assert_eq!(parsed, UiScript::SimLive);
        assert_eq!(parsed.name(), "sim-live");
        assert_eq!(parsed.default_docs(), 1);
        assert_eq!(parsed.default_warmup(), 600);
        assert_eq!(parsed.default_iterations(), 600);

        let live_ok = UiConfig {
            sheet: Sheet::Stress(StressSheet::Parts1k),
            script: UiScript::SimLive,
            docs: 1,
            iterations: 600,
            warmup: 600,
            size: SHELL_WINDOW,
            engine: Some(EngineKind::Ngspice),
        };
        assert!(live_ok.validate().is_ok());
        assert!(
            UiConfig {
                warmup: 0,
                ..live_ok
            }
            .validate()
            .is_err()
        );
        assert!(UiConfig { docs: 2, ..live_ok }.validate().is_err());
        assert!(
            UiConfig {
                script: UiScript::Open,
                engine: Some(EngineKind::RisC),
                ..live_ok
            }
            .validate()
            .is_err()
        );

        let sim_idle_ok = ShellIdleConfig {
            sheet: Sheet::Stress(StressSheet::Parts10k),
            docs: 1,
            modified: false,
            sim_idle: true,
            engine: Some(EngineKind::Ngspice),
            size: SHELL_WINDOW,
            seconds: 10.0,
            settle: Duration::from_secs(1),
        };
        assert!(sim_idle_ok.validate().is_ok());
        assert!(
            ShellIdleConfig {
                sim_idle: false,
                ..sim_idle_ok
            }
            .validate()
            .is_err()
        );
    }

    #[cfg(feature = "headless")]
    mod headless_drivers {
        use super::*;
        use gpui::{TestAppContext, VisualTestContext};

        fn open_headless_shell(
            app: &mut TestAppContext,
            state: &TempStateDir,
            autosave_enabled: bool,
            build_ws: impl FnOnce(&mut gpui::Context<Workspace>) -> Workspace + 'static,
        ) -> (Entity<Shell>, Entity<Workspace>, VisualTestContext) {
            app.update(|cx| {
                install_shell_globals(state, autosave_enabled, cx).expect("install shell globals");
            });
            let ws_slot = Rc::new(RefCell::new(None));
            let w_out = ws_slot.clone();
            let handle = app.add_window(move |window, cx| {
                let ws = cx.new(build_ws);
                *w_out.borrow_mut() = Some(ws.clone());
                Shell::new(ws, window, cx)
            });
            let shell = handle.entity(app).expect("shell entity");
            let cx = VisualTestContext::from_window(handle.into(), app);
            cx.run_until_parked();
            let ws = ws_slot.borrow().clone().expect("workspace created");
            (shell, ws, cx)
        }

        fn drive_until_outcome(cx: &mut VisualTestContext, outcome: &Outcome) -> Value {
            for _ in 0..400 {
                cx.update(|window, cx| {
                    window.simulate_next_frame(cx);
                });
                cx.run_until_parked();
                if let Some(res) = outcome.borrow_mut().take() {
                    return res.expect("driver succeeded");
                }
            }
            panic!("driver did not finish within 400 simulated frames");
        }

        #[test]
        fn headless_open_driver_produces_ub10_report() {
            let state = TempStateDir::new("headless-open").expect("temp dir");
            let doc = build_doc(Sheet::Stress(StressSheet::Parts1k), 0).expect("1k doc");
            let expected_parts = doc.part_count();
            let expected_nets = doc.net_count();
            let (bytes, _) = files::serialize_doc(&doc).expect("serialize 1k");
            let fixture_bytes = bytes.len();
            let fixture_path = state.root().join("open-1k.omnia");
            files::save_bytes(&fixture_path, &bytes).expect("write fixture");

            let mut app = TestAppContext::single();
            let (_shell, ws, mut cx) = open_headless_shell(&mut app, &state, false, |cx| {
                Workspace::new(None).with_sheet(cx)
            });
            let outcome: Outcome = Rc::new(RefCell::new(None));
            let config = UiConfig {
                sheet: Sheet::Stress(StressSheet::Parts1k),
                script: UiScript::Open,
                docs: 1,
                iterations: 2,
                warmup: 1,
                size: SHELL_WINDOW,
                engine: None,
            };
            let driver = Rc::new(RefCell::new(OpenDriver {
                config,
                ws,
                recovery_dir: state.recovery_dir(),
                fixture_path,
                fixture_bytes,
                expected_parts,
                expected_nets,
                phase: OpenPhase::Startup(2),
                acc: FrameAccumulator::new(),
                ui_stall_ms: Vec::new(),
                load_wall_ms: Vec::new(),
                step_gap_ms: Vec::new(),
                max_ui_call_ms: 0.0,
                max_step_gap_ms: 0.0,
                frames_during_load: Vec::new(),
                started: Instant::now(),
                outcome: outcome.clone(),
            }));
            cx.update(|window, _| schedule_driver(window, driver, OpenDriver::step));
            let report = drive_until_outcome(&mut cx, &outcome);
            assert_eq!(report["schema"], json!(SCHEMA));
            assert_eq!(report["kind"], json!("ui"));
            assert_eq!(report["config"]["script"], json!("open"));
            assert_eq!(report["details"]["parts"], json!(1000));
            assert_eq!(report["details"]["iterations_completed"], json!(2));
            assert!(report["metrics"]["max_frame_ms"].is_number());
            assert!(report["metrics"]["step_gap_ms"]["max"].is_number());
            assert!(report["metrics"]["ui_stall_ms"]["p99"].is_number());
            assert!(report["metrics"]["load_wall_ms"]["p99"].is_number());
            assert!(recovery_dir_is_empty(&state.recovery_dir()));
            let cmp = crate::compare::compare(&report, &report, 10.0, &[])
                .expect("open report is compare-compatible");
            assert!(cmp.passed());
        }

        #[test]
        fn headless_open_driver_catches_inter_frame_ui_stall() {
            // B1 regression: an inter-frame UI-thread stall (such as a slow `finish_open_result`
            // mount before `cx.notify()`) must surface in `step_gap_ms.max` and `max_frame_ms`.
            let state = TempStateDir::new("headless-open-stall").expect("temp dir");
            let doc = build_doc(Sheet::Empty, 0).expect("empty doc");
            let (bytes, _) = files::serialize_doc(&doc).expect("serialize empty");
            let fixture_bytes = bytes.len();
            let fixture_path = state.root().join("open-stall.omnia");
            files::save_bytes(&fixture_path, &bytes).expect("write fixture");

            let mut app = TestAppContext::single();
            let (_shell, ws, mut cx) = open_headless_shell(&mut app, &state, false, |cx| {
                Workspace::new(None).with_sheet(cx)
            });
            let outcome: Outcome = Rc::new(RefCell::new(None));
            let config = UiConfig {
                sheet: Sheet::Empty,
                script: UiScript::Open,
                docs: 1,
                iterations: 1,
                warmup: 0,
                size: SHELL_WINDOW,
                engine: None,
            };
            let driver = Rc::new(RefCell::new(OpenDriver {
                config,
                ws,
                recovery_dir: state.recovery_dir(),
                fixture_path,
                fixture_bytes,
                expected_parts: 0,
                expected_nets: 0,
                phase: OpenPhase::Startup(1),
                acc: FrameAccumulator::new(),
                ui_stall_ms: Vec::new(),
                load_wall_ms: Vec::new(),
                step_gap_ms: Vec::new(),
                max_ui_call_ms: 0.0,
                max_step_gap_ms: 0.0,
                frames_during_load: Vec::new(),
                started: Instant::now(),
                outcome: outcome.clone(),
            }));
            cx.update(|window, _| schedule_driver(window, driver.clone(), OpenDriver::step));

            let mut injected = false;
            let mut report = None;
            for _ in 0..400 {
                if !injected && matches!(driver.borrow().phase, OpenPhase::WaitReady { .. }) {
                    // Simulate a 65 ms synchronous UI-thread stall between frames (exceeding B5 50 ms).
                    std::thread::sleep(Duration::from_millis(65));
                    injected = true;
                }
                cx.update(|window, cx| {
                    window.simulate_next_frame(cx);
                });
                cx.run_until_parked();
                if let Some(res) = outcome.borrow_mut().take() {
                    report = Some(res.expect("driver succeeded"));
                    break;
                }
            }
            assert!(injected, "stall must be injected during WaitReady");
            let report = report.expect("open driver finished");
            let max_frame = report["metrics"]["max_frame_ms"].as_f64().unwrap();
            let step_gap = report["metrics"]["step_gap_ms"]["max"].as_f64().unwrap();
            assert!(
                step_gap >= 60.0,
                "expected step_gap_ms.max >= 60 ms, got {step_gap}"
            );
            assert!(
                max_frame >= 60.0,
                "expected max_frame_ms >= 60 ms to catch >50 ms UI stall, got {max_frame}"
            );
        }

        #[test]
        fn headless_save_driver_produces_ub10_report() {
            let state = TempStateDir::new("headless-save").expect("temp dir");
            let doc = build_doc(Sheet::Stress(StressSheet::Parts1k), 0).expect("1k doc");
            let parts = doc.part_count();
            let nets = doc.net_count();
            let target_path = state.root().join("save-1k.omnia");

            let mut app = TestAppContext::single();
            let (_shell, ws, mut cx) = open_headless_shell(&mut app, &state, false, |cx| {
                Workspace::new(None).with_empty_sheet(cx)
            });
            let doc_handle = cx.update(|window, cx| {
                let doc_entity = cx.new(|_| doc);
                let name = Document::name_for_path(&target_path);
                let handle = ws
                    .update(cx, |ws, cx| {
                        ws.open_doc(doc_entity, Some(target_path.clone()), name, window, cx)
                    })
                    .expect("open doc");
                apply_dirty_edit(&handle, "SAVE_DIRTY", cx).expect("dirty edit");
                handle
            });
            cx.run_until_parked();

            let outcome: Outcome = Rc::new(RefCell::new(None));
            let config = UiConfig {
                sheet: Sheet::Stress(StressSheet::Parts1k),
                script: UiScript::Save,
                docs: 1,
                iterations: 3,
                warmup: 1,
                size: SHELL_WINDOW,
                engine: None,
            };
            let driver = Rc::new(RefCell::new(SaveDriver {
                config,
                ws,
                recovery_dir: state.recovery_dir(),
                doc_handle,
                target_path,
                parts,
                nets,
                saved_bytes: 0,
                phase: SavePhase::Startup(2),
                acc: FrameAccumulator::new(),
                ui_stall_ms: Vec::new(),
                save_wall_ms: Vec::new(),
                max_ui_stall_ms: 0.0,
                started: Instant::now(),
                outcome: outcome.clone(),
            }));
            cx.update(|window, _| schedule_driver(window, driver, SaveDriver::step));
            let report = drive_until_outcome(&mut cx, &outcome);
            assert_eq!(report["config"]["script"], json!("save"));
            assert_eq!(report["details"]["iterations_completed"], json!(3));
            assert!(report["details"]["saved_bytes"].as_u64().unwrap_or(0) > 0);
            assert!(report["metrics"]["ui_stall_ms"]["p99"].is_number());
            assert!(report["metrics"]["save_wall_ms"]["p99"].is_number());
            assert!(report["metrics"]["max_frame_ms"].is_number());
            assert!(recovery_dir_is_empty(&state.recovery_dir()));
            let cmp = crate::compare::compare(&report, &report, 10.0, &[])
                .expect("save report is compare-compatible");
            assert!(cmp.passed());
        }

        #[test]
        fn headless_autosave_driver_checks_gesture_predicate_and_produces_ub10_report() {
            let state = TempStateDir::new("headless-autosave").expect("temp dir");
            let recovery_dir = state.recovery_dir();
            let doc = build_doc(Sheet::Stress(StressSheet::Parts1k), 0).expect("1k doc");
            let parts = doc.part_count();
            let nets = doc.net_count();

            let mut app = TestAppContext::single();
            let (_shell, ws, mut cx) = open_headless_shell(&mut app, &state, true, |cx| {
                Workspace::new(None).with_empty_sheet(cx)
            });
            let doc_handle = cx.update(|window, cx| {
                let doc_entity = cx.new(|_| doc);
                let handle = ws
                    .update(cx, |ws, cx| {
                        ws.open_doc(doc_entity, None, "AutosaveTest".into(), window, cx)
                    })
                    .expect("open doc");
                apply_dirty_edit(&handle, "AUTOSAVE_DIRTY", cx).expect("dirty edit");
                handle
            });
            cx.run_until_parked();

            let outcome: Outcome = Rc::new(RefCell::new(None));
            let config = UiConfig {
                sheet: Sheet::Stress(StressSheet::Parts1k),
                script: UiScript::Autosave,
                docs: 1,
                iterations: 3,
                warmup: 1,
                size: SHELL_WINDOW,
                engine: None,
            };
            let driver = Rc::new(RefCell::new(AutosaveDriver {
                config,
                ws,
                doc_handle,
                recovery_dir,
                parts,
                nets,
                recovery_bytes: 0,
                gesture_predicate_active_during_drag: false,
                timer_armed_while_dirty: false,
                phase: AutosavePhase::Startup(2),
                acc: FrameAccumulator::new(),
                ui_stall_ms: Vec::new(),
                autosave_wall_ms: Vec::new(),
                max_ui_stall_ms: 0.0,
                started: Instant::now(),
                outcome: outcome.clone(),
            }));
            cx.update(|window, _| schedule_driver(window, driver, AutosaveDriver::step));
            let report = drive_until_outcome(&mut cx, &outcome);
            assert_eq!(report["config"]["script"], json!("autosave"));
            assert_eq!(
                report["details"]["gesture_predicate_active_during_drag"],
                json!(true)
            );
            assert_eq!(
                report["details"]["autosave_timer_armed_while_dirty"],
                json!(true)
            );
            assert_eq!(
                report["details"]["autosave_timer_cleared_after_clean"],
                json!(true)
            );
            assert_eq!(report["details"]["iterations_completed"], json!(3));
            assert!(report["metrics"]["ui_stall_ms"]["p99"].is_number());
            assert!(report["metrics"]["autosave_wall_ms"]["p99"].is_number());
            let cmp = crate::compare::compare(&report, &report, 10.0, &[])
                .expect("autosave report is compare-compatible");
            assert!(cmp.passed());
        }

        #[test]
        fn headless_tabs_driver_preserves_uinv8_and_produces_ub2_ub6_report() {
            let state = TempStateDir::new("headless-tabs").expect("temp dir");
            let doc0 = build_doc(Sheet::Stress(StressSheet::Parts1k), 0).expect("doc0");
            let doc1 = build_doc(Sheet::Stress(StressSheet::Parts1k), 1).expect("doc1");

            let mut app = TestAppContext::single();
            let (_shell, ws, mut cx) = open_headless_shell(&mut app, &state, false, |cx| {
                Workspace::new(None).with_empty_sheet(cx)
            });
            let docs = cx.update(|window, cx| {
                let mut handles = Vec::new();
                for (i, doc) in [doc0, doc1].into_iter().enumerate() {
                    let entity = cx.new(|_| doc);
                    let handle = ws
                        .update(cx, |ws, cx| {
                            ws.open_doc(entity, None, format!("Tab {}", i + 1).into(), window, cx)
                        })
                        .expect("open tab");
                    handles.push(handle);
                }
                ws.update(cx, |ws, cx| ws.activate(0, window, cx));
                handles
            });
            cx.run_until_parked();

            let outcome: Outcome = Rc::new(RefCell::new(None));
            let config = UiConfig {
                sheet: Sheet::Stress(StressSheet::Parts1k),
                script: UiScript::Tabs,
                docs: 2,
                iterations: 6,
                warmup: 2,
                size: SHELL_WINDOW,
                engine: None,
            };
            let driver = Rc::new(RefCell::new(TabsDriver {
                config,
                ws,
                recovery_dir: state.recovery_dir(),
                docs,
                oracle: Vec::new(),
                phase: TabsPhase::Startup(2),
                dispatch_ms: Vec::new(),
                started: Instant::now(),
                outcome: outcome.clone(),
            }));
            cx.update(|window, _| schedule_driver(window, driver.clone(), TabsDriver::step));
            let report = drive_until_outcome(&mut cx, &outcome);
            {
                let d = driver.borrow();
                assert_eq!(d.oracle.len(), 2);
                assert_ne!(
                    d.oracle[0], d.oracle[1],
                    "tabs oracle must seed distinct per-tab state"
                );
                assert!(d.oracle[0].can_undo && d.oracle[0].can_redo);
                assert!(!d.oracle[0].selection.is_empty());
                assert_eq!(d.oracle[1].tool, Tool::Wire);
            }
            assert_eq!(report["config"]["script"], json!("tabs"));
            assert_eq!(report["details"]["uinv8_preserved"], json!(true));
            assert_eq!(report["details"]["switches"], json!(6));
            assert!(report["metrics"]["dispatch_ms"]["p99"].is_number());
            assert!(recovery_dir_is_empty(&state.recovery_dir()));
            let cmp = crate::compare::compare(&report, &report, 10.0, &[])
                .expect("tabs report is compare-compatible");
            assert!(cmp.passed());
        }

        #[test]
        fn headless_theme_driver_switches_graphite_and_gray_and_reports_ub7() {
            let state = TempStateDir::new("headless-theme").expect("temp dir");
            let doc = build_doc(Sheet::Stress(StressSheet::Parts1k), 0).expect("1k doc");

            let mut app = TestAppContext::single();
            let (shell, ws, mut cx) = open_headless_shell(&mut app, &state, false, |cx| {
                Workspace::new(None).with_empty_sheet(cx)
            });
            let docs = cx.update(|window, cx| {
                let entity = cx.new(|_| doc);
                let handle = ws
                    .update(cx, |ws, cx| {
                        ws.open_doc(entity, None, "Sheet 1".into(), window, cx)
                    })
                    .expect("open tab");
                ws.update(cx, |ws, cx| ws.activate(0, window, cx));
                vec![handle]
            });
            cx.run_until_parked();

            let outcome: Outcome = Rc::new(RefCell::new(None));
            let config = UiConfig {
                sheet: Sheet::Stress(StressSheet::Parts1k),
                script: UiScript::Theme,
                docs: 1,
                iterations: 2 * THEME_SWITCH_PERIOD,
                warmup: 4,
                size: SHELL_WINDOW,
                engine: None,
            };
            let driver = Rc::new(RefCell::new(ThemeDriver {
                config,
                shell,
                ws,
                docs,
                recovery_dir: state.recovery_dir(),
                phase: ThemePhase::Startup(2),
                acc: FrameAccumulator::new(),
                window_start: None,
                windows: Vec::new(),
                switches: 0,
                expected: None,
                paints_at_switch: 0,
                mismatches: 0,
                renders_start: ShellRenderSnapshot::default(),
                draws_start: 0,
                started: Instant::now(),
                outcome: outcome.clone(),
            }));
            cx.update(|window, _| schedule_driver(window, driver, ThemeDriver::step));
            let report = drive_until_outcome(&mut cx, &outcome);
            assert_eq!(report["config"]["script"], json!("theme"));
            assert_eq!(report["metrics"]["theme_switches"], json!(2));
            assert_eq!(report["metrics"]["switch_windows"], json!(2));
            // UTC-theme: both switches took effect (Graphite -> Gray -> Graphite).
            assert_eq!(report["metrics"]["theme_mismatches"], json!(0));
            assert_eq!(report["details"]["window_frames_around_switch"], json!(10));
            assert!(recovery_dir_is_empty(&state.recovery_dir()));
            let cmp = crate::compare::compare(&report, &report, 10.0, &[])
                .expect("theme report is compare-compatible");
            assert!(cmp.passed());
        }

        #[test]
        fn u1_10_shell_window_options_keeps_client_decorations_windowed_and_matches_bare_fullscreen()
         {
            let mut app = TestAppContext::single();
            app.update(|cx| {
                let windowed = shell_window_options_with_fullscreen(SHELL_WINDOW, cx, false, false);
                assert_eq!(
                    windowed.window_decorations,
                    Some(gpui::WindowDecorations::Client),
                    "windowed shell keeps UD1 client decorations"
                );
                assert!(matches!(
                    windowed.window_bounds,
                    Some(WindowBounds::Windowed(_))
                ));

                let fullscreen =
                    shell_window_options_with_fullscreen(SHELL_WINDOW, cx, false, true);
                assert_eq!(
                    fullscreen.window_decorations, None,
                    "fullscreen shell avoids KWin Client/Server triple pipeline rebuild"
                );
                assert!(matches!(
                    fullscreen.window_bounds,
                    Some(WindowBounds::Fullscreen(_))
                ));
                assert!(fullscreen.window_min_size.is_none());
            });
        }

        #[test]
        fn u3_8_headless_home_mounts_all_20_seeded_2000_primitive_cards() {
            let seed = HomeSeed::new(20, 0).expect("seed");
            let seeded = seed.materialize().expect("materialize");
            let root = seeded.root().to_path_buf();
            let recent = RecentFiles::load(&root.join("recent.ron")).expect("recent.ron loads");
            assert_eq!(recent.len(), 20);
            assert!(recent.entries().iter().all(|e| {
                e.preview
                    .as_ref()
                    .is_some_and(|p| p.len() == omnia_app::home::preview::MAX_PREVIEW_PRIMITIVES)
            }));

            let state = TempStateDir::new("home-mounts-20").expect("temp dir");
            let mut app = TestAppContext::single();
            app.update(|cx| {
                install_shell_globals(&state, false, cx).expect("install shell globals");
                cx.set_global(recent);
            });
            let handle = app.add_window(move |window, cx| {
                let ws = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
                Shell::new_on_home(ws, None, window, cx)
            });
            let shell = handle.entity(&app).expect("shell entity");
            let mut cx = VisualTestContext::from_window(handle.into(), &mut app);
            cx.simulate_resize(size(px(SHELL_WINDOW.0), px(SHELL_WINDOW.1)));
            cx.run_until_parked();
            cx.update(|_, cx| {
                let home = shell.read(cx).home().read(cx);
                assert_eq!(home.recent_entries().len(), 20);
                assert!(home.recent_entries().iter().all(|card| {
                    card.preview.as_ref().is_some_and(|p| {
                        p.len() == omnia_app::home::preview::MAX_PREVIEW_PRIMITIVES
                    })
                }));
            });
            assert!(cx.debug_bounds("home-recent-card-5").is_some());
            assert!(cx.debug_bounds("home-recent-card-6").is_none());
            drop(seeded);
        }

        /// The headless window is never active, so its report may carry only the two warnings
        /// that say present intervals were not recorded; a mismatch warning is a failure.
        fn assert_only_headless_warnings(report: &Value) {
            let warnings = report["warnings"].as_array().expect("warnings");
            assert!(
                warnings.iter().all(|w| w.as_str().is_some_and(|w| {
                    w.contains("window was not active") || w.contains("refresh interval unknown")
                })),
                "report: {report}"
            );
        }

        /// Runs one chrome script on the headless shell and returns its report.
        fn run_headless_chrome_on(
            what: &'static str,
            sheet: Sheet,
            script: UiScript,
            iterations: u32,
        ) -> Value {
            let state = TempStateDir::new(what).expect("temp dir");
            let doc = build_doc(sheet, 0).expect("doc");
            let mut app = TestAppContext::single();
            let (shell, ws, mut cx) = open_headless_shell(&mut app, &state, false, |cx| {
                Workspace::new(None).with_empty_sheet(cx)
            });
            let docs = cx.update(|window, cx| {
                let entity = cx.new(|_| doc);
                let handle = ws
                    .update(cx, |ws, cx| {
                        ws.open_doc(entity, None, "Sheet 1".into(), window, cx)
                    })
                    .expect("open tab");
                ws.update(cx, |ws, cx| ws.activate(0, window, cx));
                vec![handle]
            });
            cx.run_until_parked();
            let outcome: Outcome = Rc::new(RefCell::new(None));
            let config = UiConfig {
                sheet,
                script,
                docs: 1,
                iterations,
                warmup: 2,
                size: SHELL_WINDOW,
                engine: None,
            };
            let mounted = MountedShell {
                shell,
                ws,
                docs,
                recovery_dir: state.recovery_dir(),
            };
            let driver = Rc::new(RefCell::new(ChromeDriver::new(
                config,
                mounted,
                outcome.clone(),
            )));
            cx.update(|window, _| schedule_driver(window, driver, ChromeDriver::step));
            let report = drive_until_outcome(&mut cx, &outcome);
            assert!(recovery_dir_is_empty(&state.recovery_dir()));
            report
        }

        fn run_headless_chrome(what: &'static str, script: UiScript, iterations: u32) -> Value {
            run_headless_chrome_on(
                what,
                Sheet::Stress(StressSheet::Parts1k),
                script,
                iterations,
            )
        }

        fn run_headless_shell_run(
            what: &'static str,
            sheet: Sheet,
            script: Script,
            frames: u32,
        ) -> Value {
            let state = TempStateDir::new(what).expect("temp dir");
            let doc = build_doc(sheet, 0).expect("doc");
            let mut app = TestAppContext::single();
            let (shell, ws, mut cx) = open_headless_shell(&mut app, &state, false, |cx| {
                Workspace::new(None).with_empty_sheet(cx)
            });
            let docs = cx.update(|window, cx| {
                let entity = cx.new(|_| doc);
                let handle = ws
                    .update(cx, |ws, cx| {
                        ws.open_doc(entity, None, "Sheet 1".into(), window, cx)
                    })
                    .expect("open tab");
                ws.update(cx, |ws, cx| ws.activate(0, window, cx));
                vec![handle]
            });
            cx.run_until_parked();
            let outcome: Outcome = Rc::new(RefCell::new(None));
            let config = ShellRunConfig {
                sheet,
                script,
                frames,
                warmup: 10,
                size: SHELL_WINDOW,
                instrument: None,
            };
            let driver = Rc::new(RefCell::new(ShellRunDriver::new(
                config,
                shell,
                ws,
                docs,
                None,
                outcome.clone(),
            )));
            cx.update(|window, _| schedule_driver(window, driver, ShellRunDriver::step));
            let report = drive_until_outcome(&mut cx, &outcome);
            assert!(recovery_dir_is_empty(&state.recovery_dir()));
            report
        }

        #[test]
        fn headless_menus_driver_opens_and_closes_each_menu_with_zero_sheet_paints() {
            let iterations = (2 * MENU_KEYS.len()) as u32;
            let report =
                run_headless_chrome_on("headless-menus", Sheet::Empty, UiScript::Menus, iterations);
            assert_eq!(report["config"]["script"], json!("menus"));
            assert_only_headless_warnings(&report);
            assert_eq!(report["metrics"]["shell_sheet_paints"], json!(0));
            assert_eq!(report["metrics"]["modality_paints"], json!(0));
        }

        #[test]
        fn headless_panels_driver_toggles_each_dock_every_step() {
            let report =
                run_headless_chrome_on("headless-panels", Sheet::Empty, UiScript::Panels, 12);
            assert_eq!(report["config"]["script"], json!("panels"));
            assert_only_headless_warnings(&report);
            assert!(
                report["metrics"]["max_sheet_paints_per_frame"]
                    .as_u64()
                    .unwrap_or(u64::MAX)
                    <= 1
            );
        }

        #[test]
        fn headless_chrome_hover_driver_sweeps_chrome_with_zero_sheet_paints() {
            let report = run_headless_chrome_on(
                "headless-chrome-hover",
                Sheet::Empty,
                UiScript::ChromeHover,
                360,
            );
            assert_eq!(report["config"]["script"], json!("chrome-hover"));
            assert_only_headless_warnings(&report);
            assert_eq!(report["metrics"]["shell_sheet_paints"], json!(0));
            assert_eq!(report["metrics"]["modality_paints"], json!(0));
        }

        #[test]
        fn headless_resize_driver_drags_toolbox_splitter_within_ub3() {
            let report =
                run_headless_chrome_on("headless-resize", Sheet::Empty, UiScript::Resize, 80);
            assert_eq!(report["config"]["script"], json!("resize"));
            assert_only_headless_warnings(&report);
            assert_eq!(report["details"]["toolbox_width"]["min"], json!(260.0));
            assert_eq!(report["details"]["toolbox_width"]["max"], json!(420.0));
            assert!(
                report["metrics"]["max_sheet_paints_per_frame"]
                    .as_u64()
                    .unwrap_or(u64::MAX)
                    <= 1
            );
        }

        #[test]
        fn headless_run_shell_pan_and_zoom_attribute_zero_overlay_allocs() {
            let _guard = crate::alloc::lock_ours_tests();
            for (label, sheet, script) in [
                ("headless-pan-empty", Sheet::Empty, Script::Pan),
                ("headless-zoom-empty", Sheet::Empty, Script::Zoom),
                (
                    "headless-pan-1k",
                    Sheet::Stress(StressSheet::Parts1k),
                    Script::Pan,
                ),
                (
                    "headless-zoom-1k",
                    Sheet::Stress(StressSheet::Parts1k),
                    Script::Zoom,
                ),
            ] {
                let report = run_headless_shell_run(label, sheet, script, 20);
                assert_only_headless_warnings(&report);
                assert_eq!(report["config"]["ours_scope"], json!("overlay"), "{label}");
                assert_eq!(
                    report["metrics"]["allocs_per_frame"]["ours"]["max"],
                    json!(0.0),
                    "UB5/Q5 {label}: {report}"
                );
                assert!(
                    report["details"]["view_renders"]["readouts"]
                        .as_u64()
                        .unwrap_or(0)
                        >= 10,
                    "readouts must update during {label}: {report}"
                );
            }
        }

        #[test]
        fn headless_run_shell_hover_attributes_zero_allocs_and_zero_sheet_paints() {
            let _guard = crate::alloc::lock_ours_tests();
            let report = run_headless_shell_run(
                "headless-hover-1k",
                Sheet::Stress(StressSheet::Parts1k),
                Script::Hover,
                24,
            );
            assert_only_headless_warnings(&report);
            assert_eq!(report["config"]["script"], json!("hover"));
            assert_eq!(report["config"]["ours_scope"], json!("overlay"));
            assert_eq!(
                report["metrics"]["allocs_per_frame"]["ours"]["max"],
                json!(0.0),
                "UB5/Q5 shell hover: {report}"
            );
            assert_eq!(
                report["metrics"]["sheet_paints"],
                json!(0),
                "INV11/UB3 shell hover must not paint SheetView: {report}"
            );
            assert_eq!(
                report["details"]["hover_mismatches"],
                json!(0),
                "shell hover target mismatch: {report}"
            );
            assert!(
                report["details"]["hover_transitions"].as_u64().unwrap_or(0) >= 20,
                "shell hover must transition targets every step: {report}"
            );
            assert!(
                report["details"]["net_highlight_frames"]
                    .as_u64()
                    .unwrap_or(0)
                    > 0,
                "shell hover must exercise wire NetHighlight: {report}"
            );
            assert!(
                report["details"]["view_renders"]["readouts"]
                    .as_u64()
                    .unwrap_or(0)
                    >= 12,
                "readouts must update during shell hover: {report}"
            );
        }

        #[test]
        fn headless_popovers_driver_opens_and_closes_the_picker_popover_every_step() {
            // UB2 popovers: Enter on the focused trigger opens, Esc closes, checked a frame later.
            let report = run_headless_chrome("headless-popovers", UiScript::Popovers, 12);
            assert_eq!(report["config"]["script"], json!("popovers"));
            assert_only_headless_warnings(&report);
            assert_eq!(report["details"]["picker_popover"], json!("InUse"));
            assert_eq!(report["metrics"]["shell_sheet_paints"], json!(0));
            assert!(report["metrics"]["sheet_paints"].is_u64());
        }

        #[test]
        fn headless_dialogs_driver_opens_and_closes_each_dialog_every_step() {
            // UB2 dialogs: ShowShortcuts, About and Preferences each open, then Esc closes.
            let report = run_headless_chrome("headless-dialogs", UiScript::Dialogs, 12);
            assert_eq!(report["config"]["script"], json!("dialogs"));
            assert_only_headless_warnings(&report);
        }

        #[test]
        fn headless_instrument_drag_driver_drags_a_frame_200_px_with_zero_shell_sheet_paints() {
            // UB3 instrument-drag, UTC-instrument: 200 px over 30 frames, sheet paints 0.
            let iterations = 2 * INSTRUMENT_DRAG_LEG;
            let report = run_headless_chrome(
                "headless-instrument-drag",
                UiScript::InstrumentDrag,
                iterations,
            );
            assert_eq!(report["config"]["script"], json!("instrument-drag"));
            assert_only_headless_warnings(&report);
            assert_eq!(report["details"]["frame_x"]["travel"], json!(200.0));
            assert_eq!(report["metrics"]["shell_sheet_paints"], json!(0));
            assert_eq!(report["metrics"]["modality_paints"], json!(0));
        }

        #[test]
        fn headless_idle_shell_has_zero_renders_over_10s_with_modified_doc() {
            let state = TempStateDir::new("headless-idle").expect("temp dir");
            let mut app = TestAppContext::single();
            let (shell, ws, mut cx) = open_headless_shell(&mut app, &state, true, |cx| {
                Workspace::new(None).with_empty_sheet(cx)
            });
            cx.update(|window, cx| {
                for i in 0..2 {
                    let entity = cx.new(|_| Doc::new());
                    let handle = ws
                        .update(cx, |ws, cx| {
                            ws.open_doc(entity, None, format!("Sheet {}", i + 1).into(), window, cx)
                        })
                        .expect("open idle doc");
                    if i == 0 {
                        apply_dirty_edit(&handle, "IDLE_MODIFIED", cx).expect("dirty edit");
                    }
                }
                ws.update(cx, |ws, cx| ws.activate(0, window, cx));
            });
            cx.run_until_parked();
            // Advance 1 s settle window.
            cx.background_executor.advance_clock(Duration::from_secs(1));
            cx.run_until_parked();

            let start_snap = cx.update(|_, cx| ShellRenderSnapshot::capture(&shell, cx));
            // Advance 10 s idle window (UB4 / UTC-idle): autosave is at 60 s, so 0 renders.
            cx.background_executor
                .advance_clock(Duration::from_secs(10));
            cx.run_until_parked();
            let end_snap = cx.update(|_, cx| ShellRenderSnapshot::capture(&shell, cx));
            let delta = end_snap.delta(&start_snap);
            assert_eq!(
                delta.total_view_renders(),
                0,
                "UB4/UTC-idle: unexpected shell view renders during 10 s idle: {:?}",
                delta
            );
            assert_eq!(delta.sheet_paints, 0);
            let (modified_docs, toasts, autosave_armed) = cx.update(|_, cx| {
                let ws_ref = ws.read(cx);
                let modified = ws_ref
                    .documents()
                    .iter()
                    .filter(|d| d.read(cx).is_modified(cx))
                    .count();
                let toasts = ws_ref
                    .toast_layer()
                    .map_or(0, |t| t.read(cx).toasts().len());
                (modified, toasts, ws_ref.has_active_autosave_timer())
            });
            assert_eq!(modified_docs, 1);
            assert_eq!(toasts, 0);
            assert!(autosave_armed);
        }

        #[test]
        fn headless_sim_live_driver_streams_wien_to_xsc1_and_populates_results() {
            let _guard = crate::alloc::lock_ours_tests();
            // S4.4 / SB5 / SB6: streams Wien output to XSC1 with Results open and 1k background.
            let state = TempStateDir::new("headless-sim-live").expect("temp dir");
            let doc = build_doc(Sheet::Stress(StressSheet::Parts1k), 0).expect("1k doc");
            let prepared =
                prepare_wien_live_with_stop(EngineKind::RisC, 2e-3, WIEN_SIM_STREAM_STOP_S)
                    .expect("prepare wien live");
            let mut app = TestAppContext::single();
            let (shell, ws, mut cx) = open_headless_shell(&mut app, &state, false, |cx| {
                Workspace::new(None).with_empty_sheet(cx)
            });
            let doc_handle = cx.update(|window, cx| {
                let entity = cx.new(|_| doc);
                let handle = ws
                    .update(cx, |ws, cx| {
                        ws.open_doc(entity, None, "Sheet 1".into(), window, cx)
                    })
                    .expect("open doc");
                ws.update(cx, |ws, cx| ws.activate(0, window, cx));
                handle
            });
            cx.run_until_parked();

            let outcome: Outcome = Rc::new(RefCell::new(None));
            let config = UiConfig {
                sheet: Sheet::Stress(StressSheet::Parts1k),
                script: UiScript::SimLive,
                docs: 1,
                iterations: 4,
                warmup: 2,
                size: SHELL_WINDOW,
                engine: Some(EngineKind::RisC),
            };
            let driver = Rc::new(RefCell::new(SimLiveDriver {
                config,
                engine_kind: prepared.engine_kind,
                ngspice: prepared.ngspice,
                ir: prepared.ir,
                source_map: prepared.source_map,
                stream_tran: prepared.stream_tran,
                initial_result: Some(prepared.initial_result),
                shell: shell.clone(),
                ws: ws.clone(),
                docs: vec![doc_handle],
                recovery_dir: state.recovery_dir(),
                worker: None,
                phase: SimLivePhase::Startup(3),
                draws_before_warmup: 0,
                prev_draws: 0,
                step: 0,
                draws_start: 0,
                baseline: None,
                sheet_paints_start: 0,
                renders_start: ShellRenderSnapshot::default(),
                scope_ticks_start: 0,
                scope_paints_start: 0,
                scope_renders_start: 0,
                results_renders_start: 0,
                inst_layer_renders_start: 0,
                samples_consumed_start: (0, 0),
                solver_samples_forwarded_start: 0,
                previous_counts: AllocCounts::now(),
                allocs: Vec::with_capacity(4),
                multi_draw_steps: 0,
                started: Instant::now(),
                trace: None,
                outcome: outcome.clone(),
            }));
            cx.update(|window, _| schedule_driver(window, driver, SimLiveDriver::step));

            let mut report = None;
            for _ in 0..400 {
                cx.background_executor
                    .advance_clock(Duration::from_millis(20));
                std::thread::sleep(Duration::from_millis(15));
                cx.update(|window, cx| {
                    window.simulate_next_frame(cx);
                });
                cx.run_until_parked();
                if let Some(res) = outcome.borrow_mut().take() {
                    report = Some(res.expect("sim-live driver succeeded"));
                    break;
                }
            }
            let report = report.expect("sim-live driver finished within 400 frames");
            assert_eq!(report["config"]["script"], json!("sim-live"));
            assert_eq!(report["config"]["engine"], json!("risc"));
            assert_eq!(report["config"]["ours_scope"], json!("overlay+scope"));
            assert_only_headless_warnings(&report);
            assert_eq!(report["metrics"]["sheet_paints"], json!(0));
            assert_eq!(
                report["metrics"]["allocs_per_frame"]["ours"]["max"],
                json!(0.0)
            );
            assert_eq!(report["sim_live"]["results_panel_open"], json!(true));
            assert!(report["sim_live"]["results_traces"].as_u64().unwrap_or(0) > 0);
            assert_eq!(report["sim_live"]["expected_scope_updates"], json!(4));
            assert!(
                report["sim_live"]["samples_consumed"][0]
                    .as_u64()
                    .unwrap_or(0)
                    > 0
            );
            assert!(
                report["sim_live"]["samples_consumed"][1]
                    .as_u64()
                    .unwrap_or(0)
                    > 0
            );
            assert!(
                report["sim_live"]["measured_samples_consumed"][0]
                    .as_u64()
                    .unwrap_or(0)
                    > 0,
                "report: {report}"
            );
            assert!(
                report["sim_live"]["measured_samples_consumed"][1]
                    .as_u64()
                    .unwrap_or(0)
                    > 0,
                "report: {report}"
            );
            assert!(
                report["sim_live"]["measured_solver_samples_forwarded"]
                    .as_u64()
                    .unwrap_or(0)
                    > 0,
                "report: {report}"
            );
            assert!(
                report["sim_live"]["scope_ticks"].as_u64().unwrap_or(0) >= 4,
                "report: {report}"
            );
            assert!(
                report["sim_live"]["scope_paints"].as_u64().unwrap_or(0) >= 4,
                "report: {report}"
            );
            assert_eq!(report["sim_live"]["worker_orphan_alive"], json!(false));
            assert!(report["sim_live"]["solver_error"].is_null());
        }

        #[test]
        fn headless_sim_idle_shell_has_zero_renders_with_xsc1_and_results() {
            // S4.4 / SB8 / UB4 / SB6: paused XSC1 + Results + fixed sim readout + 2 docs (1
            // modified) produces 0 renders over 10 s idle.
            let state = TempStateDir::new("headless-sim-idle").expect("temp dir");
            let wien = prepare_wien_live_with_stop(EngineKind::RisC, 2e-3, WIEN_SIM_STREAM_STOP_S)
                .expect("prepare wien live");
            let doc0 = build_doc(Sheet::Stress(StressSheet::Parts1k), 0).expect("1k doc");
            let doc1 = Doc::new();
            let mut app = TestAppContext::single();
            let (shell, ws, mut cx) = open_headless_shell(&mut app, &state, true, |cx| {
                Workspace::new(None).with_empty_sheet(cx)
            });
            cx.update(|window, cx| {
                let entity0 = cx.new(|_| doc0);
                let h0 = ws
                    .update(cx, |ws, cx| {
                        ws.open_doc(entity0, None, "Sheet 1".into(), window, cx)
                    })
                    .expect("open 1k doc");
                apply_dirty_edit(&h0, "SIM_IDLE_DIRTY", cx).expect("dirty edit");
                let entity1 = cx.new(|_| doc1);
                ws.update(cx, |ws, cx| {
                    ws.open_doc(entity1, None, "Sheet 2".into(), window, cx)
                })
                .expect("open doc 2");
                ws.update(cx, |ws, cx| ws.activate(0, window, cx));
            });
            // Let initial 150 ms debounced ERC settle for the active doc before mounting views.
            cx.background_executor
                .advance_clock(Duration::from_millis(250));
            cx.run_until_parked();
            let erc_ready = cx.update(|_, cx| {
                let ws_ref = ws.read(cx);
                let doc_pair = ws_ref.active_document().map(|d| {
                    let raw = d.read(cx).doc().read(cx);
                    (raw.lineage(), raw.revision())
                });
                ws_ref.sim_controller().is_some_and(|sc| {
                    let pair = sc.read(cx).erc_pair();
                    pair.is_some() && pair == doc_pair
                })
            });
            assert!(
                erc_ready,
                "initial debounced ERC must settle before mounting sim-idle"
            );

            cx.update(|window, cx| {
                mount_sim_idle_views(&shell, &wien, window, cx).expect("mount sim-idle views");
            });
            cx.run_until_parked();
            // Advance 1 s settle window.
            cx.background_executor.advance_clock(Duration::from_secs(1));
            cx.run_until_parked();

            let start_shell = cx.update(|_, cx| ShellRenderSnapshot::capture(&shell, cx));
            let start_sim = cx.update(|_, cx| SimIdleViewSnapshot::capture(&shell, cx));
            cx.background_executor
                .advance_clock(Duration::from_secs(10));
            cx.run_until_parked();
            let end_shell = cx.update(|_, cx| ShellRenderSnapshot::capture(&shell, cx));
            let end_sim = cx.update(|_, cx| SimIdleViewSnapshot::capture(&shell, cx));

            let shell_delta = end_shell.delta(&start_shell);
            assert_eq!(shell_delta.total_view_renders(), 0, "{shell_delta:?}");
            assert_eq!(shell_delta.sheet_paints, 0);
            assert_eq!(end_sim.scope_ticks.saturating_sub(start_sim.scope_ticks), 0);
            assert_eq!(
                end_sim.scope_paints.saturating_sub(start_sim.scope_paints),
                0
            );
            assert_eq!(
                end_sim
                    .scope_renders
                    .saturating_sub(start_sim.scope_renders),
                0
            );
            assert_eq!(
                end_sim
                    .results_renders
                    .saturating_sub(start_sim.results_renders),
                0
            );
            assert_eq!(
                end_sim
                    .inst_layer_renders
                    .saturating_sub(start_sim.inst_layer_renders),
                0
            );
            let (modified_docs, doc_count, toasts, cmd_sim_time, readout_sim_time, autosave_armed) =
                cx.update(|_, cx| {
                    let ws_ref = ws.read(cx);
                    let modified = ws_ref
                        .documents()
                        .iter()
                        .filter(|d| d.read(cx).is_modified(cx))
                        .count();
                    let toasts = ws_ref
                        .toast_layer()
                        .map_or(0, |t| t.read(cx).toasts().len());
                    (
                        modified,
                        ws_ref.documents().len(),
                        toasts,
                        ws_ref.command_state().and_then(|s| s.read(cx).sim_time_ms),
                        ws_ref.readouts().and_then(|r| r.read(cx).sim_time_ms()),
                        ws_ref.has_active_autosave_timer(),
                    )
                });
            assert_eq!(doc_count, 2);
            assert_eq!(modified_docs, 1);
            assert_eq!(toasts, 0);
            assert_eq!(cmd_sim_time, Some(40));
            assert_eq!(readout_sim_time, Some(40));
            assert!(autosave_armed);
        }
    }
}
