//! The workspace screen (UD4, UD12, UK2 to UK6, UK11): title and menu bar, toolbar, the sheet
//! with the instruments strip, the Toolbox and bottom docks, the tab row and the status bar.
//!
//! Every region is its own entity embedded with `.cached(..)` (UD4, D7): a hover, a menu, a
//! `CommandState` flip or a status update notifies only its own view, and when `Workspace`
//! itself re-renders for a layout change, each unchanged child replays its previous frame (G6).
//! `Workspace` is notified only by a dock toggle or a splitter drag (and, from U2.2, a tab
//! switch). A dock change resizes the sheet, which repaints it at most once per frame (UB3).

use crate::{
    AgentHost,
    actions::{
        self, AcSweepAnalysis, AnalysisChoice, CanvasEdits, CloseTab, CommandState, Cut,
        CycleSimEngine, DcOpAnalysis, DcSweepAnalysis, Delete, EngineChoice, InstrumentKind,
        NewDocument, NextTab, Open, OpenRecent, Paste, PauseSimulation, PlaceGlobalLabel,
        PlaceGround, PlaceNetLabel, PlacePart, PreviousTab, Redo, RunSimulation, Save, SaveAs,
        ScreenKind, SelectAll, SelectTool, ShowHome, StopSimulation, ToggleAgent, ToggleInstrument,
        ToggleResults, ToggleSpreadsheet, ToggleToolbox, TransientAnalysis, Undo, ZoomFit, ZoomIn,
        ZoomOut, place_part_enabled,
    },
    chrome::{
        MenuBar, TitleBar, Toolbar, tab_order,
        tab_strip::{TAB_ROW_HEIGHT, TabInfo, TabStrip, TabStripEvent},
        title_bar::TITLE_BAR_HEIGHT,
        toolbar::{TOOLBAR_HEIGHT, ToolbarTool},
    },
    dialogs::{UnsavedChoice, UnsavedItem},
    document::{DocState, Document, DocumentEvent, HistoryMark, LoadedDoc, RecoveredDoc},
    files::{self, ErrorAction, FileError, FileErrorReport},
    home::preview::PreviewSummary,
    instruments::{
        BodePlotterView, InstrumentLayer, InstrumentLayerEvent, InstrumentStrip, MultimeterEvent,
        MultimeterInputConfig, MultimeterMode, MultimeterReading, MultimeterView, OscilloscopeView,
        compute_ac_samples_from_result, compute_current_reading_from_result,
        compute_diff_reading_from_result, compute_ohmmeter_reading_from_voltage,
        compute_reading_from_result, compute_transfer_from_result, strip::STRIP_WIDTH,
    },
    key_target::KeyTargetRouter,
    panels::{
        AGENT_WIDTH, BOTTOM_PANEL_GAP, DockLayout, Panel, ResolvedDocks, StubPanel,
        agent::AgentPanel,
        hierarchy::{DesignLine, HierarchyEvent, HierarchyView},
        inspector::PartInspector,
        project::{DesignEntry, ProjectEvent, ProjectView},
        project_files::{self, ProjectFiles},
        toolbox::{ToolboxEvent, ToolboxPanel, ToolboxTab},
        visibility::VisibilityEvent,
    },
    persist::{PersistError, Prefs, RecentEntry, RecentFiles, VisibilityPrefsFile, WindowState},
    readout::{READOUTS_WIDTH, Readouts},
    recovery::{self, AutosaveState, RecoveryDir, RecoveryEntry, RecoveryOrigin, WriteFinished},
    sim::{
        ErcBar, ErcBarEvent, InstrumentBindings, InstrumentPort, ResultsPanel, ResultsPanelEvent,
        ResultsTab, ScopeStreamChannels, SimController, SimEvent, SimFailure, SimPhase,
    },
    status_bar::{STATUS_BAR_HEIGHT, StatusBar},
    theme::{self, ActiveTheme, ThemeObserver},
    toast::{ToastKind, ToastLayer},
    widgets::splitter::{Splitter, SplitterDragEvent},
};
use gpui::{
    App, Bounds, Context, DispatchPhase, Entity, EventEmitter, ExternalPaths, FocusHandle,
    FontWeight, Global, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathPromptOptions,
    PinchEvent, ScrollEvent, SharedString, StyleRefinement, Subscription, Task, WeakEntity, Window,
    div, point, prelude::*, px,
};
use omnia_canvas::{
    Camera, CanvasClipboard, LayerVisibility, PreparedTextCache, SheetCanvas,
    keymap::{MirrorHorizontal, MirrorVertical, PlaceWire, Rotate},
    tool::{CanvasHistory, Tool, doc_key},
};
use omnia_doc::{Command, Doc, ParamValue, Pt, SymbolId, prefs::WiringPrefs};
use omnia_sim::{
    AcSample, ErcCode, ErcSeverity, MultimeterFunction, Sample, SimResult, SolverOptions, Trace,
    TraceKind,
};
use omnia_symbols::SymbolLibrary;
use std::{
    cell::Cell,
    collections::VecDeque,
    fs::File,
    num::NonZeroU64,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Instant, SystemTime},
};

/// The sheet's offset below the toolbar (UK4).
pub const SHEET_TOP_GAP: f32 = 6.0;
/// The sheet's left edge and the strip's right edge inset from the window (UK4).
pub const EDGE_INSET: f32 = 8.0;
/// Space between the sheet and the strip (UK4).
pub const STRIP_GAP: f32 = 6.0;
/// The sheet's corner radius (UK4).
pub const SHEET_RADIUS: f32 = 10.0;
/// The tab row's offset below the sheet (UK5).
pub const TAB_ROW_GAP: f32 = 8.0;
/// Space between the tab row and the status bar (mockup: tabs at 818 + 32, status bar at 860).
pub const STATUS_GAP: f32 = 10.0;
/// The first document's name (UK14).
pub const FIRST_UNTITLED: &str = "Untitled 1";

/// The library symbol `Place > Ground` places: the one Sources > Ground lists (UD23).
const GROUND_SYMBOL: &str = "Ground-COM-General";

/// The region the docks and the sheet share for a window of `viewport` logical pixels: right
/// of the window's left inset, left of the strip, between the toolbar and the tab row.
pub fn dock_area(viewport: (f32, f32)) -> (f32, f32) {
    let width = viewport.0 - EDGE_INSET - STRIP_GAP - STRIP_WIDTH - EDGE_INSET;
    let height = viewport.1
        - TITLE_BAR_HEIGHT
        - TOOLBAR_HEIGHT
        - SHEET_TOP_GAP
        - TAB_ROW_GAP
        - TAB_ROW_HEIGHT
        - STATUS_GAP
        - STATUS_BAR_HEIGHT;
    (width.max(0.0), height.max(0.0))
}

/// Instruments with a sheet symbol in UK4 strip order, placed by the strip, Window > Instruments
/// and [`ToggleInstrument`] (S3.2) when no floating frame for that instrument is open yet; all
/// other instruments (and already-open frames) open or raise in [`InstrumentLayer`] (U4.1).
pub const SHEET_INSTRUMENTS: [(InstrumentKind, &str, &str); 3] = [
    (
        InstrumentKind::Multimeter,
        "Instrument-Omnia-XMM",
        "window.instrument.multimeter",
    ),
    (
        InstrumentKind::Oscilloscope,
        "Instrument-Omnia-XSC",
        "window.instrument.oscilloscope",
    ),
    (
        InstrumentKind::BodePlotter,
        "Instrument-Omnia-XBP",
        "window.instrument.bode_plotter",
    ),
];

/// Optional disk path for persisting [`RecentFiles`] outside isolated tests (`UD7`, `UD10`).
#[derive(Clone, Debug)]
pub struct RecentFilesPath(pub PathBuf);

impl Global for RecentFilesPath {}

/// Optional disk path for `prefs.ron` outside isolated tests (`UD10`, `UD14`).
#[derive(Clone, Debug)]
pub struct PrefsPath(pub PathBuf);

impl Global for PrefsPath {}

/// Optional disk path for `window.ron` outside isolated tests (`UD10`).
#[derive(Clone, Debug)]
pub struct WindowStatePath(pub PathBuf);

impl Global for WindowStatePath {}

/// Events emitted by [`Workspace`] for modal dialogs and screen transitions (`U2.4`, `U2.7`,
/// `U3.4`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceEvent {
    FileError(FileErrorReport),
    FileErrorDismissed(u64),
    CloseDirty(Entity<Document>),
    CloseDirtyCleared,
    QuitDirty(Vec<UnsavedItem>),
    RecoveryOffer(Vec<RecoveryEntry>),
    RecoveryOfferCleared,
    ShowHome,
    ShowWorkspace,
    RecentFilesChanged,
}

impl EventEmitter<WorkspaceEvent> for Workspace {}

struct PendingError {
    id: u64,
    report: FileErrorReport,
    retry_doc: Option<Entity<Document>>,
}

enum PendingCloseFlow {
    CloseTabAfterSave(Entity<Document>),
    QuitAfterSaveAll {
        current_doc: Option<Entity<Document>>,
        queue: VecDeque<Entity<Document>>,
    },
}

impl PendingCloseFlow {
    fn targets(&self, doc_handle: &Entity<Document>) -> bool {
        match self {
            Self::CloseTabAfterSave(target) => target == doc_handle,
            Self::QuitAfterSaveAll { current_doc, .. } => current_doc.as_ref() == Some(doc_handle),
        }
    }
}

struct SaveOutcome {
    target: PathBuf,
    update_path: bool,
    cursor: u64,
    saved_parts: u32,
    saved_preview: Option<PreviewSummary>,
    result: Result<(), FileError>,
}

pub struct Workspace {
    frames_remaining: Option<NonZeroU64>,
    sheet: Option<Sheet>,
    theme_observer: ThemeObserver,
    renders: u64,
    draws_unseen: bool,
}

impl Sheet {
    /// Whether the Toolbox is open with its Inspector expanded, the only state in which the
    /// inspector is fed and rendered (UB5, UD24).
    fn inspector_live(&self, cx: &App) -> bool {
        self.docks.toolbox && self.toolbox.read(cx).inspector_expanded()
    }

    /// The open Toolbox's tab, whether or not the dock is on screen now.
    fn toolbox_tab(&self, cx: &App) -> Option<ToolboxTab> {
        self.docks.toolbox.then(|| self.toolbox.read(cx).tab())
    }

    /// Whether the open Toolbox is on screen: Home covers it, a small window hides the dock, and
    /// the window itself may be covered or minimized. Before the first frame it is not.
    fn toolbox_on_screen(&self, cx: &App) -> bool {
        self.window_visible
            && self.state.read(cx).screen == ScreenKind::Workspace
            && self.docks.resolve(self.area).toolbox.is_some()
    }

    /// The Toolbox left the screen: its tree catches up when it returns, and the Project tree
    /// reads its folders again then (UQ30).
    fn tree_left_screen(&mut self) {
        self.tree_stale = true;
        self.project_files.hide();
    }

    /// Whether anything on screen follows the selected part: the expanded Inspector, or the
    /// Hierarchy's highlight.
    fn selection_live(&self, cx: &App) -> bool {
        self.inspector_live(cx) || self.toolbox_tab(cx) == Some(ToolboxTab::Hierarchy)
    }

    /// The Hierarchy's next view: the open designs, and the active one's parts and selection
    /// once it is ready. The part list is rebuilt only when its parts changed (UD24).
    fn hierarchy_view(&self, cx: &App) -> HierarchyView {
        let ready =
            |document: &Document| matches!(document.state(), DocState::Ready | DocState::Saving);
        let designs = self
            .documents
            .iter()
            .map(|entity| {
                let document = entity.read(cx);
                DesignLine {
                    id: entity.entity_id().as_u64(),
                    name: document.name().clone(),
                    count: ready(document)
                        .then(|| document.doc().read(cx).part_count().to_string().into()),
                }
            })
            .collect();
        let document = self
            .active
            .and_then(|index| self.documents.get(index))
            .map(|entity| entity.read(cx))
            .filter(|document| ready(document));
        self.toolbox.read(cx).hierarchy_pane().read(cx).view().next(
            designs,
            self.active,
            document.map(|document| document.doc().read(cx)),
            document.and_then(|document| document.selection_target(cx).part),
            &self.library,
        )
    }

    /// The cached project view of the open documents (UD22): names, folders and counts as the
    /// documents supply them, the active index and the active design's Instrument-class part
    /// count (UQ27). A document that is still loading or failed supplies no counts.
    fn project_view(&self, cx: &App) -> ProjectView {
        let designs = self
            .documents
            .iter()
            .map(|entity| {
                let document = entity.read(cx);
                let ready = matches!(document.state(), DocState::Ready | DocState::Saving);
                let (parts, nets) = if ready {
                    let (parts, nets) = document.counts(cx);
                    (Some(parts), Some(nets))
                } else {
                    (None, None)
                };
                DesignEntry {
                    id: entity.entity_id().as_u64(),
                    name: document.name().clone(),
                    folder: document
                        .path()
                        .and_then(|path| path.parent())
                        .map(PathBuf::from),
                    file: document
                        .path()
                        .and_then(|path| path.file_name())
                        .map(|name| SharedString::from(name.to_string_lossy().into_owned())),
                    parts,
                    nets,
                }
            })
            .collect();
        let instruments = self
            .active
            .and_then(|index| self.documents.get(index))
            .map(|document| document.read(cx))
            .filter(|document| matches!(document.state(), DocState::Ready | DocState::Saving))
            .map(|document| document.instrument_count(&self.library, cx));
        ProjectView {
            designs,
            active: self.active,
            instruments,
            closed: self.project_files.closed().clone(),
        }
    }
}

/// The splitters whose drag gates agent mutations (mcp-plan.md 11.6.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DraggedSplitter {
    Toolbox,
    Bottom,
    Inspector,
}

/// The workspace's views, each a separately cached entity (UD4, D7).
struct Sheet {
    documents: Vec<Entity<Document>>,
    active: Option<usize>,
    next_untitled: u32,
    pending_paths: Vec<PathBuf>,
    next_error_id: u64,
    pending_errors: VecDeque<PendingError>,
    pending_close_dirty: Option<Entity<Document>>,
    pending_close_flow: Option<PendingCloseFlow>,
    pending_quit: bool,
    pending_recovery: Vec<RecoveryEntry>,
    recovery: AutosaveState,
    library: Arc<SymbolLibrary>,
    state: Entity<CommandState>,
    title_bar: Entity<TitleBar>,
    menu_bar: Entity<MenuBar>,
    toolbar: Entity<Toolbar>,
    canvas: Option<Entity<SheetCanvas>>,
    strip: Entity<InstrumentStrip>,
    instruments: Entity<InstrumentLayer>,
    tab_strip: Entity<TabStrip>,
    panels: [Entity<StubPanel>; 4],
    /// The Agent dock's content (UD25) and the host it shows, once the shell hands one over.
    agent_panel: Entity<AgentPanel>,
    agent_host: Option<WeakEntity<AgentHost>>,
    /// The open Agent dock missed a change while it was off screen.
    agent_stale: bool,
    _agent_host_subscription: Option<Subscription>,
    status_bar: Entity<StatusBar>,
    /// Live simulation controller, ERC indicator (S3.1), and Results dock panel (S3.5).
    sim_controller: Entity<SimController>,
    /// Last default simulator engine observed from global [`Prefs`] (`SQ6`, `S4.3`).
    last_pref_engine: EngineChoice,
    erc_bar: Entity<ErcBar>,
    results_panel: Entity<ResultsPanel>,
    /// The Toolbox dock's part inspector, its lower panel; fed only while the Toolbox is open and
    /// the panel expanded (UB5, UD24).
    inspector: Entity<PartInspector>,
    /// The Toolbox dock's content: its two panels (UD24).
    toolbox: Entity<ToolboxPanel>,
    /// Last `SimController::erc_version()` pushed into `erc_bar` (avoids cloning
    /// diagnostics on 100 ms sim-time ticks).
    last_erc_version: Option<u64>,
    /// Live floating instrument views mounted inside `instruments` (`S3.3`, `S3.4`, `S3.6`).
    scope_view: Option<Entity<OscilloscopeView>>,
    multimeter_view: Option<Entity<MultimeterView>>,
    /// Persisted multimeter mode across floating frame close/reopen (`SD4`, `SD10`).
    multimeter_mode: MultimeterMode,
    multimeter_subscription: Option<Subscription>,
    bode_view: Option<Entity<BodePlotterView>>,
    /// Run generation whose live `SampleRing` streams were attached to `scope_view`.
    scope_streamed_run_gen: Option<u64>,
    /// `true` while `scope_view` currently holds live ring consumers.
    scope_streaming_attached: bool,
    /// `true` when the attached stream resumed after closing `scope_view` mid-run (`S3.6`).
    scope_stream_partial: bool,
    /// `true` while `scope_view` displays traces or attached stream data from a run.
    scope_has_data: bool,
    /// Last `SimController::result_version()` mirrored into `scope_view`.
    last_scope_result_version: u64,
    /// Last `SimController::result_version()` mirrored into `multimeter_view` / `bode_view`.
    last_instrument_result_version: u64,
    /// The shown tree missed a change while its dock was off screen.
    tree_stale: bool,
    /// The closed designs the Project tree lists (UQ30).
    project_files: ProjectFiles,
    _instruments_subscription: Subscription,
    readouts: Entity<Readouts>,
    toast_layer: Entity<ToastLayer>,
    docks: DockLayout,
    /// Whether the last render drew the Toolbox and the Agent dock.
    drawn: (bool, bool),
    /// The dock area at the last render, for splitter drags between renders.
    area: (f32, f32),
    /// A dock splitter drag is under way (mcp-plan.md 11.6.2 `WorkspaceDrag`, A4.2).
    /// The splitter being dragged, if any (mcp-plan.md 11.6.2).
    splitter_drag: Option<DraggedSplitter>,
    /// Cached `(part_count, net_count)` of the active document (U2.1; U1.8 wires to `StatusBar`).
    active_counts: (usize, usize),
    focus_handle: FocusHandle,
    doc_subscriptions: Vec<Subscription>,
    _sim_subscription: Subscription,
    _erc_subscription: Subscription,
    _results_subscription: Subscription,
    _toolbox_subscription: Subscription,
    history_subscription: Option<Subscription>,
    /// Follows the active canvas's tool for the toolbar (UD23).
    tool_subscription: Option<Subscription>,
    _clipboard_subscription: Subscription,
    _theme_subscription: Subscription,
    _prefs_subscription: Subscription,
    /// Test-only focus hook for the stub Toolbox dock until the Toolbox panel gains real controls.
    #[cfg(test)]
    toolbox_focus: Option<FocusHandle>,
    tab_strip_subscription: Option<Subscription>,
    /// The Project pane's design activations (UD22), bound with the window.
    project_subscriptions: [Option<Subscription>; 2],
    visibility_subscription: Option<Subscription>,
    input_subscription: Option<Subscription>,
    window_subscriptions_bound: bool,
    /// Whether frames drawn for the window are shown (GPUI's `Window::is_visible`), or are to be
    /// complete all the same; see [`Workspace::draw_unseen`].
    window_visible: bool,
    _window_visibility: Option<Subscription>,
}

impl Workspace {
    /// The text-only workspace (the T0.2 font check renders this one).
    pub fn new(frames_remaining: Option<NonZeroU64>) -> Self {
        Self {
            frames_remaining,
            sheet: None,
            theme_observer: ThemeObserver::default(),
            renders: 0,
            draws_unseen: false,
        }
    }

    /// Adds the full workspace around one untitled document: the sheet starting at 100%
    /// centred on the sheet origin, with pan and zoom (T1.5), the chrome, the strip, the docks
    /// (closed) and the status bar.
    pub fn with_sheet(self, cx: &mut Context<Self>) -> Self {
        self.build_sheet(None, Vec::new(), cx)
    }

    /// Adds the full workspace with no initial untitled tab, opening `paths` once the window
    /// mounts (`UD7`, `UD15`).
    pub fn with_paths(self, paths: Vec<PathBuf>, cx: &mut Context<Self>) -> Self {
        self.build_sheet(None, paths, cx)
    }

    /// Adds the full workspace with no documents open (for tests and path-based launch).
    pub fn with_empty_sheet(self, cx: &mut Context<Self>) -> Self {
        let theme = theme::theme(cx);
        let fallback_canvas =
            cx.new(|cx| SheetCanvas::new(Camera::new(Pt::ZERO, 1.0, Bounds::default()), theme, cx));
        self.build_sheet_with(Vec::new(), None, 1, Vec::new(), fallback_canvas, cx)
    }

    fn build_sheet(
        self,
        _unused: Option<()>,
        pending_paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Self {
        let theme = theme::theme(cx);
        if pending_paths.is_empty() {
            let doc = cx.new(|cx| Document::untitled(1, theme, cx));
            let canvas = doc.read(cx).canvas().clone();
            self.build_sheet_with(vec![doc], Some(0), 2, Vec::new(), canvas, cx)
        } else {
            let fallback_canvas = cx.new(|cx| {
                SheetCanvas::new(Camera::new(Pt::ZERO, 1.0, Bounds::default()), theme, cx)
            });
            self.build_sheet_with(Vec::new(), None, 1, pending_paths, fallback_canvas, cx)
        }
    }

    fn build_sheet_with(
        mut self,
        documents: Vec<Entity<Document>>,
        active: Option<usize>,
        next_untitled: u32,
        pending_paths: Vec<PathBuf>,
        readout_canvas: Entity<SheetCanvas>,
        cx: &mut Context<Self>,
    ) -> Self {
        let theme = theme::theme(cx);
        let wiring_prefs = validated_wiring_prefs(cx);
        let render_prefs = validated_render_prefs(cx);
        for doc in &documents {
            let doc_canvas = doc.read(cx).canvas().clone();
            sync_canvas_wiring_prefs(&doc_canvas, wiring_prefs, cx);
            sync_canvas_render_prefs(&doc_canvas, render_prefs, cx);
        }
        sync_canvas_wiring_prefs(&readout_canvas, wiring_prefs, cx);
        sync_canvas_render_prefs(&readout_canvas, render_prefs, cx);
        let library = SymbolLibrary::builtin();
        let tabs: Vec<(u64, TabInfo)> = documents
            .iter()
            .map(|d| (d.entity_id().as_u64(), d.read(cx).tab_info(cx)))
            .collect();
        let active_doc = active.and_then(|i| documents.get(i));
        let (has_document, untitled, counts, canvas) = match active_doc {
            Some(doc) => {
                let d = doc.read(cx);
                (
                    true,
                    d.is_untitled(),
                    d.counts(cx),
                    Some(d.canvas().clone()),
                )
            }
            None => (false, false, (0, 0), None),
        };
        if let Some(canvas) = &canvas {
            tab_order::configure_sheet_focus(canvas.read(cx).focus_handle());
            canvas.update(cx, |canvas, cx| canvas.mount_overlay(cx));
        }
        let state = cx.new(|cx| CommandState {
            screen: ScreenKind::Workspace,
            has_document,
            tab_count: documents.len(),
            untitled,
            has_clip: SheetCanvas::has_clip(cx),
            canvas_edits: CanvasEdits::workspace(),
            theme: theme_choice(cx),
            ..CommandState::default()
        });
        let menu_bar = cx.new(|cx| MenuBar::new(state.clone(), library.clone(), cx));
        let title_bar = cx.new(|_| TitleBar::new(menu_bar.clone()));
        let toolbar = cx.new(|cx| Toolbar::new(state.clone(), cx));
        let strip = cx.new(|_| InstrumentStrip::new());
        let instruments = cx.new(|_| InstrumentLayer::new(&strip));
        let tab_strip = cx.new(|_| TabStrip::with_doc_tabs(tabs));
        let panels = Panel::ALL.map(|panel| cx.new(|_| StubPanel::new(panel)));
        let status_bar = cx.new(|_| StatusBar::new(theme));
        // S3.1 / S4.3: live simulation controller initialized from global Prefs + ERC indicator.
        // S3.5: bottom-dock ResultsPanel mounted into `dock-results`.
        let (default_engine, solver_options) = validated_simulator_prefs(cx);
        let sim_controller =
            cx.new(|_| SimController::with_defaults(default_engine, solver_options));
        let erc_bar = cx.new(|_| ErcBar::new(theme));
        let results_panel = cx.new(|_| ResultsPanel::new());
        panels[Panel::Results as usize].update(cx, |panel, cx| {
            panel.set_content(results_panel.clone(), cx);
        });
        // The Toolbox panel replaces the Toolbox placeholder; the part inspector is its lower
        // panel (UD24).
        let inspector = cx.new(|_| PartInspector::new());
        let toolbox = cx.new(|cx| ToolboxPanel::new(inspector.clone(), cx));
        panels[Panel::Toolbox as usize].update(cx, |panel, cx| {
            panel.set_content(toolbox.clone(), cx);
        });
        let agent_panel = cx.new({
            let workspace = cx.weak_entity();
            |cx| AgentPanel::new(workspace, cx)
        });
        panels[Panel::Agent as usize].update(cx, |panel, cx| {
            panel.set_content(agent_panel.clone(), cx);
        });
        let toolbox_subscription =
            cx.subscribe(&toolbox, |this, _toolbox, event: &ToolboxEvent, cx| {
                match *event {
                    // The Inspector stays as it is on every tab (UD24).
                    ToolboxEvent::TabChanged(_) => {
                        this.track_selection(cx);
                        this.sync_project(cx);
                    }
                    ToolboxEvent::InspectorToggled(expanded) => {
                        if !expanded {
                            // A splitter that leaves never reports its drag end (11.6.2).
                            this.end_splitter_drag(DraggedSplitter::Inspector);
                        }
                        this.apply_inspector_feed(cx);
                    }
                    ToolboxEvent::SplitterDragging(true) => {
                        this.start_splitter_drag(DraggedSplitter::Inspector)
                    }
                    ToolboxEvent::SplitterDragging(false) => {
                        this.end_splitter_drag(DraggedSplitter::Inspector)
                    }
                }
            });
        status_bar.update(cx, |bar, cx| bar.set_erc_bar(erc_bar.clone(), cx));
        let sim_subscription = cx.subscribe(
            &sim_controller,
            |this, _controller, event: &SimEvent, cx| {
                this.sync_sim_state(cx);
                match event {
                    SimEvent::StateChanged | SimEvent::ErcChanged => {}
                    SimEvent::RunBlockedByErc => this.on_sim_run_blocked_by_erc(cx),
                    SimEvent::RunFailed(failure) => this.on_sim_run_failed(failure, cx),
                }
            },
        );
        let erc_subscription =
            cx.subscribe(
                &erc_bar,
                |this, _bar, event: &ErcBarEvent, cx| match event {
                    ErcBarEvent::JumpTo(part) => this.jump_to_part(*part, cx),
                    ErcBarEvent::OpenDiagnostics => this.open_diagnostics(cx),
                },
            );
        let results_subscription = cx.subscribe(
            &results_panel,
            |this, _panel, event: &ResultsPanelEvent, cx| {
                if let ResultsPanelEvent::JumpTo(part) = event {
                    this.jump_to_part(*part, cx);
                }
            },
        );
        let instruments_subscription = cx.subscribe(
            &instruments,
            |this, _layer, event: &InstrumentLayerEvent, cx| {
                let InstrumentLayerEvent::Closed(kind) = event;
                let Some(sheet) = &mut this.sheet else {
                    return;
                };
                match kind {
                    InstrumentKind::Oscilloscope => {
                        let controller = sheet.sim_controller.clone();
                        let taken = sheet
                            .scope_view
                            .take()
                            .map(|scope| scope.update(cx, |s, cx| s.take_channels(cx)));
                        let streamed_gen = sheet.scope_streamed_run_gen.take();
                        sheet.scope_streaming_attached = false;
                        sheet.scope_stream_partial = false;
                        sheet.scope_has_data = false;
                        if let (Some((ch_a, ch_b)), Some(run_gen)) = (taken, streamed_gen)
                            && (ch_a.is_some() || ch_b.is_some())
                        {
                            controller.update(cx, |c, _| {
                                let subtitle = c.instrument_bindings().scope_subtitle();
                                c.return_scope_streams(
                                    run_gen,
                                    ScopeStreamChannels {
                                        ch_a,
                                        ch_b,
                                        subtitle,
                                        resumed_after_close: true,
                                    },
                                );
                            });
                        }
                    }
                    InstrumentKind::Multimeter => {
                        sheet.multimeter_view = None;
                        sheet.multimeter_subscription = None;
                    }
                    InstrumentKind::BodePlotter => {
                        sheet.bode_view = None;
                    }
                    _ => {}
                }
            },
        );
        let readouts = cx.new(|cx| Readouts::new(&readout_canvas, theme, cx));
        let toast_layer = cx.new(|_| ToastLayer::new());
        let doc_subscriptions = documents
            .iter()
            .map(|doc| {
                cx.subscribe(doc, |this, emitter, event: &DocumentEvent, cx| {
                    this.on_document_event(&emitter, event, None, cx);
                })
            })
            .collect();
        let clipboard_subscription = cx.observe_global::<CanvasClipboard>(|this, cx| {
            this.sync_clipboard_state(cx);
        });
        let theme_subscription = cx.observe_global::<ActiveTheme>(|this, cx| this.apply_theme(cx));
        let prefs_subscription = cx.observe_global::<Prefs>(|this, cx| this.apply_prefs(cx));
        self.sheet = Some(Sheet {
            documents,
            active,
            next_untitled,
            pending_paths,
            next_error_id: 1,
            pending_errors: VecDeque::new(),
            pending_close_dirty: None,
            pending_close_flow: None,
            pending_quit: false,
            pending_recovery: Vec::new(),
            recovery: AutosaveState::new(),
            library,
            state,
            title_bar,
            menu_bar,
            toolbar,
            canvas,
            strip,
            instruments,
            tab_strip,
            panels,
            agent_panel,
            agent_host: None,
            agent_stale: false,
            _agent_host_subscription: None,
            status_bar,
            sim_controller,
            last_pref_engine: default_engine,
            erc_bar,
            results_panel,
            inspector,
            toolbox,
            last_erc_version: None,
            scope_view: None,
            multimeter_view: None,
            multimeter_mode: MultimeterMode::default(),
            multimeter_subscription: None,
            bode_view: None,
            scope_streamed_run_gen: None,
            scope_streaming_attached: false,
            scope_stream_partial: false,
            scope_has_data: false,
            last_scope_result_version: 0,
            last_instrument_result_version: 0,
            tree_stale: false,
            project_files: ProjectFiles::default(),
            _instruments_subscription: instruments_subscription,
            readouts,
            toast_layer,
            docks: DockLayout::default(),
            drawn: (false, false),
            area: (0.0, 0.0),
            active_counts: counts,
            focus_handle: cx.focus_handle(),
            doc_subscriptions,
            _sim_subscription: sim_subscription,
            _erc_subscription: erc_subscription,
            _results_subscription: results_subscription,
            _toolbox_subscription: toolbox_subscription,
            history_subscription: None,
            tool_subscription: None,
            _clipboard_subscription: clipboard_subscription,
            _theme_subscription: theme_subscription,
            _prefs_subscription: prefs_subscription,
            #[cfg(test)]
            toolbox_focus: None,
            tab_strip_subscription: None,
            project_subscriptions: [None, None],
            visibility_subscription: None,
            input_subscription: None,
            window_subscriptions_bound: false,
            window_visible: true,
            _window_visibility: None,
            splitter_drag: None,
        });
        // S3.1: the controller makes sim available (Idle) and starts debounced ERC
        // once a ready (non-Loading) document is active.
        self.sync_sim_state(cx);
        if let Some(doc) = self.active_ready_doc_entity(cx) {
            let controller = self
                .sheet
                .as_ref()
                .map(|sheet| sheet.sim_controller.clone());
            if let Some(controller) = controller {
                controller.update(cx, |c, cx| c.schedule_erc(&doc, cx));
            }
        }
        self
    }

    /// Hands [`ActiveTheme`] to what stores a theme (UD13): the status bar, the readouts, the
    /// menus' checked entry and the active tab's sheet, which repaints once (D7). Hidden
    /// tabs' sheets wait for [`activate`](Self::activate). Each of these notifies only on a
    /// change, so calling this again does nothing.
    pub fn apply_theme(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let theme = theme::theme(cx);
        let choice = theme_choice(cx);
        sheet.state.update(cx, |state, cx| {
            if state.theme != choice {
                state.theme = choice;
                cx.notify();
            }
        });
        sheet
            .status_bar
            .update(cx, |bar, cx| bar.set_theme(theme, cx));
        sheet
            .readouts
            .update(cx, |readouts, cx| readouts.set_theme(theme, cx));
        if let Some(scope) = &sheet.scope_view {
            scope.update(cx, |scope, cx| scope.set_theme(theme, cx));
        }
        if let Some(canvas) = &sheet.canvas {
            theme::theme_sheet(canvas, cx);
        }
    }

    /// Propagates validated [`WiringPrefs`], render flags, and simulator defaults from [`Prefs`]
    /// (`UD14`, `WD12`, `SQ6`, `SK2`, `K9`), without notifying `Workspace` or repainting
    /// `SheetView` when unrelated fields change (`UINV2`, `UB3`).
    fn apply_prefs(&mut self, cx: &mut Context<Self>) {
        self.apply_wiring_prefs(cx);
        self.apply_render_prefs(cx);
        self.apply_simulator_prefs(cx);
        self.apply_picker_prefs(cx);
    }

    /// Shows or hides the part descriptions in the part dropdowns (U6.3); the picker notifies
    /// itself only when the flag changes.
    fn apply_picker_prefs(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let show = part_descriptions_pref(cx);
        let picker = sheet.toolbar.read(cx).picker().clone();
        picker.update(cx, |picker, cx| picker.set_show_descriptions(show, cx));
    }

    fn apply_wiring_prefs(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let prefs = validated_wiring_prefs(cx);
        let canvases: Vec<Entity<SheetCanvas>> = sheet
            .documents
            .iter()
            .map(|doc| doc.read(cx).canvas().clone())
            .collect();
        for canvas in canvases {
            sync_canvas_wiring_prefs(&canvas, prefs, cx);
        }
    }

    /// Stores the Visibility pane's request as the user-level layer preference, saves
    /// `prefs.ron`, and lets `apply_prefs` hand it to every `SheetCanvas` (UD14, UD22, UQ23). It
    /// is a preference, never a document edit (UINV16).
    fn set_layer_visibility(&mut self, layers: VisibilityPrefsFile, cx: &mut Context<Self>) {
        let mut prefs = cx.try_global::<Prefs>().cloned().unwrap_or_default();
        if prefs.visibility == layers {
            return;
        }
        prefs.visibility = layers;
        cx.set_global(prefs);
        crate::shell::schedule_prefs_save_app(cx.entity(), cx);
    }

    fn apply_render_prefs(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let render_prefs = validated_render_prefs(cx);
        let visibility = cx
            .try_global::<Prefs>()
            .map(|prefs| prefs.visibility)
            .unwrap_or_default();
        sheet.toolbox.update(cx, |toolbox, cx| {
            toolbox
                .visibility_pane()
                .update(cx, |pane, cx| pane.set_layers(visibility, cx))
        });
        let canvases: Vec<Entity<SheetCanvas>> = sheet
            .documents
            .iter()
            .map(|doc| doc.read(cx).canvas().clone())
            .collect();
        for canvas in canvases {
            sync_canvas_render_prefs(&canvas, render_prefs, cx);
        }
    }

    fn apply_simulator_prefs(&mut self, cx: &mut Context<Self>) {
        let (next_engine, next_options) = validated_simulator_prefs(cx);
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        let engine_changed = sheet.last_pref_engine != next_engine;
        sheet.last_pref_engine = next_engine;
        let controller = sheet.sim_controller.clone();
        controller.update(cx, |controller, cx| {
            if controller.solver_options() != next_options {
                controller.set_solver_options(next_options);
            }
            if engine_changed {
                controller.select_engine(next_engine, cx);
            }
        });
    }

    /// Shows the document name in the drawn and the window title (UD1), scans for leftover recovery
    /// files (`UD9`), and opens any pending CLI paths; `Shell` calls this once the window exists.
    pub fn show_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bind_window_subscriptions(window, cx);
        let entries = cx
            .try_global::<RecoveryDir>()
            .map(|dir| recovery::scan_recovery_dir(&dir.0))
            .unwrap_or_default();
        if !entries.is_empty() {
            if let Some(sheet) = &mut self.sheet {
                sheet.pending_recovery = entries.clone();
            }
            cx.emit(WorkspaceEvent::RecoveryOffer(entries));
        }
        let pending = self
            .sheet
            .as_mut()
            .map(|sheet| std::mem::take(&mut sheet.pending_paths))
            .unwrap_or_default();
        if pending.is_empty() {
            self.sync_active_ui(Some(window), cx);
        } else {
            self.open_paths(pending, window, cx);
        }
    }

    /// Draws the Toolbox's trees although the window is never shown, for one that is only
    /// rendered to an image, as the golden suites do. Call it before the first frame.
    pub fn draw_unseen(&mut self) {
        self.draws_unseen = true;
    }

    fn bind_window_subscriptions(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        if sheet.window_subscriptions_bound {
            return;
        }
        let unseen = self.draws_unseen;
        sheet.window_visible = unseen || window.is_visible();
        let workspace = cx.entity().downgrade();
        sheet._window_visibility =
            Some(window.observe_window_visibility(move |visibility, _, cx| {
                let _ = workspace.update(cx, |this, cx| {
                    let Some(sheet) = &mut this.sheet else {
                        return;
                    };
                    sheet.window_visible = unseen || visibility.is_visible();
                    if !sheet.window_visible {
                        sheet.tree_left_screen();
                    } else if sheet.tree_stale || sheet.agent_stale {
                        // The next frame feeds the tree and the Agent dock what they missed.
                        cx.notify();
                    }
                });
            }));
        let docs = sheet.documents.clone();
        sheet.doc_subscriptions = docs
            .iter()
            .map(|doc| {
                cx.subscribe_in(
                    doc,
                    window,
                    |this, emitter, event: &DocumentEvent, window, cx| {
                        this.on_document_event(emitter, event, Some(window), cx);
                    },
                )
            })
            .collect();
        sheet.tab_strip_subscription = Some(cx.subscribe_in(
            &sheet.tab_strip,
            window,
            |this, _, event: &TabStripEvent, window, cx| match *event {
                TabStripEvent::Activate(index) => this.activate(index, window, cx),
                TabStripEvent::Close(index) => this.close_tab(index, window, cx),
            },
        ));
        let (hierarchy, project) = {
            let toolbox = sheet.toolbox.read(cx);
            (
                toolbox.hierarchy_pane().clone(),
                toolbox.project_pane().clone(),
            )
        };
        sheet.project_subscriptions = [
            Some(cx.subscribe_in(
                &hierarchy,
                window,
                |this, _, event: &HierarchyEvent, window, cx| match *event {
                    HierarchyEvent::Activate(id) => this.activate_design_by_id(id, window, cx),
                    HierarchyEvent::SelectPart { design, part } => {
                        let active = this
                            .active_document()
                            .map(|document| document.entity_id().as_u64());
                        if active == Some(design) {
                            this.jump_to_part(part, cx);
                        }
                    }
                },
            )),
            Some(cx.subscribe_in(
                &project,
                window,
                |this, _, event: &ProjectEvent, window, cx| match event {
                    ProjectEvent::Activate(id) => this.activate_design_by_id(*id, window, cx),
                    ProjectEvent::Open(path) => {
                        this.open_paths(vec![path.to_path_buf()], window, cx)
                    }
                },
            )),
        ];
        let visibility = sheet.toolbox.read(cx).visibility_pane().clone();
        sheet.visibility_subscription = Some(cx.subscribe(
            &visibility,
            |this, _, event: &VisibilityEvent, cx| match *event {
                VisibilityEvent::Set(layers) => this.set_layer_visibility(layers, cx),
            },
        ));
        let window_handle = window.window_handle();
        let clock = sheet.recovery.input_clock();
        sheet.input_subscription = Some(cx.intercept_keystrokes(move |_, event_window, cx| {
            if event_window.window_handle() == window_handle {
                clock.set(Some(cx.background_executor().now()));
            }
        }));
        sheet.history_subscription = sheet
            .canvas
            .as_ref()
            .map(|canvas| SheetCanvas::subscribe_history(canvas, cx, Self::on_canvas_history));
        sheet.window_subscriptions_bound = true;
        self.follow_canvas_tool(cx);
    }

    /// Keeps the toolbar's active tool equal to the active canvas's (UD23): now, and whenever
    /// the canvas's gesture owner changes. A sync inside `render` would be too late, because
    /// the frame being drawn has already chosen which cached views to redraw.
    fn follow_canvas_tool(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        let overlay = sheet
            .canvas
            .as_ref()
            .and_then(|canvas| canvas.read(cx).overlay());
        sheet.tool_subscription =
            overlay.map(|overlay| cx.observe(&overlay, |this, _, cx| this.sync_toolbar_tool(cx)));
        self.sync_toolbar_tool(cx);
    }

    /// Notifies the toolbar only when the tool it shows flips. Placing a part or a label shows
    /// no tool: neither has a tool button.
    fn sync_toolbar_tool(&self, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let tool = sheet
            .canvas
            .as_ref()
            .and_then(|canvas| match canvas.read(cx).tool(cx) {
                Tool::Select | Tool::ZoomArea => Some(ToolbarTool::Select),
                Tool::Wire => Some(ToolbarTool::Wire),
                Tool::Label => Some(ToolbarTool::NetLabel),
                Tool::GlobalLabel => Some(ToolbarTool::GlobalLabel),
                Tool::Place(_) => None,
            });
        if sheet.toolbar.read(cx).tool() != tool {
            sheet
                .toolbar
                .update(cx, |toolbar, cx| toolbar.set_tool(tool, cx));
        }
    }

    /// Opens a new untitled document in a new tab and activates it (UD7, UK14).
    pub fn new_document(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Document>> {
        self.new_document_in(None, window, cx)
    }

    /// [`Self::new_document`] for a design started in the project `folder`, which Save As then
    /// offers (`UD26`).
    pub fn new_document_in(
        &mut self,
        folder: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Document>> {
        let Some(sheet) = &mut self.sheet else {
            return None;
        };
        let state = *sheet.state.read(cx);
        if !actions::action_spec("file.new").is_some_and(|spec| (spec.enabled)(&state)) {
            return None;
        }
        let n = sheet.next_untitled;
        sheet.next_untitled = n.saturating_add(1);
        let theme = theme::theme(cx);
        let doc = cx.new(|cx| {
            let mut doc = Document::untitled(n, theme, cx);
            doc.set_save_folder(folder);
            doc
        });
        self.add_document(doc.clone(), window, cx);
        Some(doc)
    }

    /// Wraps `doc` in a new tab and activates it.
    pub fn open_doc(
        &mut self,
        doc: Entity<Doc>,
        path: Option<PathBuf>,
        name: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Document>> {
        self.sheet.as_ref()?;
        let theme = theme::theme(cx);
        let document = cx.new(|cx| Document::from_doc(doc, path, name, theme, cx));
        self.add_document(document.clone(), window, cx);
        Some(document)
    }

    fn add_document(
        &mut self,
        document: Entity<Document>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_document_with_visibility(document, true, window, cx);
    }

    fn add_document_with_visibility(
        &mut self,
        document: Entity<Document>,
        show_workspace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bind_window_subscriptions(window, cx);
        let wiring_prefs = validated_wiring_prefs(cx);
        let render_prefs = validated_render_prefs(cx);
        let doc_canvas = document.read(cx).canvas().clone();
        sync_canvas_wiring_prefs(&doc_canvas, wiring_prefs, cx);
        sync_canvas_render_prefs(&doc_canvas, render_prefs, cx);
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        let sub = cx.subscribe_in(
            &document,
            window,
            |this, emitter, event: &DocumentEvent, window, cx| {
                this.on_document_event(emitter, event, Some(window), cx);
            },
        );
        let track = sheet.selection_live(cx);
        document.update(cx, |document, cx| {
            document.set_track_selection_target(track, cx)
        });
        sheet.documents.push(document);
        sheet.doc_subscriptions.push(sub);
        let index = sheet.documents.len() - 1;
        if show_workspace {
            cx.emit(WorkspaceEvent::ShowWorkspace);
            self.activate(index, window, cx);
        } else {
            self.apply_active_index(Some(index), window, cx);
        }
    }

    /// Activates tab `index`, preserving each document's canvas, camera, selection, tool state
    /// and undo history (UD4, UINV8).
    pub fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.bind_window_subscriptions(window, cx);
        let Some(sheet) = &self.sheet else {
            return;
        };
        if index >= sheet.documents.len() {
            return;
        }
        cx.emit(WorkspaceEvent::ShowWorkspace);
        if sheet.active == Some(index) {
            return;
        }
        self.apply_active_index(Some(index), window, cx);
    }

    /// Activates the open design whose document entity has `id`, through [`Self::activate`],
    /// the tab strip's path (UD22). A design closed since the Project view was built is ignored.
    fn activate_design_by_id(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.sheet.as_ref().and_then(|sheet| {
            sheet
                .documents
                .iter()
                .position(|document| document.entity_id().as_u64() == id)
        });
        if let Some(index) = index {
            self.activate(index, window, cx);
        }
    }

    fn apply_active_index(
        &mut self,
        next_active: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bind_window_subscriptions(window, cx);
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        let old_canvas = sheet.canvas.clone();
        let workspace_focus = sheet.focus_handle.clone();
        // The outgoing design's Inspector fields leave the window with it. Focus on one would be
        // lost with them, and every shortcut too, so it goes to the incoming sheet (UINV12).
        let inspector_focused = sheet.inspector.read(cx).holds_focus(window, cx);
        sheet.active = next_active;

        let new_canvas = next_active.and_then(|index| {
            let doc = sheet.documents.get(index)?.read(cx);
            (doc.state() != DocState::Loading).then(|| doc.canvas().clone())
        });
        if old_canvas != new_canvas {
            if let Some(canvas) = &old_canvas {
                canvas.update(cx, |canvas, cx| canvas.end_pointer_input(window, cx));
            }
            if let Some(canvas) = &new_canvas {
                canvas.update(cx, |canvas, cx| canvas.mount_overlay(cx));
            }
            sheet.history_subscription = new_canvas
                .as_ref()
                .map(|canvas| SheetCanvas::subscribe_history(canvas, cx, Self::on_canvas_history));
        }
        // UD13: a tab hidden during a theme switch gets the theme now.
        if let Some(canvas) = &new_canvas {
            theme::theme_sheet(canvas, cx);
        }
        let on_workspace = sheet.state.read(cx).screen == ScreenKind::Workspace;
        sheet.canvas = new_canvas.clone();
        let should_focus = on_workspace
            && (old_canvas
                .as_ref()
                .is_some_and(|old| old.read(cx).focus_handle().contains_focused(window, cx))
                || workspace_focus.is_focused(window)
                || inspector_focused
                || window.focused(cx).is_none());

        // U1.8: the status views follow the incoming canvas instead of being rebuilt
        // (StatusBar resets message/hint; Readouts replaces its status subscription).
        sheet.status_bar.update(cx, |bar, cx| bar.follow(cx));
        // S3.1: switching tabs replaces the live document for sim purposes.
        {
            let controller = sheet.sim_controller.clone();
            let doc_entity = sheet
                .active
                .and_then(|index| sheet.documents.get(index))
                .and_then(|doc| {
                    let d = doc.read(cx);
                    (d.state() != DocState::Loading).then(|| d.doc().clone())
                });
            if let Some(doc_entity) = doc_entity {
                controller.update(cx, |c, cx| c.note_live_doc(&doc_entity, cx));
            } else {
                controller.update(cx, |c, cx| c.clear_live_doc(cx));
            }
        }
        if let Some(new_canvas) = &new_canvas {
            sheet
                .readouts
                .update(cx, |readouts, cx| readouts.follow(new_canvas, cx));
            let focus = new_canvas.read(cx).focus_handle().clone();
            tab_order::configure_sheet_focus(&focus);
            if on_workspace {
                if let Some(router) = KeyTargetRouter::for_window(window, cx) {
                    let weak = new_canvas.downgrade();
                    router.update(cx, |router, _| {
                        router.set_sheet_cancel(move |window, cx| {
                            let _ = weak.update(cx, |canvas, cx| canvas.cancel(window, cx));
                        });
                        router.set_sheet_focus(&focus);
                    });
                }
                if should_focus {
                    window.focus(&focus, cx);
                }
            }
        } else if on_workspace {
            if let Some(router) = KeyTargetRouter::for_window(window, cx) {
                router.update(cx, |router, _| {
                    router.set_sheet_cancel(|_, _| {});
                    router.set_sheet_focus(&workspace_focus);
                });
            }
            if should_focus {
                window.focus(&workspace_focus, cx);
            }
        }
        self.follow_canvas_tool(cx);
        self.sync_active_ui(Some(window), cx);
        cx.notify();
    }

    /// Prompts for one or more `.omnia` files and opens them in background tasks (`UD7`, `UG4`).
    pub fn open_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let state = *sheet.state.read(cx);
        if !actions::action_spec("file.open").is_some_and(|spec| (spec.enabled)(&state)) {
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Open Schematic".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update_in(cx, |ws, window, cx| match result {
                Ok(Some(paths)) => ws.open_paths(paths, window, cx),
                Ok(None) => {}
                Err(err) => {
                    ws.surface_file_error(
                        FileErrorReport::for_picker(FileError::PickerUnavailable(err.to_string())),
                        None,
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    /// Opens `paths` through the loading-tab background pipeline (`UD7`, `D8`, `PD8`).
    ///
    /// Already-open paths activate their existing tab (`UTC-open-twice`). Non-`.omnia` files are
    /// rejected without opening tabs (`UTC-open-drop`, `UG4`).
    pub fn open_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_paths_inner(paths, false, true, window, cx);
    }

    /// Opens any startup CLI paths in the background without leaving Home (`--home paths...`).
    pub(crate) fn open_pending_paths_in_background(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pending = self
            .sheet
            .as_mut()
            .map(|sheet| std::mem::take(&mut sheet.pending_paths))
            .unwrap_or_default();
        if !pending.is_empty() {
            self.open_paths_inner(pending, false, false, window, cx);
        }
    }

    /// Opens a recent-file `path`; if missing on disk, the surfaced error offers
    /// [`ErrorAction::RemoveFromRecent`] (`UTC-open-bad`, `UD7`).
    pub fn open_recent_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_paths_inner(vec![path], true, true, window, cx);
    }

    /// Opens entry `index` from [`RecentFiles`] (`OpenRecent`).
    pub fn open_recent_index(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let state = *sheet.state.read(cx);
        if !actions::open_recent_enabled(&state) {
            return;
        }
        let path = cx
            .try_global::<RecentFiles>()
            .and_then(|recent| recent.entries().get(index))
            .map(|entry| entry.path.clone());
        if let Some(path) = path {
            self.open_recent_path(path, window, cx);
        }
    }

    fn handle_drop(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        self.open_paths_inner(paths.to_vec(), false, true, window, cx);
    }

    fn open_paths_inner(
        &mut self,
        paths: Vec<PathBuf>,
        from_recent: bool,
        show_workspace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bind_window_subscriptions(window, cx);
        if self.sheet.is_none() {
            return;
        }
        let on_home = self
            .sheet
            .as_ref()
            .is_some_and(|sheet| sheet.state.read(cx).screen == ScreenKind::Home);
        let theme = theme::theme(cx);
        let mut rejected = Vec::new();
        for raw_path in paths {
            if !files::has_omnia_extension(&raw_path) {
                rejected.push(raw_path);
                continue;
            }
            let path = files::absolutize_path(raw_path);
            let existing = self.sheet.as_ref().and_then(|sheet| {
                sheet.documents.iter().position(|doc| {
                    doc.read(cx)
                        .path()
                        .is_some_and(|open| files::paths_match(open, &path))
                })
            });
            if let Some(idx) = existing {
                if show_workspace {
                    self.activate(idx, window, cx);
                } else {
                    self.apply_active_index(Some(idx), window, cx);
                }
                continue;
            }
            // On Home, report a missing file directly without adding a loading tab or
            // switching/flashing to the workspace (even when other tabs are open). Only a
            // recent file offers to leave Recent.
            if on_home && !path.is_file() {
                self.surface_file_error(
                    FileErrorReport::for_open(
                        &path,
                        FileError::Read {
                            kind: std::io::ErrorKind::NotFound,
                            message: "No such file or directory".to_owned(),
                        },
                        from_recent,
                    ),
                    None,
                    cx,
                );
                continue;
            }

            let library = self.sheet.as_ref().expect("checked above").library.clone();
            let placeholder = cx.new(|cx| Document::loading(path.clone(), theme, cx));
            self.add_document_with_visibility(placeholder.clone(), show_workspace, window, cx);

            let load_path = path.clone();
            cx.spawn_in(window, async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        files::load_doc(&load_path, &library).map(|doc| {
                            let prepared = PreparedTextCache::prepare(&doc);
                            (Box::new(doc), Box::new(prepared))
                        })
                    })
                    .await;
                let _ = this.update_in(cx, |ws, window, cx| {
                    ws.finish_open_result(&placeholder, path, from_recent, result, window, cx);
                });
            })
            .detach();
        }
        if !rejected.is_empty() {
            self.surface_file_error(FileErrorReport::for_rejected_drop(rejected), None, cx);
        }
    }

    fn finish_open_result(
        &mut self,
        doc_handle: &Entity<Document>,
        path: PathBuf,
        from_recent: bool,
        result: Result<(Box<Doc>, Box<PreparedTextCache>), FileError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(idx) = self
            .sheet
            .as_ref()
            .and_then(|sheet| sheet.documents.iter().position(|d| d == doc_handle))
        else {
            // Loading tab was closed before the background task finished.
            return;
        };

        match result {
            Ok((loaded_doc, prepared_text)) => {
                let camera = cx
                    .try_global::<RecentFiles>()
                    .and_then(|recent| find_recent_entry(recent, &path))
                    .and_then(|entry| entry.camera(Bounds::default()).ok())
                    .unwrap_or_else(|| Camera::new(Pt::ZERO, 1.0, Bounds::default()));
                let theme = theme::theme(cx);
                let doc_entity = cx.new(|_| *loaded_doc);
                doc_handle.update(cx, |doc, cx| {
                    doc.finish_loading_prepared(
                        LoadedDoc {
                            doc: doc_entity,
                            path,
                            camera,
                            theme,
                            prepared_text: Some(*prepared_text),
                        },
                        cx,
                    );
                });
                let wiring_prefs = validated_wiring_prefs(cx);
                let render_prefs = validated_render_prefs(cx);
                let loaded_canvas = doc_handle.read(cx).canvas().clone();
                sync_canvas_wiring_prefs(&loaded_canvas, wiring_prefs, cx);
                sync_canvas_render_prefs(&loaded_canvas, render_prefs, cx);
                let is_active = self
                    .sheet
                    .as_ref()
                    .is_some_and(|sheet| sheet.active == Some(idx));
                if is_active {
                    self.apply_active_index(Some(idx), window, cx);
                } else {
                    self.sync_active_ui(Some(window), cx);
                }
                self.record_recent_for_doc(doc_handle, None, cx);
            }
            Err(err) => {
                let offer_remove_recent = from_recent
                    || cx
                        .try_global::<RecentFiles>()
                        .is_some_and(|recent| find_recent_entry(recent, &path).is_some());
                doc_handle.update(cx, |doc, cx| doc.fail_loading(err.clone(), cx));
                self.remove_document_at(idx, window, cx);
                self.surface_file_error(
                    FileErrorReport::for_open(&path, err, offer_remove_recent),
                    None,
                    cx,
                );
            }
        }
    }

    /// Saves the active document (`Ctrl+S`), routing untitled documents to Save As (`UD7`).
    pub fn save_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let state = *sheet.state.read(cx);
        if !actions::action_spec("file.save").is_some_and(|spec| (spec.enabled)(&state)) {
            return;
        }
        let Some(doc_handle) = self.active_document().cloned() else {
            return;
        };
        if doc_handle.read(cx).state() != DocState::Ready {
            return;
        }
        if let Some(path) = doc_handle.read(cx).path().map(Path::to_path_buf) {
            self.write_document_to_path(doc_handle, path, false, window, cx);
        } else {
            self.save_as_document(doc_handle, window, cx);
        }
    }

    /// Prompts for a destination path and saves the active document (`Ctrl+Shift+S`, `UD7`).
    pub fn save_active_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let state = *sheet.state.read(cx);
        if !actions::action_spec("file.save_as").is_some_and(|spec| (spec.enabled)(&state)) {
            return;
        }
        let Some(doc_handle) = self.active_document().cloned() else {
            return;
        };
        if doc_handle.read(cx).state() != DocState::Ready {
            return;
        }
        self.save_as_document(doc_handle, window, cx);
    }

    fn save_as_document(
        &mut self,
        doc_handle: Entity<Document>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if doc_handle.read(cx).state() != DocState::Ready {
            return;
        }
        let (directory, suggested_name) = {
            let doc = doc_handle.read(cx);
            match doc.path() {
                Some(path) => (
                    path.parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| {
                            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
                        }),
                    path.file_name().map(|n| n.to_string_lossy().into_owned()),
                ),
                None => (
                    doc.save_folder().map_or_else(
                        || std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                        Path::to_path_buf,
                    ),
                    Some(format!("{}.{}", doc.name(), files::OMNIA_EXTENSION)),
                ),
            }
        };
        let rx = cx.prompt_for_new_path(&directory, suggested_name.as_deref());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update_in(cx, |ws, window, cx| match result {
                Ok(Some(chosen)) => {
                    let target = files::ensure_extension(files::absolutize_path(chosen));
                    ws.save_as_chosen(doc_handle, target, window, cx);
                }
                Ok(None) => {
                    ws.cancel_pending_close_flow_for(&doc_handle);
                }
                Err(err) => {
                    ws.cancel_pending_close_flow_for(&doc_handle);
                    ws.surface_file_error(
                        FileErrorReport::for_picker(FileError::PickerUnavailable(err.to_string())),
                        None,
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    fn is_path_open_elsewhere(
        &self,
        doc_handle: &Entity<Document>,
        target: &Path,
        cx: &App,
    ) -> bool {
        let Some(sheet) = &self.sheet else {
            return false;
        };
        sheet.documents.iter().any(|other| {
            other != doc_handle
                && other
                    .read(cx)
                    .path()
                    .is_some_and(|p| files::paths_match(p, target))
        })
    }

    fn save_as_chosen(
        &mut self,
        doc_handle: Entity<Document>,
        target: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        if !sheet.documents.iter().any(|d| d == &doc_handle)
            || doc_handle.read(cx).state() != DocState::Ready
        {
            self.cancel_pending_close_flow_for(&doc_handle);
            return;
        }
        if self.is_path_open_elsewhere(&doc_handle, &target, cx) {
            self.cancel_pending_close_flow_for(&doc_handle);
            self.surface_file_error(
                FileErrorReport::for_save(&target, FileError::AlreadyOpen(target.clone())),
                Some(doc_handle),
                cx,
            );
            return;
        }
        self.write_document_to_path(doc_handle, target, true, window, cx);
    }

    fn write_document_to_path(
        &mut self,
        doc_handle: Entity<Document>,
        target: PathBuf,
        update_path: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        if !sheet.documents.iter().any(|d| d == &doc_handle)
            || doc_handle.read(cx).state() != DocState::Ready
        {
            self.cancel_pending_close_flow_for(&doc_handle);
            return;
        }
        // Commit any valid pending inspector drafts for this document before serializing so
        // Save (Ctrl+S, Save As, or Save in an unsaved-changes prompt) writes them to disk.
        let inspector = sheet.inspector.clone();
        inspector.update(cx, |inspector, cx| {
            inspector.flush_valid_drafts_for(doc_handle.entity_id(), Some(window), cx);
        });
        let serialized = {
            let doc_entity = doc_handle.read(cx).doc().clone();
            let doc_ref = doc_entity.read(cx);
            files::serialize_doc(doc_ref).map(|(bytes, cursor)| {
                let saved_parts = u32::try_from(doc_ref.part_count()).unwrap_or(u32::MAX);
                let saved_preview = PreviewSummary::from_doc(doc_ref);
                (bytes, cursor, saved_parts, saved_preview)
            })
        };
        let (bytes, cursor, saved_parts, saved_preview) = match serialized {
            Ok(tuple) => tuple,
            Err(err) => {
                self.cancel_pending_close_flow_for(&doc_handle);
                doc_handle.update(cx, |doc, cx| doc.fail_saving(err.clone(), cx));
                self.surface_file_error(
                    FileErrorReport::for_save(&target, err),
                    Some(doc_handle),
                    cx,
                );
                return;
            }
        };
        doc_handle.update(cx, |doc, cx| doc.set_state(DocState::Saving, cx));

        let write_target = target.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { files::save_bytes(&write_target, &bytes) })
                .await;
            let _ = this.update_in(cx, |ws, window, cx| {
                ws.finish_save_result(
                    &doc_handle,
                    SaveOutcome {
                        target,
                        update_path,
                        cursor,
                        saved_parts,
                        saved_preview,
                        result,
                    },
                    window,
                    cx,
                );
            });
        })
        .detach();
    }

    fn finish_save_result(
        &mut self,
        doc_handle: &Entity<Document>,
        outcome: SaveOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let SaveOutcome {
            target,
            update_path,
            cursor,
            saved_parts,
            saved_preview,
            result,
        } = outcome;
        let is_open = sheet.documents.iter().any(|d| d == doc_handle);
        match result {
            Ok(()) => {
                if !is_open {
                    self.cancel_pending_close_flow_for(doc_handle);
                    return;
                }
                doc_handle.update(cx, |doc, cx| {
                    if update_path {
                        doc.set_path(target.clone(), cx);
                    }
                    doc.mark_saved_at(cursor, cx);
                });
                if let Some(sheet) = &mut self.sheet {
                    let docs = sheet.documents.clone();
                    sheet.recovery.on_doc_saved(doc_handle, &docs, cx);
                }
                self.sync_active_ui(Some(window), cx);
                self.record_recent_for_doc(doc_handle, Some((saved_parts, saved_preview)), cx);
                let file_name = files::display_file_name(&target);
                if let Some(sheet) = &self.sheet {
                    sheet.status_bar.update(cx, |bar, cx| {
                        bar.show_message(format!("Saved {file_name}"), cx);
                    });
                }
                let targets_this_doc = self
                    .sheet
                    .as_ref()
                    .and_then(|sheet| sheet.pending_close_flow.as_ref())
                    .is_some_and(|flow| flow.targets(doc_handle));
                if !targets_this_doc {
                    return;
                }
                let flow = self
                    .sheet
                    .as_mut()
                    .and_then(|sheet| sheet.pending_close_flow.take());
                match flow {
                    Some(PendingCloseFlow::CloseTabAfterSave(_))
                        if !self.document_has_unsaved_changes(doc_handle, cx) =>
                    {
                        self.force_close_document(doc_handle, window, cx);
                    }
                    Some(PendingCloseFlow::QuitAfterSaveAll { queue, .. })
                        if !self.document_has_unsaved_changes(doc_handle, cx) =>
                    {
                        if let Some(sheet) = &mut self.sheet {
                            sheet.pending_close_flow = Some(PendingCloseFlow::QuitAfterSaveAll {
                                current_doc: None,
                                queue,
                            });
                        }
                        self.advance_save_all(window, cx);
                    }
                    _ => {}
                }
            }
            Err(err) => {
                self.cancel_pending_close_flow_for(doc_handle);
                if is_open {
                    doc_handle.update(cx, |doc, cx| doc.fail_saving(err.clone(), cx));
                }
                self.surface_file_error(
                    FileErrorReport::for_save(&target, err),
                    is_open.then(|| doc_handle.clone()),
                    cx,
                );
            }
        }
    }

    /// Closes the active tab (`Ctrl+W`, File > Close Tab). Dirty documents are never discarded
    /// silently (`UINV7`).
    pub fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let state = *sheet.state.read(cx);
        if !actions::action_spec("file.close_tab").is_some_and(|spec| (spec.enabled)(&state)) {
            return;
        }
        if let Some(active) = sheet.active {
            self.close_tab(active, window, cx);
        }
    }

    /// Closes tab `index` if clean or loading; otherwise records a dirty-close hook for `U2.4`
    /// without discarding edits (`UINV7`).
    pub fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc_handle) = self
            .sheet
            .as_ref()
            .and_then(|sheet| sheet.documents.get(index))
            .cloned()
        else {
            return;
        };
        let dirty = self.document_has_unsaved_changes(&doc_handle, cx);
        if dirty {
            if let Some(sheet) = &mut self.sheet {
                sheet.pending_close_dirty = Some(doc_handle.clone());
                sheet
                    .inspector
                    .update(cx, |inspector, _| inspector.set_defer_blur_commit(true));
            }
            cx.emit(WorkspaceEvent::CloseDirty(doc_handle));
            return;
        }
        self.remove_document_at(index, window, cx);
    }

    /// Closes `doc_handle` unconditionally (called by `U2.4`'s unsaved-changes dialog on Don't
    /// Save or after Save).
    pub fn force_close_document(
        &mut self,
        doc_handle: &Entity<Document>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cleared_dirty = if let Some(sheet) = &mut self.sheet
            && sheet.pending_close_dirty.as_ref() == Some(doc_handle)
        {
            sheet.pending_close_dirty = None;
            let defer = sheet.pending_quit;
            sheet
                .inspector
                .update(cx, |inspector, _| inspector.set_defer_blur_commit(defer));
            true
        } else {
            false
        };
        if cleared_dirty {
            cx.emit(WorkspaceEvent::CloseDirtyCleared);
        }
        if let Some(index) = self
            .sheet
            .as_ref()
            .and_then(|sheet| sheet.documents.iter().position(|d| d == doc_handle))
        {
            self.remove_document_at(index, window, cx);
        }
    }

    fn remove_document_at(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let doc_handle = {
            let Some(sheet) = &self.sheet else {
                return;
            };
            let Some(doc) = sheet.documents.get(index).cloned() else {
                return;
            };
            doc
        };
        self.update_recent_camera_if_present(&doc_handle, cx);

        let next_active = {
            let Some(sheet) = &mut self.sheet else {
                return;
            };
            // Releasing the document drops its Inspector fields. Focus on one of them waits on the
            // workspace, from where `apply_active_index` hands it to the next sheet (UINV12).
            if sheet.active == Some(index) && sheet.inspector.read(cx).holds_focus(window, cx) {
                window.focus(&sheet.focus_handle, cx);
            }
            sheet.documents.remove(index);
            let _ = sheet.doc_subscriptions.remove(index);
            sheet.inspector.update(cx, |inspector, _| {
                inspector.release_document(doc_handle.entity_id());
            });
            let docs = sheet.documents.clone();
            sheet
                .recovery
                .on_doc_removed(doc_handle.entity_id(), &docs, cx);
            if sheet.documents.is_empty() {
                None
            } else {
                match sheet.active {
                    Some(active) if active == index => Some(index.min(sheet.documents.len() - 1)),
                    Some(active) if index < active => Some(active - 1),
                    other => other,
                }
            }
        };
        let was_active_removed = self
            .sheet
            .as_ref()
            .is_some_and(|sheet| sheet.active == Some(index) || sheet.documents.is_empty());
        if was_active_removed {
            self.apply_active_index(next_active, window, cx);
        } else {
            if let Some(sheet) = &mut self.sheet {
                sheet.active = next_active;
            }
            self.sync_active_ui(Some(window), cx);
            cx.notify();
        }
        self.refresh_agent_panel(cx);
        if self
            .sheet
            .as_ref()
            .is_some_and(|sheet| sheet.documents.is_empty())
        {
            cx.emit(WorkspaceEvent::ShowHome);
        }
    }

    fn surface_file_error(
        &mut self,
        report: FileErrorReport,
        retry_doc: Option<Entity<Document>>,
        cx: &mut Context<Self>,
    ) {
        if let Some(sheet) = &mut self.sheet {
            let id = sheet.next_error_id;
            sheet.next_error_id = sheet.next_error_id.wrapping_add(1).max(1);
            sheet.pending_errors.push_back(PendingError {
                id,
                report: report.clone(),
                retry_doc,
            });
        }
        cx.emit(WorkspaceEvent::FileError(report));
    }

    /// Front pending file error together with its queue id (`U2.4`).
    pub fn front_file_error(&self) -> Option<(u64, &FileErrorReport)> {
        self.sheet
            .as_ref()
            .and_then(|sheet| sheet.pending_errors.front().map(|e| (e.id, &e.report)))
    }

    /// Most recent surfaced file error (hook for `U2.4` and headless tests).
    pub fn last_file_error(&self) -> Option<&FileErrorReport> {
        self.front_file_error().map(|(_, report)| report)
    }

    /// Clears the surfaced file error and emits [`WorkspaceEvent::FileErrorDismissed`].
    pub fn dismiss_file_error(&mut self, cx: &mut Context<Self>) {
        if let Some(pending) = self
            .sheet
            .as_mut()
            .and_then(|sheet| sheet.pending_errors.pop_front())
        {
            cx.emit(WorkspaceEvent::FileErrorDismissed(pending.id));
        }
    }

    /// Handles a user response to the surfaced file error (`Retry`, `SaveAs`, `RemoveFromRecent`,
    /// `Cancel`).
    pub fn resolve_file_error(
        &mut self,
        action: ErrorAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self
            .sheet
            .as_mut()
            .and_then(|sheet| sheet.pending_errors.pop_front())
        else {
            return;
        };
        cx.emit(WorkspaceEvent::FileErrorDismissed(pending.id));
        match action {
            ErrorAction::Cancel => {}
            ErrorAction::RemoveFromRecent => {
                if let Some(path) = pending.report.path {
                    self.remove_from_recent(&path, cx);
                }
            }
            ErrorAction::Retry => {
                if let (Some(doc), Some(path)) = (pending.retry_doc, pending.report.path) {
                    let update_path = doc
                        .read(cx)
                        .path()
                        .is_none_or(|existing| !files::paths_match(existing, &path));
                    if update_path {
                        self.save_as_chosen(doc, path, window, cx);
                    } else if self.is_path_open_elsewhere(&doc, &path, cx) {
                        self.surface_file_error(
                            FileErrorReport::for_save(&path, FileError::AlreadyOpen(path.clone())),
                            Some(doc),
                            cx,
                        );
                    } else {
                        self.write_document_to_path(doc, path, false, window, cx);
                    }
                }
            }
            ErrorAction::SaveAs => {
                if let Some(doc) = pending.retry_doc {
                    self.save_as_document(doc, window, cx);
                }
            }
        }
    }

    /// Dirty document awaiting an unsaved-changes dialog decision (`U2.4`).
    pub fn pending_close_dirty(&self) -> Option<&Entity<Document>> {
        self.sheet
            .as_ref()
            .and_then(|sheet| sheet.pending_close_dirty.as_ref())
    }

    /// Clears the pending dirty-close state (for example on dialog Cancel).
    pub fn clear_pending_close_dirty(&mut self) {
        if let Some(sheet) = &mut self.sheet {
            sheet.pending_close_dirty = None;
        }
    }

    /// Whether `doc` has committed unsaved edits or a valid pending inspector draft (`UINV7`).
    fn document_has_unsaved_changes(&self, doc: &Entity<Document>, cx: &App) -> bool {
        let d = doc.read(cx);
        if d.state() == DocState::Loading {
            return false;
        }
        if d.is_modified(cx) {
            return true;
        }
        self.sheet.as_ref().is_some_and(|sheet| {
            sheet
                .inspector
                .read(cx)
                .has_pending_valid_draft(doc.entity_id(), cx)
        })
    }

    /// All open documents with unsaved changes, including valid pending inspector drafts (`UD7`, `UINV7`).
    pub fn dirty_documents(&self, cx: &App) -> Vec<Entity<Document>> {
        self.sheet.as_ref().map_or_else(Vec::new, |sheet| {
            sheet
                .documents
                .iter()
                .filter(|doc| self.document_has_unsaved_changes(doc, cx))
                .cloned()
                .collect()
        })
    }

    /// Converts document handles into display items for [`UnsavedDialog`](crate::dialogs::UnsavedDialog).
    pub fn unsaved_items(&self, docs: &[Entity<Document>], cx: &App) -> Vec<UnsavedItem> {
        docs.iter()
            .map(|doc| {
                let d = doc.read(cx);
                UnsavedItem {
                    name: d.name().clone(),
                    path: d.path().map(Path::to_path_buf),
                }
            })
            .collect()
    }

    /// Whether a multi-document quit prompt is currently pending.
    pub fn pending_quit(&self) -> bool {
        self.sheet.as_ref().is_some_and(|sheet| sheet.pending_quit)
    }

    /// Clears the pending quit prompt flag.
    pub fn clear_pending_quit(&mut self) {
        if let Some(sheet) = &mut self.sheet {
            sheet.pending_quit = false;
        }
    }

    /// Starts the `UD7` quit flow: closes immediately when clean, or asks via
    /// [`WorkspaceEvent::QuitDirty`] when any document is modified.
    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dirty = self.dirty_documents(cx);
        if dirty.is_empty() {
            self.finish_quit(window, cx);
        } else {
            self.prompt_quit_dirty(&dirty, cx);
        }
    }

    /// Emits [`WorkspaceEvent::QuitDirty`] for `dirty` documents (`UD7`, `on_window_should_close`).
    pub fn prompt_quit_dirty(&mut self, dirty: &[Entity<Document>], cx: &mut Context<Self>) {
        let items = self.unsaved_items(dirty, cx);
        if let Some(sheet) = &mut self.sheet {
            sheet.pending_quit = true;
            sheet
                .inspector
                .update(cx, |inspector, _| inspector.set_defer_blur_commit(true));
        }
        cx.emit(WorkspaceEvent::QuitDirty(items));
    }

    /// Resolves a single-tab dirty-close prompt (`UD7`, `UTC-close-dirty`).
    pub fn resolve_close_dirty(
        &mut self,
        choice: UnsavedChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc_handle) = self
            .sheet
            .as_mut()
            .and_then(|sheet| sheet.pending_close_dirty.take())
        else {
            return;
        };
        let defer = self.sheet.as_ref().is_some_and(|sheet| sheet.pending_quit);
        match choice {
            UnsavedChoice::Cancel => {
                self.cancel_pending_close_flow_for(&doc_handle);
                if let Some(sheet) = &self.sheet {
                    sheet
                        .inspector
                        .update(cx, |inspector, _| inspector.set_defer_blur_commit(defer));
                }
            }
            UnsavedChoice::DontSave => {
                self.cancel_pending_close_flow_for(&doc_handle);
                self.force_close_document(&doc_handle, window, cx);
                if let Some(sheet) = &self.sheet {
                    sheet
                        .inspector
                        .update(cx, |inspector, _| inspector.set_defer_blur_commit(defer));
                }
            }
            UnsavedChoice::Save => {
                if let Some(sheet) = &self.sheet {
                    sheet
                        .inspector
                        .update(cx, |inspector, _| inspector.set_defer_blur_commit(defer));
                }
                let state = self.sheet.as_ref().and_then(|sheet| {
                    sheet
                        .documents
                        .iter()
                        .any(|d| d == &doc_handle)
                        .then(|| doc_handle.read(cx).state())
                });
                match state {
                    Some(DocState::Ready) => {
                        if let Some(sheet) = &mut self.sheet {
                            sheet.pending_close_flow =
                                Some(PendingCloseFlow::CloseTabAfterSave(doc_handle.clone()));
                        }
                        self.save_document_for_close(doc_handle, window, cx);
                    }
                    Some(DocState::Saving) => {
                        if let Some(sheet) = &mut self.sheet {
                            sheet.pending_close_flow =
                                Some(PendingCloseFlow::CloseTabAfterSave(doc_handle));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Resolves a multi-document quit prompt (`UD7`, `UTC-quit-dirty`, `UTC-close-window`).
    pub fn resolve_quit(
        &mut self,
        choice: UnsavedChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_pending_quit();
        let defer = self
            .sheet
            .as_ref()
            .is_some_and(|sheet| sheet.pending_close_dirty.is_some());
        match choice {
            UnsavedChoice::Cancel => {
                self.cancel_pending_close_flow();
                if let Some(sheet) = &self.sheet {
                    sheet
                        .inspector
                        .update(cx, |inspector, _| inspector.set_defer_blur_commit(defer));
                }
            }
            UnsavedChoice::DontSave => {
                self.cancel_pending_close_flow();
                self.finish_quit(window, cx);
                if let Some(sheet) = &self.sheet {
                    sheet
                        .inspector
                        .update(cx, |inspector, _| inspector.set_defer_blur_commit(defer));
                }
            }
            UnsavedChoice::Save => {
                if let Some(sheet) = &self.sheet {
                    sheet
                        .inspector
                        .update(cx, |inspector, _| inspector.set_defer_blur_commit(defer));
                }
                let dirty = self.dirty_documents(cx);
                if dirty.is_empty() {
                    self.finish_quit(window, cx);
                    return;
                }
                // Save titled modified documents before untitled ones so cancelling an
                // untitled Save As picker leaves titled edits safely written (UTC-quit-dirty).
                let mut queue = VecDeque::with_capacity(dirty.len());
                for doc in &dirty {
                    if !doc.read(cx).is_untitled() {
                        queue.push_back(doc.clone());
                    }
                }
                for doc in dirty {
                    if doc.read(cx).is_untitled() {
                        queue.push_back(doc);
                    }
                }
                if let Some(sheet) = &mut self.sheet {
                    sheet.pending_close_flow = Some(PendingCloseFlow::QuitAfterSaveAll {
                        current_doc: None,
                        queue,
                    });
                }
                self.advance_save_all(window, cx);
            }
        }
    }

    fn cancel_pending_close_flow(&mut self) {
        if let Some(sheet) = &mut self.sheet {
            sheet.pending_close_flow = None;
        }
    }

    fn cancel_pending_close_flow_for(&mut self, doc_handle: &Entity<Document>) {
        if let Some(sheet) = &mut self.sheet
            && sheet
                .pending_close_flow
                .as_ref()
                .is_some_and(|flow| flow.targets(doc_handle))
        {
            sheet.pending_close_flow = None;
        }
    }

    fn save_document_for_close(
        &mut self,
        doc_handle: Entity<Document>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(path) = doc_handle.read(cx).path().map(Path::to_path_buf) {
            self.write_document_to_path(doc_handle, path, false, window, cx);
        } else {
            if let Some(index) = self
                .sheet
                .as_ref()
                .and_then(|sheet| sheet.documents.iter().position(|d| d == &doc_handle))
            {
                self.activate(index, window, cx);
            }
            self.save_as_document(doc_handle, window, cx);
        }
    }

    fn advance_save_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        loop {
            let next = match self
                .sheet
                .as_mut()
                .and_then(|sheet| sheet.pending_close_flow.as_mut())
            {
                Some(PendingCloseFlow::QuitAfterSaveAll { current_doc, queue }) => {
                    *current_doc = None;
                    queue.pop_front()
                }
                _ => return,
            };
            let Some(doc_handle) = next else {
                self.cancel_pending_close_flow();
                if self.dirty_documents(cx).is_empty() {
                    self.finish_quit(window, cx);
                }
                return;
            };
            let doc_state = self.sheet.as_ref().and_then(|sheet| {
                (sheet.documents.iter().any(|d| d == &doc_handle)
                    && self.document_has_unsaved_changes(&doc_handle, cx))
                .then(|| doc_handle.read(cx).state())
            });
            match doc_state {
                Some(DocState::Ready) => {
                    if let Some(sheet) = &mut self.sheet
                        && let Some(PendingCloseFlow::QuitAfterSaveAll { current_doc, .. }) =
                            &mut sheet.pending_close_flow
                    {
                        *current_doc = Some(doc_handle.clone());
                    }
                    self.save_document_for_close(doc_handle, window, cx);
                    return;
                }
                Some(DocState::Saving) => {
                    if let Some(sheet) = &mut self.sheet
                        && let Some(PendingCloseFlow::QuitAfterSaveAll { current_doc, .. }) =
                            &mut sheet.pending_close_flow
                    {
                        *current_doc = Some(doc_handle);
                    }
                    return;
                }
                _ => {}
            }
        }
    }

    /// Deletes autosave recovery files and flushes `prefs.ron`, `recent.ron`, and `window.ron`
    /// synchronously when their paths are configured (`UD7`, `UD9`, `UD10`, `UD14`).
    pub fn persist_state_on_close(&mut self, window: &Window, cx: &mut Context<Self>) {
        crate::shell::flush_pending_prefs_save(cx);
        let recovery_dir = cx.try_global::<RecoveryDir>().map(|d| d.0.clone());
        if let Some(sheet) = &mut self.sheet {
            sheet.recovery.clean_quit(recovery_dir.as_deref());
            let docs = sheet.documents.clone();
            for doc in &docs {
                self.refresh_recent_camera_in_global(doc, cx);
            }
        }
        if let Some(recent_path) = cx.try_global::<RecentFilesPath>().map(|p| p.0.clone())
            && let Some(recent) = cx.try_global::<RecentFiles>().cloned()
        {
            stage_recent_save(recent_path, recent, cx);
        }
        flush_pending_recent_save(cx);
        if let Some(window_path) = cx.try_global::<WindowStatePath>().map(|p| p.0.clone()) {
            let state = WindowState::capture(window, cx);
            let _ = state.save(&window_path);
        }
    }

    /// Writes state files and closes the window (`UD7`).
    pub fn finish_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.persist_state_on_close(window, cx);
        window.remove_window();
    }

    fn record_recent_for_doc(
        &self,
        doc_handle: &Entity<Document>,
        saved_snapshot: Option<(u32, Option<PreviewSummary>)>,
        cx: &mut Context<Self>,
    ) {
        let doc = doc_handle.read(cx);
        let Some(path) = doc.path().map(Path::to_path_buf) else {
            return;
        };
        let (center, zoom) = capture_camera_state(doc.canvas().read(cx));
        let (parts, preview) = match saved_snapshot {
            Some(snapshot) => snapshot,
            None => (
                u32::try_from(doc.part_count(cx)).unwrap_or(u32::MAX),
                PreviewSummary::from_doc(doc.doc().read(cx)),
            ),
        };
        let entry = RecentEntry {
            path: path.clone(),
            opened: SystemTime::now(),
            center: (center.x, center.y),
            zoom,
            parts,
            preview,
        };
        let recent = cx.default_global::<RecentFiles>();
        // Remove any symlink/relative alias before recording the latest entry at index 0.
        let alias: Option<PathBuf> = recent
            .entries()
            .iter()
            .find(|existing| existing.path != path && files::paths_match(&existing.path, &path))
            .map(|existing| existing.path.clone());
        if let Some(alias) = alias {
            recent.remove(&alias);
        }
        recent.record(entry);
        persist_recent_if_configured(cx);
        cx.emit(WorkspaceEvent::RecentFilesChanged);
    }

    fn refresh_recent_camera_in_global(
        &self,
        doc_handle: &Entity<Document>,
        cx: &mut Context<Self>,
    ) -> bool {
        let doc = doc_handle.read(cx);
        if doc.state() != DocState::Ready {
            return false;
        }
        let Some(path) = doc.path().map(Path::to_path_buf) else {
            return false;
        };
        let (center, zoom) = capture_camera_state(doc.canvas().read(cx));
        let parts = u32::try_from(doc.part_count(cx)).unwrap_or(u32::MAX);
        let Some(recent) = cx.try_global::<RecentFiles>() else {
            return false;
        };
        let Some(existing) = find_recent_entry(recent, &path) else {
            return false;
        };
        let mut updated = existing.clone();
        updated.center = (center.x, center.y);
        updated.zoom = zoom;
        updated.parts = parts;
        let target_path = updated.path.clone();
        let entries_mut = cx.global_mut::<RecentFiles>();
        // Keep the entry's position/timestamp unchanged; only refresh its camera and part count.
        let mut rebuilt = entries_mut.entries().to_vec();
        if let Some(slot) = rebuilt.iter_mut().find(|e| e.path == target_path) {
            *slot = updated;
        }
        *entries_mut = RecentFiles::new();
        for e in rebuilt.into_iter().rev() {
            entries_mut.record(e);
        }
        true
    }

    fn update_recent_camera_if_present(
        &self,
        doc_handle: &Entity<Document>,
        cx: &mut Context<Self>,
    ) {
        if self.refresh_recent_camera_in_global(doc_handle, cx) {
            persist_recent_if_configured(cx);
        }
    }

    fn remove_from_recent(&self, path: &Path, cx: &mut Context<Self>) {
        let Some(recent) = cx.try_global::<RecentFiles>() else {
            return;
        };
        let matched = find_recent_entry(recent, path).map(|e| e.path.clone());
        let target = matched.as_deref().unwrap_or(path);
        if cx.global_mut::<RecentFiles>().remove(target) {
            persist_recent_if_configured(cx);
            cx.emit(WorkspaceEvent::RecentFilesChanged);
        }
    }

    /// Removes `path` from [`RecentFiles`] and persists `recent.ron` if configured (`UD7`, `U3.4`).
    pub fn remove_recent_path(&self, path: &Path, cx: &mut Context<Self>) {
        self.remove_from_recent(path, cx);
    }

    /// Updates the shared [`CommandState::screen`] when `Shell` switches screens (`U3.4`).
    pub fn set_screen_kind(&mut self, screen: ScreenKind, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        if screen != ScreenKind::Workspace {
            sheet.tree_left_screen();
        }
        sheet.state.update(cx, |state, cx| {
            if state.screen != screen {
                state.screen = screen;
                cx.notify();
            }
        });
    }

    /// Transitions to the Home screen while keeping open documents intact (`UD15`, `UINV5`).
    pub fn show_home(&mut self, cx: &mut Context<Self>) {
        if !self.action_enabled("file.home", cx) {
            return;
        }
        cx.emit(WorkspaceEvent::ShowHome);
    }

    /// Activates the next tab, wrapping around (Window > Next Tab, Ctrl+Tab).
    pub fn next_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let state = *sheet.state.read(cx);
        if !actions::action_spec("window.next_tab").is_some_and(|spec| (spec.enabled)(&state)) {
            return;
        }
        let len = sheet.documents.len();
        if len <= 1 {
            return;
        }
        let next = sheet.active.map_or(0, |active| (active + 1) % len);
        self.activate(next, window, cx);
    }

    /// Activates the previous tab, wrapping around (Window > Previous Tab, Ctrl+Shift+Tab).
    pub fn previous_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let state = *sheet.state.read(cx);
        if !actions::action_spec("window.previous_tab").is_some_and(|spec| (spec.enabled)(&state)) {
            return;
        }
        let len = sheet.documents.len();
        if len <= 1 {
            return;
        }
        let prev = sheet
            .active
            .map_or(0, |active| if active == 0 { len - 1 } else { active - 1 });
        self.activate(prev, window, cx);
    }

    fn on_canvas_history(&mut self, history: &CanvasHistory, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let Some(document) = sheet.active.and_then(|index| sheet.documents.get(index)) else {
            return;
        };
        let document = document.read(cx);
        // The canvas subscription checks its own document (C2). The active tab can also
        // change while history is queued, or a later edit can supersede this cursor.
        let doc = document.doc();
        if doc_key(doc) != history.doc || doc.read(cx).history_cursor() != history.cursor {
            return;
        }
        let modified = document.saved_mark() != HistoryMark::Cursor(history.cursor);
        sheet.state.update(cx, |state, cx| {
            if (state.can_undo, state.can_redo, state.modified)
                != (history.can_undo, history.can_redo, modified)
            {
                state.can_undo = history.can_undo;
                state.can_redo = history.can_redo;
                state.modified = modified;
                cx.notify();
            }
        });
    }

    fn on_document_event(
        &mut self,
        emitter: &Entity<Document>,
        event: &DocumentEvent,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        let Some(index) = sheet.documents.iter().position(|doc| doc == emitter) else {
            return;
        };
        let is_active = sheet.active == Some(index);
        if let DocumentEvent::SelectionTargetChanged(_) = event {
            let sheet_shows_hierarchy = sheet.toolbox_tab(cx) == Some(ToolboxTab::Hierarchy);
            if is_active {
                self.sync_inspector(cx);
                if sheet_shows_hierarchy {
                    self.sync_project(cx);
                }
            }
            return;
        }
        if let DocumentEvent::PartActivated(part_id) = event {
            let kind = is_active
                .then(|| {
                    let doc = emitter.read(cx).doc().read(cx);
                    doc.part(*part_id)
                        .and_then(|part| sheet.library.try_get(part.symbol))
                        .filter(|sym| {
                            crate::sim::primary_instrument_part(doc, &sheet.library, sym.name)
                                == Some(*part_id)
                        })
                        .and_then(|sym| {
                            SHEET_INSTRUMENTS
                                .iter()
                                .find(|&&(_, name, _)| name == sym.name)
                                .map(|&(kind, _, _)| kind)
                        })
                })
                .flatten();
            match (kind, window) {
                (Some(kind), Some(window)) => {
                    if self.action_enabled(crate::instruments::strip::spec_for(kind).id, cx) {
                        self.open_live_instrument(kind, window, cx);
                    }
                }
                // Any other part opens the Toolbox inspector on it and focuses its main field.
                (None, Some(window)) if is_active => {
                    self.inspect_part(*part_id, window, cx);
                }
                _ => {}
            }
            return;
        }
        let tab_info = emitter.read(cx).tab_info(cx);
        sheet
            .tab_strip
            .update(cx, |strip, cx| strip.set_tab(index, tab_info, cx));
        if matches!(event, DocumentEvent::Modified(_) | DocumentEvent::Changed) {
            let docs = sheet.documents.clone();
            sheet.recovery.on_doc_changed(emitter, &docs, cx);
        }
        if matches!(event, DocumentEvent::Saved) {
            sheet.project_files.saved();
        }
        // A rename, Save As (folder), load or count change reaches the Project tree whichever
        // tab it happened in (UD22).
        if matches!(
            event,
            DocumentEvent::Changed
                | DocumentEvent::Loaded
                | DocumentEvent::Saved
                | DocumentEvent::Renamed
                | DocumentEvent::CountsChanged { .. }
                | DocumentEvent::Failed(_)
        ) {
            self.sync_project(cx);
        }
        // A person's edit, its undo, or a load can add or remove an Activity entry's Undo.
        self.refresh_agent_panel(cx);
        if !is_active {
            return;
        }
        let follow_parts = matches!(
            event,
            DocumentEvent::Changed
                | DocumentEvent::Loaded
                | DocumentEvent::Saved
                | DocumentEvent::Renamed
        );
        self.sync_active_metadata(window, follow_parts, cx);
        // S3.1: an edit, load or replacement stales sim results and re-runs ERC.
        if matches!(event, DocumentEvent::Changed | DocumentEvent::Loaded) {
            let controller = self
                .sheet
                .as_ref()
                .map(|sheet| sheet.sim_controller.clone());
            let doc_entity = emitter.read(cx).doc().clone();
            if let Some(controller) = controller {
                controller.update(cx, |c, cx| c.note_live_doc(&doc_entity, cx));
            }
            self.sync_erc_pending(cx);
            self.sync_instruments_from_controller(false, true, false, cx);
        }
    }

    /// Marks the ERC rows as waiting for the debounced check of the live document (U6.2,
    /// `docs/omnia-5-review.md` item 3), until [`Self::sync_sim_state`] hands over the fresh check.
    fn sync_erc_pending(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let erc_bar = sheet.erc_bar.clone();
        let Some(live) = self.active_ready_doc_entity(cx).map(|doc| {
            let doc = doc.read(cx);
            (doc.lineage(), doc.revision())
        }) else {
            return;
        };
        let erc_pair = sheet.sim_controller.read(cx).erc_pair();
        // Only a newer edit of the same document is "pending"; a document never checked shows
        // `NotRun` until its first check lands.
        if erc_pair.is_some_and(|(lineage, revision)| lineage == live.0 && revision != live.1) {
            erc_bar.update(cx, |bar, cx| bar.set_pending(true, cx));
        }
    }

    pub(crate) fn sync_active_ui(
        &mut self,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        let tabs: Vec<(u64, TabInfo)> = sheet
            .documents
            .iter()
            .map(|doc| (doc.entity_id().as_u64(), doc.read(cx).tab_info(cx)))
            .collect();
        let active = sheet.active.unwrap_or(0);
        sheet.tab_strip.update(cx, |strip, cx| {
            strip.set_tabs_for_docs(tabs, active, window.as_deref_mut(), cx);
        });
        self.sync_active_metadata(window, true, cx);
    }

    fn sync_active_metadata(
        &mut self,
        window: Option<&mut Window>,
        follow_parts: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        let tab_count = sheet.documents.len();
        let active_doc = sheet
            .active
            .and_then(|index| sheet.documents.get(index))
            .cloned();
        let snapshot = active_doc.as_ref().map(|doc| {
            let d = doc.read(cx);
            (
                d.state() == DocState::Loading,
                d.is_modified(cx),
                d.is_untitled(),
                d.can_undo(cx),
                d.can_redo(cx),
                d.has_selection(cx),
                d.counts(cx),
                d.name().clone(),
                d.doc().clone(),
            )
        });
        sheet.state.update(cx, |state, cx| {
            let mut next = *state;
            next.has_document = snapshot.is_some();
            next.tab_count = tab_count;
            next.has_clip = SheetCanvas::has_clip(cx);
            if let Some((loading, modified, untitled, can_undo, can_redo, has_selection, _, _, _)) =
                &snapshot
            {
                next.loading = *loading;
                next.modified = *modified;
                next.untitled = *untitled;
                next.can_undo = *can_undo;
                next.can_redo = *can_redo;
                next.has_selection = *has_selection;
            } else {
                next.loading = false;
                next.modified = false;
                next.untitled = false;
                next.can_undo = false;
                next.can_redo = false;
                next.has_selection = false;
            }
            if *state != next {
                *state = next;
                cx.notify();
            }
        });
        if let Some((_, modified, _, _, _, _, counts, name, doc_entity)) = snapshot {
            sheet.active_counts = counts;
            // U1.8 wires U2.2's counts into the readouts (UD18).
            sheet
                .readouts
                .update(cx, |readouts, cx| readouts.set_counts(counts, cx));
            if let Some(window) = window {
                sheet.title_bar.update(cx, |bar, cx| {
                    bar.set_document(Some(name.as_ref()), modified, window, cx)
                });
            }
            if follow_parts {
                let library = sheet.library.clone();
                let picker = sheet.toolbar.read(cx).picker().clone();
                let menu_bar = sheet.menu_bar.clone();
                // Lease Doc via update so its &Doc borrow stays independent of cx for follow_document.
                doc_entity.update(cx, |doc_ref, cx| {
                    picker.update(cx, |picker, cx| {
                        picker.follow_document(doc_ref, &library, cx);
                    });
                    menu_bar.update(cx, |bar, cx| {
                        bar.follow_document(doc_ref, cx);
                    });
                });
            }
        } else {
            sheet.active_counts = (0, 0);
            sheet
                .readouts
                .update(cx, |readouts, cx| readouts.set_counts((0, 0), cx));
            if let Some(window) = window {
                sheet
                    .title_bar
                    .update(cx, |bar, cx| bar.set_document(None, false, window, cx));
            }
        }
        self.sync_inspector(cx);
        self.sync_project(cx);
        self.sync_instruments_from_controller(false, true, false, cx);
    }

    /// Hands the active document to the Toolbox inspector. Does nothing unless the Toolbox is
    /// open and the Inspector expanded, so a hidden inspector never renders (UB5, UD24); opening
    /// or expanding it syncs. If a closed tab was still held by the inspector,
    /// its handle is released without notifying.
    fn sync_inspector(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        if !sheet.inspector_live(cx) {
            let docs = &sheet.documents;
            sheet.inspector.update(cx, |inspector, _| {
                inspector.release_closed_documents(docs);
            });
            return;
        }
        let document = sheet
            .active
            .and_then(|index| sheet.documents.get(index))
            .cloned();
        sheet
            .inspector
            .update(cx, |inspector, cx| inspector.set_document(document, cx));
    }

    /// Hands the tree on the Toolbox's active tab a fresh cached view. Does nothing unless the
    /// Toolbox is open on Hierarchy or Project, so a hidden tree adds no work to a tab or document
    /// change (UD22, UD24); opening it or switching to a tree syncs, and the tree repaints only if
    /// the view changed. A tree that is only off screen catches up when it returns.
    fn sync_project(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        if !sheet.toolbox_on_screen(cx) {
            sheet.tree_left_screen();
            return;
        }
        if sheet.toolbox_tab(cx) != Some(ToolboxTab::Project) {
            sheet.project_files.hide();
        }
        self.feed_tree(cx);
    }

    /// How many folder reads the Project tree has started (UQ30).
    pub fn project_folder_reads(&self) -> u64 {
        self.sheet
            .as_ref()
            .map_or(0, |sheet| sheet.project_files.reads())
    }

    /// Reads the folders that wait for it in the background (UQ30, UB10).
    fn read_project_folders(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        while let Some(folder) = sheet.project_files.start_next() {
            let open = sheet.project_files.open().to_vec();
            let read = cx.background_executor().spawn({
                let folder = folder.clone();
                async move { project_files::read_folder(&folder, &open) }
            });
            cx.spawn(async move |this, cx| {
                let contents = read.await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(sheet) = &mut this.sheet {
                        sheet.project_files.finish(folder, contents);
                    }
                    this.sync_project(cx);
                    this.read_project_folders(cx);
                });
            })
            .detach();
        }
    }

    fn feed_tree(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        sheet.tree_stale = false;
        match sheet.toolbox_tab(cx) {
            Some(ToolboxTab::Hierarchy) => {
                let view = sheet.hierarchy_view(cx);
                let pane = sheet.toolbox.read(cx).hierarchy_pane().clone();
                pane.update(cx, |pane, cx| pane.set_view(view, cx));
            }
            Some(ToolboxTab::Project) => {
                let paths = sheet
                    .documents
                    .iter()
                    .filter_map(|document| document.read(cx).path().map(PathBuf::from))
                    .collect();
                sheet.project_files.show(paths);
                let view = sheet.project_view(cx);
                sheet
                    .toolbox
                    .update(cx, |toolbox, cx| toolbox.set_project_view(view, cx));
                // Deferred, so the events of one Save As start one read.
                let workspace = cx.entity().downgrade();
                cx.defer(move |cx| {
                    let _ = workspace.update(cx, |this, cx| this.read_project_folders(cx));
                });
            }
            Some(ToolboxTab::Visibility) | None => {}
        }
    }

    /// Selection-target events flow only while something on screen shows them (UB5).
    fn track_selection(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let live = sheet.selection_live(cx);
        for document in sheet.documents.clone() {
            document.update(cx, |document, cx| {
                document.set_track_selection_target(live, cx);
            });
        }
    }

    /// Turns the Inspector feed on or off to match the Toolbox: selection-target events flow
    /// and the inspector is synced only while the Toolbox is open and the panel expanded (UB5,
    /// UD24). The shown tree is synced with it.
    fn apply_inspector_feed(&mut self, cx: &mut Context<Self>) {
        self.track_selection(cx);
        self.sync_inspector(cx);
        self.sync_project(cx);
    }

    /// Opens the Toolbox (when closed), expands its Inspector (UD24), shows `part` in it and
    /// focuses its primary parameter, or its designator when it has none.
    fn inspect_part(
        &mut self,
        part: omnia_doc::PartId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(toolbox) = self.sheet.as_ref().map(|sheet| sheet.toolbox.clone()) else {
            return;
        };
        toolbox.update(cx, |toolbox, cx| {
            toolbox.set_inspector_expanded(true, Some(window), cx);
        });
        // Open but giving way to the Agent dock also needs the toggle, which brings it back.
        let shown = self
            .sheet
            .as_ref()
            .is_some_and(|sheet| sheet.docks.toolbox && !sheet.docks.toolbox_gives_way(sheet.area));
        if !shown {
            self.toggle_panel(Panel::Toolbox, cx);
        } else {
            self.apply_inspector_feed(cx);
        }
        let Some(sheet) = &self.sheet else {
            return;
        };
        if !sheet.inspector_live(cx) {
            return;
        }
        sheet.inspector.update(cx, |inspector, cx| {
            inspector.focus_primary(part, window, cx)
        });
    }

    /// The Toolbox part inspector (tests and the agent host read it).
    pub fn inspector(&self) -> Option<&Entity<PartInspector>> {
        self.sheet.as_ref().map(|sheet| &sheet.inspector)
    }

    /// The Toolbox dock's content (UD22; tests read its tab and panes).
    pub fn toolbox(&self) -> Option<&Entity<ToolboxPanel>> {
        self.sheet.as_ref().map(|sheet| &sheet.toolbox)
    }

    fn action_enabled(&self, id: &str, cx: &App) -> bool {
        let Some(sheet) = &self.sheet else {
            return false;
        };
        let state = *sheet.state.read(cx);
        actions::action_spec(id).is_some_and(|spec| (spec.enabled)(&state))
    }

    /// Undoes one edit through the active canvas (U5.1, UINV14).
    pub fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.action_enabled("edit.undo", cx)
            && let Some(canvas) = self.canvas()
        {
            canvas.update(cx, |canvas, cx| canvas.undo(window, cx));
        }
    }

    /// Redoes one edit through the active canvas (U5.1, UINV14).
    pub fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.action_enabled("edit.redo", cx)
            && let Some(canvas) = self.canvas()
        {
            canvas.update(cx, |canvas, cx| canvas.redo(window, cx));
        }
    }

    /// Mirrors the `SimController` into `CommandState`, the ERC bar (S3.1), and `ResultsPanel` (S3.5).
    /// Updates only those views; the sheet is never notified (`UB3`).
    fn sync_sim_state(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let controller = sheet.sim_controller.clone();
        let erc_bar = sheet.erc_bar.clone();
        let results_panel = sheet.results_panel.clone();
        let last_erc_version = sheet.last_erc_version;
        let (phase, analysis, engine, transient_time_s) = {
            let c = controller.read(cx);
            (
                c.phase().clone(),
                c.analysis(),
                c.engine(),
                c.transient_time_s(),
            )
        };
        let sim_time_ms = transient_time_s.map(|t| (t * 1_000.0).round().max(0.0) as u64);
        sheet.state.update(cx, |state, cx| {
            let mut next = *state;
            next.sim = phase.command_state();
            next.analysis = analysis;
            next.engine = engine;
            next.sim_time_ms = sim_time_ms;
            if next != *state {
                *state = next;
                cx.notify();
            }
        });
        sheet
            .readouts
            .update(cx, |readouts, cx| readouts.set_sim_time_ms(sim_time_ms, cx));
        let active_doc = self.active_ready_doc_entity(cx);
        let live_pair = active_doc.as_ref().map(|doc_entity| {
            let doc = doc_entity.read(cx);
            (doc.lineage(), doc.revision())
        });
        let next_erc_version = if let Some(live_pair) = live_pair {
            let controller_ref = controller.read(cx);
            let erc_pair = controller_ref.erc_pair();
            let erc_version = controller_ref.erc_version();
            let stale = controller_ref.results_stale(live_pair)
                || matches!(phase, crate::sim::SimPhase::Stale);
            if controller_ref.erc_is_fresh(live_pair) {
                if last_erc_version == Some(erc_version) {
                    erc_bar.update(cx, |bar, cx| bar.set_stale(stale, cx));
                } else {
                    // Rows name parts by designator (U6.2, `docs/omnia-5-review.md` item 3).
                    let issues = active_doc.as_ref().map_or_else(Vec::new, |doc_entity| {
                        let doc = doc_entity.read(cx);
                        crate::sim::erc_issues(controller_ref.erc(), |part| {
                            doc.part(part).map(|p| p.designator.clone())
                        })
                    });
                    erc_bar.update(cx, |bar, cx| bar.set_issues(issues, stale, cx));
                }
                Some(erc_version)
            } else if erc_pair.is_some_and(|(lineage, _)| lineage == live_pair.0) {
                // A newer edit waits for the debounced ERC: the rows are from the last check.
                erc_bar.update(cx, |bar, cx| {
                    bar.set_stale(stale, cx);
                    bar.set_pending(true, cx);
                });
                None
            } else {
                erc_bar.update(cx, |bar, cx| bar.set_not_run(stale, cx));
                None
            }
        } else {
            erc_bar.update(cx, |bar, cx| bar.set_not_run(false, cx));
            None
        };
        let sync_patch = {
            let ctrl = controller.read(cx);
            results_panel
                .read(cx)
                .prepare_sync_from_controller(ctrl, live_pair)
        };
        if let Some(patch) = sync_patch {
            results_panel.update(cx, |panel, cx| panel.apply_sync_patch(patch, cx));
        }
        if let Some(sheet) = &mut self.sheet {
            sheet.last_erc_version = next_erc_version;
        }
        self.sync_instruments_from_controller(false, false, false, cx);
    }

    /// Surfaces an explicit Run attempt blocked by ERC (`UD11`, `UB3`, `UINV2`, `S3.1`, `S3.5`):
    /// switches `ResultsPanel` to `Diagnostics` and pushes a warning toast without resizing the
    /// sheet or opening a closed dock.
    fn on_sim_run_blocked_by_erc(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let results_panel = sheet.results_panel.clone();
        let toast_layer = sheet.toast_layer.clone();
        let sim_controller = sheet.sim_controller.clone();
        results_panel.update(cx, |panel, cx| panel.set_tab(ResultsTab::Diagnostics, cx));
        let (error_count, first_msg) = {
            let mut count = 0usize;
            let mut first = None;
            for diag in sim_controller.read(cx).erc() {
                if diag.severity == ErcSeverity::Error {
                    count += 1;
                    if first.is_none() {
                        first = Some(diag.message.clone());
                    }
                }
            }
            (count, first)
        };
        let detail = match (error_count, first_msg) {
            (1, Some(msg)) => SharedString::from(format!("1 ERC error: {msg}")),
            (n, Some(msg)) if n > 1 => SharedString::from(format!("{n} ERC errors: {msg}")),
            _ => SharedString::new_static("Open Results › Diagnostics for details"),
        };
        toast_layer.update(cx, |layer, cx| {
            layer.push(
                ToastKind::Warning,
                SharedString::new_static("Simulation blocked by ERC"),
                Some(detail),
                cx,
            );
        });
    }

    /// Surfaces a simulation run failure (`UD11`, `UB3`, `UINV2`, `S3.1`, `S3.5`): switches
    /// `ResultsPanel` to `Diagnostics` and pushes a warning toast without touching `SheetView`.
    fn on_sim_run_failed(&mut self, failure: &SimFailure, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let results_panel = sheet.results_panel.clone();
        let toast_layer = sheet.toast_layer.clone();
        results_panel.update(cx, |panel, cx| panel.set_tab(ResultsTab::Diagnostics, cx));
        toast_layer.update(cx, |layer, cx| {
            layer.push(
                ToastKind::Warning,
                SharedString::new_static("Simulation failed"),
                Some(SharedString::from(failure.to_string())),
                cx,
            );
        });
    }

    /// Mirrors `SimController` streams, completed results, and stale/idle state into any
    /// open floating `XSC1` / `XMM1` / `XBP1` views without touching `SheetView` (`SINV9`, `UB3`).
    fn sync_instruments_from_controller(
        &mut self,
        force_scope: bool,
        force_multimeter: bool,
        force_bode: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let controller = sheet.sim_controller.clone();
        let scope_view = sheet.scope_view.clone();
        let multimeter_view = sheet.multimeter_view.clone();
        let bode_view = sheet.bode_view.clone();
        if scope_view.is_none() && multimeter_view.is_none() && bode_view.is_none() {
            return;
        }

        let (phase, run_gen, result_ver, inst_bindings) = {
            let ctrl = controller.read(cx);
            (
                ctrl.phase().clone(),
                ctrl.run_gen(),
                ctrl.result_version(),
                ctrl.instrument_bindings().clone(),
            )
        };

        if let Some(scope) = scope_view {
            let take_streams = matches!(phase, SimPhase::Running { .. } | SimPhase::Paused { .. })
                || (!force_scope && matches!(phase, SimPhase::Completed { .. }));
            let pending_streams = if take_streams {
                controller.update(cx, |c, _| c.take_scope_streams())
            } else {
                if force_scope && matches!(phase, SimPhase::Completed { .. }) {
                    let _ = controller.update(cx, |c, _| c.take_scope_streams());
                }
                None
            };

            let mut attached_now = sheet.scope_streaming_attached;
            let mut streamed_gen = sheet.scope_streamed_run_gen;
            let mut scope_stream_partial = sheet.scope_stream_partial;
            let mut scope_has_data = sheet.scope_has_data;
            let mut next_scope_result_ver = sheet.last_scope_result_version;

            if let Some(streams) = pending_streams {
                let resumed_after_close = streams.resumed_after_close;
                scope.update(cx, |s, cx| {
                    s.attach_channels(streams.ch_a, streams.ch_b, cx);
                    s.set_subtitle(streams.subtitle, cx);
                    if matches!(phase, SimPhase::Paused { .. }) {
                        s.set_streaming(false, cx);
                    }
                });
                streamed_gen = Some(run_gen);
                scope_stream_partial = resumed_after_close;
                scope_has_data = true;
                attached_now = !matches!(phase, SimPhase::Completed { .. });
                if matches!(phase, SimPhase::Completed { .. }) {
                    scope.update(cx, |s, cx| {
                        let _ = s.drain_now();
                        s.detach_channels(cx);
                        s.set_stale(false, cx);
                    });
                }
            } else {
                match &phase {
                    SimPhase::Running { .. } => {
                        if attached_now && streamed_gen != Some(run_gen) {
                            scope.update(cx, |s, cx| {
                                s.detach_channels(cx);
                                s.set_stale(false, cx);
                            });
                            attached_now = false;
                        } else if attached_now {
                            scope.update(cx, |s, cx| {
                                s.set_streaming(true, cx);
                                s.set_stale(false, cx);
                            });
                        } else if scope.read(cx).is_stale() {
                            scope.update(cx, |s, cx| s.set_stale(false, cx));
                        }
                    }
                    SimPhase::Paused { .. } => {
                        scope.update(cx, |s, cx| s.set_streaming(false, cx));
                    }
                    SimPhase::Completed { .. } => {
                        if attached_now {
                            scope.update(cx, |s, cx| {
                                let _ = s.drain_now();
                                s.detach_channels(cx);
                                s.set_stale(false, cx);
                            });
                            attached_now = false;
                        } else if scope.read(cx).is_stale() {
                            scope.update(cx, |s, cx| s.set_stale(false, cx));
                        }
                    }
                    SimPhase::Stale => {
                        let was_stale = scope.read(cx).is_stale();
                        if attached_now || !was_stale {
                            scope.update(cx, |s, cx| {
                                if attached_now {
                                    s.detach_channels(cx);
                                }
                                s.set_stale(true, cx);
                            });
                            attached_now = false;
                        }
                    }
                    SimPhase::Idle | SimPhase::Failed(_) => {
                        if matches!(phase, SimPhase::Idle)
                            && controller.read(cx).last_result().is_none()
                            && (attached_now
                                || scope_has_data
                                || next_scope_result_ver != result_ver
                                || force_scope)
                        {
                            scope.update(cx, |s, cx| {
                                if attached_now {
                                    s.detach_channels(cx);
                                }
                                s.clear(cx);
                                s.set_subtitle(SharedString::new_static("Ready"), cx);
                                s.set_stale(false, cx);
                            });
                            attached_now = false;
                            streamed_gen = None;
                            scope_stream_partial = false;
                            scope_has_data = false;
                            next_scope_result_ver = result_ver;
                        } else {
                            let was_stale = scope.read(cx).is_stale();
                            if attached_now || was_stale {
                                scope.update(cx, |s, cx| {
                                    if attached_now {
                                        s.detach_channels(cx);
                                    }
                                    s.set_stale(false, cx);
                                });
                                attached_now = false;
                            }
                        }
                    }
                }
            }

            if matches!(phase, SimPhase::Completed { .. })
                && (next_scope_result_ver != result_ver || force_scope)
            {
                let need_static = streamed_gen != Some(run_gen)
                    || scope_stream_partial
                    || scope.read(cx).dropped_counts() != (0, 0)
                    || inst_bindings.scope_shared_probe()
                    || force_scope;
                if need_static {
                    let extracted = {
                        let ctrl = controller.read(cx);
                        ctrl.last_result().map(|result| {
                            tran_traces_for_scope(result, &inst_bindings).map(
                                |(ch_a, ch_b, subtitle)| (ch_a.to_vec(), ch_b.to_vec(), subtitle),
                            )
                        })
                    };
                    if let Some(traces_opt) = extracted {
                        if let Some((ch_a, ch_b, subtitle)) = traces_opt {
                            scope.update(cx, |s, cx| {
                                s.load_static_traces(&ch_a, &ch_b, cx);
                                s.set_subtitle(subtitle, cx);
                                s.set_stale(false, cx);
                            });
                            scope_has_data = true;
                        } else if scope_has_data {
                            scope.update(cx, |s, cx| {
                                s.clear(cx);
                                s.set_subtitle(SharedString::new_static("Ready"), cx);
                                s.set_stale(false, cx);
                            });
                            scope_has_data = false;
                        }
                        scope_stream_partial = false;
                        next_scope_result_ver = result_ver;
                    }
                } else {
                    next_scope_result_ver = result_ver;
                }
            }

            if let Some(sheet) = &mut self.sheet {
                sheet.scope_streaming_attached = attached_now;
                sheet.scope_streamed_run_gen = streamed_gen;
                sheet.scope_stream_partial = scope_stream_partial;
                sheet.scope_has_data = scope_has_data;
                sheet.last_scope_result_version = next_scope_result_ver;
            }
        }

        let last_inst_ver = self
            .sheet
            .as_ref()
            .map_or(0, |s| s.last_instrument_result_version);
        if let Some(mm) = multimeter_view.clone() {
            let input_config = self.read_multimeter_input_config(cx);
            let mode = mm.read(cx).mode();
            let status_hint = {
                let ctrl = controller.read(cx);
                multimeter_status_hint(
                    mode,
                    input_config,
                    ctrl.phase(),
                    ctrl.run_analysis(),
                    ctrl.last_result().is_some(),
                    &inst_bindings,
                    ctrl.erc(),
                )
            };
            mm.update(cx, |view, cx| {
                view.set_input_config(input_config, cx);
                view.set_status_hint(status_hint, cx);
            });
        }
        if last_inst_ver != result_ver || force_multimeter || force_bode {
            let update_mm =
                multimeter_view.filter(|_| last_inst_ver != result_ver || force_multimeter);
            let update_bode = bode_view.filter(|_| last_inst_ver != result_ver || force_bode);

            if update_mm.is_some() || update_bode.is_some() {
                enum ExtractedInstruments {
                    Result {
                        mm: Option<Option<MultimeterReading>>,
                        bode: Option<Option<Vec<AcSample>>>,
                    },
                    Clear,
                }
                let extracted = {
                    let ctrl = controller.read(cx);
                    if let Some(result) = matches!(phase, SimPhase::Completed { .. })
                        .then(|| ctrl.last_result())
                        .flatten()
                    {
                        let mm = update_mm
                            .is_some()
                            .then(|| extract_multimeter_reading(result, &inst_bindings));
                        let bode = update_bode.is_some().then(|| {
                            match (
                                inst_bindings.bode_in.as_ref(),
                                inst_bindings.bode_out.as_ref(),
                            ) {
                                (
                                    Some(InstrumentPort::Signal(in_sig)),
                                    Some(InstrumentPort::Signal(out_sig)),
                                ) => compute_transfer_from_result(result, in_sig, out_sig).ok(),
                                (None, Some(InstrumentPort::Signal(out_sig))) => {
                                    compute_ac_samples_from_result(result, out_sig).ok()
                                }
                                _ => None,
                            }
                        });
                        ExtractedInstruments::Result { mm, bode }
                    } else {
                        ExtractedInstruments::Clear
                    }
                };
                match extracted {
                    ExtractedInstruments::Result {
                        mm: mm_val,
                        bode: bode_val,
                    } => {
                        if let (Some(mm), Some(reading_opt)) = (update_mm, mm_val) {
                            mm.update(cx, |view, cx| match reading_opt {
                                Some(reading) => view.set_reading(reading, cx),
                                None => view.clear(cx),
                            });
                        }
                        if let (Some(bode), Some(samples_opt)) = (update_bode, bode_val) {
                            bode.update(cx, |view, cx| match samples_opt {
                                Some(samples) => view.set_ac_samples(&samples, cx),
                                None => view.clear(cx),
                            });
                        }
                    }
                    ExtractedInstruments::Clear => {
                        if let Some(mm) = update_mm {
                            mm.update(cx, |view, cx| view.clear(cx));
                        }
                        if let Some(bode) = update_bode {
                            bode.update(cx, |view, cx| view.clear(cx));
                        }
                    }
                }
            }

            if let Some(sheet) = &mut self.sheet {
                sheet.last_instrument_result_version = result_ver;
            }
        }
    }

    /// Selects `part` on the active sheet (ERC click-to-jump, S3.1).
    fn jump_to_part(&mut self, part: omnia_doc::PartId, cx: &mut Context<Self>) {
        let Some(doc) = self.active_document().cloned() else {
            return;
        };
        // Never jump to a part deleted since the diagnostics were computed
        // (`docs/omnia-5-review.md` item 3).
        if doc.read(cx).doc().read(cx).part(part).is_none() {
            return;
        }
        let canvas = doc.read(cx).canvas().clone();
        if let Some(overlay) = canvas.read(cx).overlay() {
            overlay.update(cx, |overlay, cx| {
                overlay.set_selection([omnia_doc::ItemId::Part(part)], cx);
            });
        }
    }

    /// Shows Results → Diagnostics, opening the bottom dock's Results panel when it is closed
    /// (the ERC popover's footer, U6.2).
    fn open_diagnostics(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let results_panel = sheet.results_panel.clone();
        if !sheet.docks.is_open(Panel::Results) {
            self.toggle_panel(Panel::Results, cx);
        }
        results_panel.update(cx, |panel, cx| panel.set_tab(ResultsTab::Diagnostics, cx));
    }

    /// The active ready (non-Loading) document's `Doc` entity, for the sim controller.
    fn active_ready_doc_entity(&self, cx: &App) -> Option<Entity<Doc>> {
        self.active_document().and_then(|doc| {
            let d = doc.read(cx);
            (d.state() != DocState::Loading).then(|| d.doc().clone())
        })
    }

    fn sim_run(&mut self, cx: &mut Context<Self>) {
        if !self.action_enabled("simulate.run", cx) {
            return;
        }
        let Some(sheet) = &self.sheet else { return };
        let controller = sheet.sim_controller.clone();
        if let Some(doc) = self.active_ready_doc_entity(cx) {
            controller.update(cx, |c, cx| {
                // Run while paused resumes (the registry enables Run when Paused).
                if matches!(c.phase(), crate::sim::SimPhase::Paused { .. }) {
                    c.resume(cx);
                } else {
                    c.run(&doc, cx);
                }
            });
        }
    }

    fn sim_pause(&mut self, cx: &mut Context<Self>) {
        if !self.action_enabled("simulate.pause", cx) {
            return;
        }
        let Some(sheet) = &self.sheet else { return };
        let controller = sheet.sim_controller.clone();
        controller.update(cx, |c, cx| c.pause(cx));
    }

    fn sim_stop(&mut self, cx: &mut Context<Self>) {
        if !self.action_enabled("simulate.stop", cx) {
            return;
        }
        let Some(sheet) = &self.sheet else { return };
        let controller = sheet.sim_controller.clone();
        controller.update(cx, |c, cx| c.stop(cx));
    }

    fn sim_select_analysis(&mut self, analysis: AnalysisChoice, cx: &mut Context<Self>) {
        let id = match analysis {
            AnalysisChoice::Transient => "simulate.transient",
            AnalysisChoice::AcSweep => "simulate.ac_sweep",
            AnalysisChoice::DcSweep => "simulate.dc_sweep",
            AnalysisChoice::DcOp => "simulate.dc_op",
        };
        if !self.action_enabled(id, cx) {
            return;
        }
        let Some(sheet) = &self.sheet else { return };
        let controller = sheet.sim_controller.clone();
        controller.update(cx, |c, cx| c.select_analysis(analysis, cx));
    }

    fn sim_cycle_engine(&mut self, cx: &mut Context<Self>) {
        if !self.action_enabled("simulate.engine", cx) {
            return;
        }
        let Some(sheet) = &self.sheet else { return };
        let controller = sheet.sim_controller.clone();
        controller.update(cx, |c, cx| {
            let next = c.engine().toggled();
            c.select_engine(next, cx);
        });
    }

    fn sync_clipboard_state(&self, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let has_clip = SheetCanvas::has_clip(cx);
        sheet.state.update(cx, |state, cx| {
            if state.has_clip != has_clip {
                state.has_clip = has_clip;
                cx.notify();
            }
        });
    }

    /// Cuts the active selection to the in-app clipboard when `edit.cut` is enabled (`U5.3`, `UINV5`).
    pub fn cut(&mut self, cx: &mut Context<Self>) {
        if !self.action_enabled("edit.cut", cx) {
            return;
        }
        let Some(canvas) = self.canvas().cloned() else {
            return;
        };
        if canvas.read(cx).is_editing_label(cx) {
            return;
        }
        canvas.update(cx, |canvas, cx| canvas.cut(cx));
        self.sync_clipboard_state(cx);
    }

    /// Copies the active selection to the in-app clipboard when `edit.copy` is enabled (`U5.3`, `UINV5`).
    pub fn copy(&mut self, cx: &mut Context<Self>) {
        if !self.action_enabled("edit.copy", cx) {
            return;
        }
        let Some(canvas) = self.canvas().cloned() else {
            return;
        };
        if canvas.read(cx).is_editing_label(cx) {
            return;
        }
        canvas.update(cx, |canvas, cx| canvas.copy(cx));
        self.sync_clipboard_state(cx);
    }

    /// Enters interactive paste placement when `edit.paste` is enabled (`U5.3`, `UQ14`, `UINV5`).
    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.action_enabled("edit.paste", cx) {
            return;
        }
        if !SheetCanvas::has_clip(cx) {
            self.sync_clipboard_state(cx);
            return;
        }
        let Some(canvas) = self.canvas().cloned() else {
            return;
        };
        if canvas.read(cx).is_editing_label(cx) {
            return;
        }
        if let Some(sheet) = &self.sheet {
            let menu_bar = sheet.menu_bar.clone();
            let toolbar = sheet.toolbar.clone();
            menu_bar.update(cx, |bar, cx| bar.close(cx));
            toolbar.update(cx, |bar, cx| bar.close_popovers(cx));
        }
        canvas.update(cx, |canvas, cx| canvas.paste(window, cx));
        // Interactive paste needs `Sheet`'s keys (R, X, Y). Move GPUI focus only if it is outside
        // the sheet so pasting while the sheet is focused adds zero focus-caused paints (UQ14).
        let canvas_focus = canvas.read(cx).focus_handle().clone();
        if !canvas_focus.contains_focused(window, cx) {
            window.focus(&canvas_focus, cx);
        }
    }

    /// Deletes the active selection when `edit.delete` is enabled (U5.1, UINV5).
    pub fn delete_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.action_enabled("edit.delete", cx) {
            return;
        }
        if let Some(canvas) = self.canvas().cloned() {
            canvas.update(cx, |canvas, cx| canvas.delete_selection(window, cx));
        }
    }

    /// Selects all items on the active sheet when `edit.select_all` is enabled (U5.1, UINV5).
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        if !self.action_enabled("edit.select_all", cx) {
            return;
        }
        if let Some(canvas) = self.canvas().cloned() {
            canvas.update(cx, |canvas, cx| canvas.select_all(cx));
        }
    }

    /// Starts interactive placement for `symbol` (`U5.2`, `UQ14`, `UINV5`).
    pub fn place_part(&mut self, symbol: SymbolId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let state = *sheet.state.read(cx);
        if !place_part_enabled(&state) {
            return;
        }
        if sheet.library.try_get(symbol).is_none() {
            return;
        }
        if let Some(doc) = self.active_document() {
            doc.read(cx).set_pending_place_source(None);
        }
        self.start_place_tool(symbol, window, cx);
    }

    /// Starts interactive placement for a specific catalog part `source_id` chosen from the
    /// Component Library Browser or an "In use" row (`PD7`, `U5.2`, `UINV5`).
    pub fn place_catalog_part(
        &mut self,
        source_id: Arc<str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let state = *sheet.state.read(cx);
        if !place_part_enabled(&state) {
            return;
        }
        let Ok(def) = omnia_parts::Catalog::builtin().resolve(&source_id) else {
            return;
        };
        let symbol = def.embedded.symbol;
        if sheet.library.try_get(symbol).is_none() {
            return;
        }
        if let Some(doc) = self.active_document() {
            doc.read(cx).set_pending_place_source(Some(source_id));
        }
        self.start_place_tool(symbol, window, cx);
    }

    /// `Place > Ground` (UD23): arms placement of the catalog's ground symbol, exactly as
    /// choosing Sources > Ground does.
    fn place_ground(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ground = self
            .sheet
            .as_ref()
            .and_then(|sheet| sheet.library.by_name(GROUND_SYMBOL));
        if let Some(symbol) = ground {
            self.place_part(symbol, window, cx);
        }
    }

    /// Opens or raises the live floating instrument frame for `kind`, mounting its
    /// simulation view (`XSC1`, `XMM1`, `XBP1`) inside `InstrumentLayer` (`U4.1`, `S3.6`).
    pub fn open_live_instrument(
        &mut self,
        kind: InstrumentKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        let instruments = sheet.instruments.clone();
        instruments.update(cx, |layer, cx| layer.open(kind, window, cx));
        let mut sync = (false, false, false);
        match kind {
            InstrumentKind::Oscilloscope if sheet.scope_view.is_none() => {
                let view = cx.new(|cx| OscilloscopeView::new(theme::theme(cx)));
                sheet.scope_view = Some(view.clone());
                sheet.scope_streaming_attached = false;
                instruments.update(cx, |layer, cx| {
                    layer.set_content(kind, view.into(), cx);
                });
                sync.0 = true;
            }
            InstrumentKind::Multimeter if sheet.multimeter_view.is_none() => {
                let initial_mode = sheet.multimeter_mode;
                let view = cx.new(|cx| {
                    let mut mm = MultimeterView::new();
                    mm.set_mode_silent(initial_mode, cx);
                    mm
                });
                let sub = cx.subscribe(
                    &view,
                    |this, _mm, event: &MultimeterEvent, cx| match *event {
                        MultimeterEvent::ModeChanged(mode) => {
                            this.on_multimeter_mode_changed(mode, cx);
                        }
                        MultimeterEvent::ToggleIdealOpen(ideal_open) => {
                            this.set_primary_multimeter_ideal_open(ideal_open, cx);
                        }
                    },
                );
                sheet.multimeter_view = Some(view.clone());
                sheet.multimeter_subscription = Some(sub);
                instruments.update(cx, |layer, cx| {
                    layer.set_content(kind, view.into(), cx);
                });
                sync.1 = true;
            }
            InstrumentKind::BodePlotter if sheet.bode_view.is_none() => {
                let view = cx.new(|_| BodePlotterView::new());
                sheet.bode_view = Some(view.clone());
                instruments.update(cx, |layer, cx| {
                    layer.set_content(kind, view.into(), cx);
                });
                sync.2 = true;
            }
            _ => {}
        }
        if sync != (false, false, false) {
            self.sync_instruments_from_controller(sync.0, sync.1, sync.2, cx);
        }
    }

    fn has_sheet_instrument(&self, symbol_name: &str, cx: &App) -> bool {
        let Some(sheet) = &self.sheet else {
            return false;
        };
        let Some(doc_entity) = self.active_ready_doc_entity(cx) else {
            return false;
        };
        let doc = doc_entity.read(cx);
        doc.parts().any(|(_, part)| {
            sheet
                .library
                .try_get(part.symbol)
                .is_some_and(|sym| sym.name == symbol_name)
        })
    }

    fn read_multimeter_input_config(&self, cx: &App) -> MultimeterInputConfig {
        let Some(sheet) = &self.sheet else {
            return MultimeterInputConfig::default();
        };
        let Some(doc_entity) = self.active_ready_doc_entity(cx) else {
            return MultimeterInputConfig::default();
        };
        let doc = doc_entity.read(cx);
        let Some(part_id) =
            crate::sim::primary_instrument_part(doc, &sheet.library, "Instrument-Omnia-XMM")
        else {
            return MultimeterInputConfig::default();
        };
        let input_resistance_ohm = match doc.resolved_param(part_id, "input_resistance") {
            Some(ParamValue::Real { value, .. }) => value.get(),
            _ => 10e6,
        };
        let ideal_open = matches!(
            doc.resolved_param(part_id, "ideal_open"),
            Some(ParamValue::Bool(true))
        );
        MultimeterInputConfig {
            input_resistance_ohm,
            ideal_open,
            sheet_part_present: true,
        }
    }

    fn on_multimeter_mode_changed(&mut self, mode: MultimeterMode, cx: &mut Context<Self>) {
        let (controller, doc_entity) = {
            let Some(sheet) = &mut self.sheet else {
                return;
            };
            sheet.multimeter_mode = mode;
            (
                sheet.sim_controller.clone(),
                self.active_ready_doc_entity(cx),
            )
        };
        controller.update(cx, |ctrl, cx| {
            ctrl.set_multimeter_function(mode.function(), doc_entity.as_ref(), cx);
        });
        self.sync_instruments_from_controller(false, true, false, cx);
    }

    fn set_primary_multimeter_ideal_open(&mut self, ideal_open: bool, cx: &mut Context<Self>) {
        let Some((canvas, part_id)) = (|| {
            let sheet = self.sheet.as_ref()?;
            let document = self.active_document()?;
            let d = document.read(cx);
            if d.state() == DocState::Loading {
                return None;
            }
            let part_id = crate::sim::primary_instrument_part(
                d.doc().read(cx),
                &sheet.library,
                "Instrument-Omnia-XMM",
            )?;
            Some((d.canvas().clone(), part_id))
        })() else {
            return;
        };
        let _ = canvas.update(cx, |canvas, cx| {
            canvas.apply_command(
                Command::SetParam {
                    part: part_id,
                    name: "ideal_open".into(),
                    value: Some(ParamValue::Bool(ideal_open)),
                },
                cx,
            )
        });
    }

    fn toggle_instrument(
        &mut self,
        kind: InstrumentKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let action_id = crate::instruments::strip::spec_for(kind).id;
        if !self.action_enabled(action_id, cx) {
            return;
        }
        let Some(sheet) = &self.sheet else {
            return;
        };
        if let Some(&(_, name, _)) = SHEET_INSTRUMENTS.iter().find(|entry| entry.0 == kind) {
            let already_open = sheet.instruments.read(cx).is_open(kind);
            if already_open || self.has_sheet_instrument(name, cx) {
                self.open_live_instrument(kind, window, cx);
            } else {
                self.place_instrument(action_id, name, window, cx);
            }
            return;
        }
        let instruments = sheet.instruments.clone();
        instruments.update(cx, |layer, cx| layer.open(kind, window, cx));
    }

    fn place_instrument(
        &self,
        action_id: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.action_enabled(action_id, cx) {
            return;
        }
        let Some(symbol) = omnia_symbols::SymbolLibrary::builtin().by_name(name) else {
            return;
        };
        self.start_place_tool(symbol, window, cx);
    }

    fn start_place_tool(&self, symbol: SymbolId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(canvas) = self.canvas().cloned() else {
            return;
        };
        if let Some(sheet) = &self.sheet {
            let menu_bar = sheet.menu_bar.clone();
            let toolbar = sheet.toolbar.clone();
            menu_bar.update(cx, |bar, cx| bar.close(cx));
            toolbar.update(cx, |bar, cx| bar.close_popovers(cx));
        }
        canvas.update(cx, |canvas, cx| {
            canvas.set_tool(Tool::Place(symbol), cx);
        });
        // Placement needs `Sheet`'s keys (R, X, Y). Move GPUI focus only if it is outside the
        // sheet so choosing while the sheet is focused adds zero focus-caused paints (UQ14).
        let canvas_focus = canvas.read(cx).focus_handle().clone();
        if !canvas_focus.contains_focused(window, cx) {
            window.focus(&canvas_focus, cx);
        }
    }

    pub fn toggle_panel(&mut self, panel: Panel, cx: &mut Context<Self>) {
        if !self.action_enabled(panel.action_id(), cx) {
            return;
        }
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        sheet.docks.toggle(panel, sheet.area);
        if panel == Panel::Toolbox && sheet.docks.toolbox {
            // UK17: a short dock opens with the Inspector collapsed. Decided before the feed
            // below, so the opening frame is already right.
            let height = sheet.docks.resolve(sheet.area).sheet_size(sheet.area).1;
            // (The area is unknown, 0, until the first frame.)
            if height > 0.0 {
                sheet
                    .toolbox
                    .update(cx, |toolbox, cx| toolbox.dock_opened(height, cx));
            }
        }
        // A splitter that leaves with its dock never reports its drag end; one that stays is
        // still being dragged (11.6.2).
        let drawn = match sheet.splitter_drag {
            Some(DraggedSplitter::Toolbox | DraggedSplitter::Inspector) => sheet.docks.toolbox,
            Some(DraggedSplitter::Bottom) => sheet.docks.spreadsheet || sheet.docks.results,
            None => false,
        };
        if !drawn {
            sheet.splitter_drag = None;
        }
        let docks = sheet.docks;
        sheet.state.update(cx, |state, cx| {
            state.toolbox = docks.toolbox;
            state.spreadsheet = docks.spreadsheet;
            state.results = docks.results;
            state.agent = docks.agent;
            cx.notify();
        });
        if panel == Panel::Agent && docks.agent {
            sheet.agent_panel.update(cx, |panel, cx| panel.opened(cx));
            self.refresh_agent_panel(cx);
        }
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        if panel == Panel::Toolbox {
            if !docks.toolbox {
                sheet.inspector.update(cx, |inspector, cx| {
                    inspector.flush_and_discard_invalid_drafts(None, cx)
                });
            }
            // Selection-target events flow only while the inspector can show them: the
            // Toolbox open and the Inspector expanded (UB5, UD24).
            self.apply_inspector_feed(cx);
        }
        cx.notify();
    }

    /// Shows `host` in the Agent dock and on its toggle's badge (UD25). The host may be
    /// mid-update here, so it is first read afterwards.
    pub(crate) fn attach_agent_host(&mut self, host: &Entity<AgentHost>, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        sheet.agent_host = Some(host.downgrade());
        sheet._agent_host_subscription = Some(cx.observe(host, |this, _, cx| {
            this.sync_agent_badge(cx);
            this.refresh_agent_panel(cx);
        }));
        let weak = host.downgrade();
        sheet
            .agent_panel
            .update(cx, |panel, _| panel.set_host(weak));
        let workspace = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = workspace.update(cx, |this, cx| {
                this.sync_agent_badge(cx);
                this.refresh_agent_panel(cx);
            });
        });
    }

    /// Feeds `CommandState::agent_waiting`, notifying only when it changes (UINV5, UINV19).
    fn sync_agent_badge(&self, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let host = sheet.agent_host.as_ref().and_then(WeakEntity::upgrade);
        let waiting = host.map_or(0, |host| {
            let sessions = host.read(cx).session_views();
            sessions.iter().map(|view| view.waiting).sum()
        });
        if sheet.state.read(cx).agent_waiting != waiting {
            sheet.state.update(cx, |state, cx| {
                state.agent_waiting = waiting;
                cx.notify();
            });
        }
    }

    /// Lets the Agent dock read its host again. Off screen it reads nothing (UB5), and catches up
    /// when it returns.
    fn refresh_agent_panel(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        let on_screen = sheet.window_visible
            && sheet.state.read(cx).screen == ScreenKind::Workspace
            && sheet.docks.resolve(sheet.area).agent;
        sheet.agent_stale = !on_screen;
        if on_screen {
            sheet.agent_panel.update(cx, |panel, cx| panel.refresh(cx));
        }
    }

    /// The Agent dock's content (UD25).
    pub fn agent_panel(&self) -> Option<&Entity<AgentPanel>> {
        self.sheet.as_ref().map(|sheet| &sheet.agent_panel)
    }

    /// The Toolbox or the Agent dock left the screen, closed or giving way to the other (UD25).
    /// Focus it held goes back to the sheet (UINV12). A Toolbox that gave way keeps no draft the
    /// user cannot see, as when it closes (UD12).
    fn side_dock_left(&mut self, toolbox: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let held = if toolbox {
            sheet.toolbox.read(cx).holds_focus(window, cx)
        } else {
            sheet.agent_panel.read(cx).holds_focus(window)
        };
        if toolbox && sheet.docks.toolbox {
            let inspector = sheet.inspector.clone();
            inspector.update(cx, |inspector, cx| {
                inspector.flush_and_discard_invalid_drafts(Some(window), cx)
            });
        }
        if held {
            let _ = KeyTargetRouter::focus_sheet(window, cx);
        }
    }

    fn drag_splitter(&mut self, panel: Panel, delta: f32, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        let changed = match panel {
            Panel::Toolbox => sheet.docks.drag_toolbox(delta, sheet.area),
            Panel::Spreadsheet | Panel::Results => sheet.docks.drag_bottom(delta, sheet.area),
            Panel::Agent => false,
        };
        if changed {
            cx.notify();
        }
    }

    fn zoom(&self, steps: i32, window: &mut Window, cx: &mut App) {
        let action_id = if steps >= 0 {
            "view.zoom_in"
        } else {
            "view.zoom_out"
        };
        if !self.action_enabled(action_id, cx) {
            return;
        }
        if let Some(canvas) = self.canvas() {
            canvas.update(cx, |canvas, cx| canvas.zoom_step(steps, window, cx));
        }
    }

    fn zoom_fit(&self, window: &mut Window, cx: &mut App) {
        if !self.action_enabled("view.zoom_fit", cx) {
            return;
        }
        if let Some(canvas) = self.canvas() {
            canvas.update(cx, |canvas, cx| canvas.fit_sheet(window, cx));
        }
    }

    /// Whether a dock splitter drag is under way (mcp-plan.md 11.6.2 `WorkspaceDrag`). The
    /// flag changes no view, so setting it notifies nothing.
    pub fn splitter_dragging(&self) -> bool {
        self.sheet
            .as_ref()
            .is_some_and(|sheet| sheet.splitter_drag.is_some())
    }

    fn start_splitter_drag(&mut self, splitter: DraggedSplitter) {
        if let Some(sheet) = &mut self.sheet {
            sheet.splitter_drag = Some(splitter);
        }
    }

    fn end_splitter_drag(&mut self, splitter: DraggedSplitter) {
        if let Some(sheet) = &mut self.sheet
            && sheet.splitter_drag == Some(splitter)
        {
            sheet.splitter_drag = None;
        }
    }

    pub fn canvas(&self) -> Option<&Entity<SheetCanvas>> {
        self.sheet.as_ref().and_then(|sheet| sheet.canvas.as_ref())
    }

    pub fn documents(&self) -> &[Entity<Document>] {
        self.sheet
            .as_ref()
            .map_or(&[], |sheet| sheet.documents.as_slice())
    }

    pub fn active_index(&self) -> Option<usize> {
        self.sheet.as_ref().and_then(|sheet| sheet.active)
    }

    pub fn active_document(&self) -> Option<&Entity<Document>> {
        self.sheet
            .as_ref()
            .and_then(|sheet| sheet.active.and_then(|index| sheet.documents.get(index)))
    }

    /// Cached `(part_count, net_count)` of the active document (U2.1; U1.8 wires to `StatusBar`).
    pub fn active_counts(&self) -> Option<(usize, usize)> {
        self.sheet
            .as_ref()
            .and_then(|sheet| sheet.active.map(|_| sheet.active_counts))
    }

    pub fn status_bar(&self) -> Option<&Entity<StatusBar>> {
        self.sheet.as_ref().map(|sheet| &sheet.status_bar)
    }

    pub fn readouts(&self) -> Option<&Entity<Readouts>> {
        self.sheet.as_ref().map(|sheet| &sheet.readouts)
    }

    pub fn toast_layer(&self) -> Option<&Entity<ToastLayer>> {
        self.sheet.as_ref().map(|sheet| &sheet.toast_layer)
    }

    /// Shows a notification toast in the top-right of the sheet area (`UD11`, `UK12`).
    pub fn push_toast(
        &self,
        kind: ToastKind,
        title: impl Into<SharedString>,
        detail: Option<SharedString>,
        cx: &mut App,
    ) -> Option<u64> {
        let layer = self.toast_layer()?.clone();
        Some(layer.update(cx, |layer, cx| layer.push(kind, title, detail, cx)))
    }

    /// Closes any open menu or toolbar/part popover, cancels any instrument drag, and releases
    /// floating instrument key targets without closing the frames (called before opening a modal
    /// dialog or switching to Home, `UD3`, `UINV12`).
    pub fn close_overlays(ws: &Entity<Self>, window: &Window, cx: &mut App) {
        if let Some(router) = KeyTargetRouter::for_window(window, cx) {
            router.update(cx, |router, _| {
                router.close_instruments();
            });
        }
        let (menu_bar, toolbar, erc_bar, instruments) = {
            let Some(sheet) = &ws.read(cx).sheet else {
                return;
            };
            (
                sheet.menu_bar.clone(),
                sheet.toolbar.clone(),
                sheet.erc_bar.clone(),
                sheet.instruments.clone(),
            )
        };
        menu_bar.update(cx, |bar, cx| bar.close(cx));
        toolbar.update(cx, |bar, cx| bar.close_popovers(cx));
        erc_bar.update(cx, |bar, cx| bar.dismiss(cx));
        instruments.update(cx, |layer, _| layer.cancel_drag());
        ws.update(cx, |ws, _| {
            if let Some(sheet) = &mut ws.sheet {
                sheet.splitter_drag = None;
            }
        });
    }

    pub fn focus_handle(&self) -> Option<&FocusHandle> {
        self.sheet.as_ref().map(|sheet| &sheet.focus_handle)
    }

    pub fn menu_bar(&self) -> Option<&Entity<MenuBar>> {
        self.sheet.as_ref().map(|sheet| &sheet.menu_bar)
    }

    pub fn title_bar(&self) -> Option<&Entity<TitleBar>> {
        self.sheet.as_ref().map(|sheet| &sheet.title_bar)
    }

    pub fn toolbar(&self) -> Option<&Entity<Toolbar>> {
        self.sheet.as_ref().map(|sheet| &sheet.toolbar)
    }

    /// Live simulation controller (S3.1).
    pub fn sim_controller(&self) -> Option<&Entity<SimController>> {
        self.sheet.as_ref().map(|sheet| &sheet.sim_controller)
    }

    /// Status-bar ERC indicator (S3.1).
    pub fn erc_bar(&self) -> Option<&Entity<ErcBar>> {
        self.sheet.as_ref().map(|sheet| &sheet.erc_bar)
    }

    /// Bottom-dock simulation Results panel (S3.5).
    pub fn results_panel(&self) -> Option<&Entity<ResultsPanel>> {
        self.sheet.as_ref().map(|sheet| &sheet.results_panel)
    }

    pub fn instrument_strip(&self) -> Option<&Entity<InstrumentStrip>> {
        self.sheet.as_ref().map(|sheet| &sheet.strip)
    }

    /// `Place > Select` (V): the active sheet's select tool, through `SheetCanvas::set_tool`
    /// (`UINV14`). Focus moves to the sheet only when it is elsewhere (UQ14).
    fn select_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.action_enabled("place.select", cx) {
            return;
        }
        let Some(canvas) = self.canvas().cloned() else {
            return;
        };
        canvas.update(cx, |canvas, cx| canvas.set_tool(Tool::Select, cx));
        let focus = canvas.read(cx).focus_handle().clone();
        if !focus.contains_focused(window, cx) {
            window.focus(&focus, cx);
        }
    }

    /// `Place > Net Label` (L): activates the local net-label placement tool.
    fn place_net_label(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.action_enabled("place.net_label", cx) {
            return;
        }
        let Some(canvas) = self.canvas().cloned() else {
            return;
        };
        canvas.update(cx, |canvas, cx| canvas.set_tool(Tool::Label, cx));
        let focus = canvas.read(cx).focus_handle().clone();
        if !focus.contains_focused(window, cx) {
            window.focus(&focus, cx);
        }
    }

    /// `Place > Global Label` (Ctrl+L): activates the KiCad-style global label placement tool.
    fn place_global_label(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.action_enabled("place.global_label", cx) {
            return;
        }
        let Some(canvas) = self.canvas().cloned() else {
            return;
        };
        canvas.update(cx, |canvas, cx| canvas.set_tool(Tool::GlobalLabel, cx));
        let focus = canvas.read(cx).focus_handle().clone();
        if !focus.contains_focused(window, cx) {
            window.focus(&focus, cx);
        }
    }

    pub fn instrument_layer(&self) -> Option<&Entity<InstrumentLayer>> {
        self.sheet.as_ref().map(|sheet| &sheet.instruments)
    }

    /// Mounted floating oscilloscope view (`XSC1`), if open (`S3.3`, `S3.6`).
    pub fn oscilloscope_view(&self) -> Option<&Entity<OscilloscopeView>> {
        self.sheet
            .as_ref()
            .and_then(|sheet| sheet.scope_view.as_ref())
    }

    /// Mounted floating multimeter view (`XMM1`), if open (`S3.4`, `S3.6`).
    pub fn multimeter_view(&self) -> Option<&Entity<MultimeterView>> {
        self.sheet
            .as_ref()
            .and_then(|sheet| sheet.multimeter_view.as_ref())
    }

    /// Mounted floating Bode plotter view (`XBP1`), if open (`S3.4`, `S3.6`).
    pub fn bode_plotter_view(&self) -> Option<&Entity<BodePlotterView>> {
        self.sheet
            .as_ref()
            .and_then(|sheet| sheet.bode_view.as_ref())
    }

    pub fn tab_strip(&self) -> Option<&Entity<TabStrip>> {
        self.sheet.as_ref().map(|sheet| &sheet.tab_strip)
    }

    pub fn panel(&self, panel: Panel) -> Option<&Entity<StubPanel>> {
        self.sheet
            .as_ref()
            .map(|sheet| &sheet.panels[panel as usize])
    }

    pub fn command_state(&self) -> Option<&Entity<CommandState>> {
        self.sheet.as_ref().map(|sheet| &sheet.state)
    }

    /// The chosen dock layout.
    pub fn docks(&self) -> Option<DockLayout> {
        self.sheet.as_ref().map(|sheet| sheet.docks)
    }

    /// Pending launch-time recovery entries awaiting user action (`UD9`).
    pub fn pending_recovery(&self) -> &[RecoveryEntry] {
        self.sheet
            .as_ref()
            .map_or(&[], |sheet| sheet.pending_recovery.as_slice())
    }

    /// Whether the autosave timer is currently armed (`UINV9`).
    pub fn has_active_autosave_timer(&self) -> bool {
        self.sheet
            .as_ref()
            .is_some_and(|sheet| sheet.recovery.has_active_timer())
    }

    /// Re-syncs the autosave timer after `Prefs::autosave` changes (`UD14`, `UINV9`).
    pub fn sync_autosave_prefs(&mut self, cx: &mut Context<Self>) {
        if let Some(sheet) = &mut self.sheet {
            let docs = sheet.documents.clone();
            sheet.recovery.sync_prefs(&docs, cx);
        }
    }

    /// Records user input at the current executor clock to keep UK12's idle window accurate.
    pub fn record_user_input(&self, cx: &App) {
        if let Some(sheet) = &self.sheet {
            sheet.recovery.record_user_input(cx);
        }
    }

    #[cfg(test)]
    pub(crate) fn has_in_flight_autosave(&self) -> bool {
        self.sheet
            .as_ref()
            .is_some_and(|sheet| sheet.recovery.has_in_flight())
    }

    #[cfg(test)]
    pub(crate) fn in_flight_autosave_count(&self) -> usize {
        self.sheet
            .as_ref()
            .map_or(0, |sheet| sheet.recovery.in_flight_count())
    }

    #[cfg(test)]
    pub(crate) fn trigger_autosave_timer_now_for_test(&mut self, cx: &mut Context<Self>) {
        if let Some(sheet) = &mut self.sheet {
            let docs = sheet.documents.clone();
            let toast_layer = sheet.toast_layer.clone();
            sheet
                .recovery
                .trigger_due_now_for_test(&docs, &toast_layer, cx);
        }
    }

    #[cfg(test)]
    pub(crate) fn simulate_crash_for_test(&mut self) {
        if let Some(sheet) = &mut self.sheet {
            sheet.recovery.release_locks_for_test();
        }
    }

    pub(crate) fn on_autosave_timer(&mut self, generation: u64, cx: &mut Context<Self>) {
        if let Some(sheet) = &mut self.sheet {
            let docs = sheet.documents.clone();
            let toast_layer = sheet.toast_layer.clone();
            sheet.recovery.on_timer(generation, &docs, &toast_layer, cx);
        }
    }

    pub(crate) fn on_autosave_write_finished(
        &mut self,
        finished: WriteFinished,
        cx: &mut Context<Self>,
    ) {
        if let Some(sheet) = &mut self.sheet {
            let docs = sheet.documents.clone();
            let toast_layer = sheet.toast_layer.clone();
            sheet
                .recovery
                .on_write_finished(finished, &docs, &toast_layer, cx);
        }
    }

    pub(crate) fn on_autosave_delete_finished(&mut self, id: &str) {
        if let Some(sheet) = &mut self.sheet {
            sheet.recovery.on_delete_finished(id);
        }
    }

    /// Restores recovery entry `id` as a modified document bound to its original path (or untitled)
    /// (`UD9`, `UTC-recovery`).
    pub fn restore_recovery(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.bind_window_subscriptions(window, cx);
        let entry = {
            let Some(sheet) = &mut self.sheet else {
                return;
            };
            let Some(pos) = sheet.pending_recovery.iter().position(|e| e.id == id) else {
                return;
            };
            sheet.pending_recovery.remove(pos)
        };
        self.emit_recovery_offer_update(cx);
        self.begin_restore_entry(entry, window, cx);
    }

    /// Restores every pending launch-time recovery entry (`UD9`).
    pub fn restore_all_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bind_window_subscriptions(window, cx);
        let entries = {
            let Some(sheet) = &mut self.sheet else {
                return;
            };
            if sheet.pending_recovery.is_empty() {
                return;
            }
            std::mem::take(&mut sheet.pending_recovery)
        };
        cx.emit(WorkspaceEvent::RecoveryOfferCleared);
        for entry in entries {
            self.begin_restore_entry(entry, window, cx);
        }
    }

    /// Deletes both recovery files for entry `id` and removes it from the pending offer (`UD9`,
    /// `UTC-recovery`).
    pub fn discard_recovery(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(entry) = self.sheet.as_mut().and_then(|sheet| {
            let pos = sheet.pending_recovery.iter().position(|e| e.id == id)?;
            Some(sheet.pending_recovery.remove(pos))
        }) else {
            return;
        };
        let dir = entry
            .doc_path
            .parent()
            .map(Path::to_path_buf)
            .or_else(|| cx.try_global::<RecoveryDir>().map(|d| d.0.clone()));
        if let Some(dir) = dir
            && let Some(sheet) = &mut self.sheet
        {
            sheet.recovery.delete_discarded_entry(dir, entry.id, cx);
        }
        self.emit_recovery_offer_update(cx);
    }

    /// Deletes both recovery files for every pending launch-time entry (`UD9`).
    pub fn discard_all_recovery(&mut self, cx: &mut Context<Self>) {
        let entries = {
            let Some(sheet) = &mut self.sheet else {
                return;
            };
            if sheet.pending_recovery.is_empty() {
                return;
            }
            std::mem::take(&mut sheet.pending_recovery)
        };
        let fallback_dir = cx.try_global::<RecoveryDir>().map(|d| d.0.clone());
        if let Some(sheet) = &mut self.sheet {
            for entry in entries {
                if let Some(dir) = entry
                    .doc_path
                    .parent()
                    .map(Path::to_path_buf)
                    .or_else(|| fallback_dir.clone())
                {
                    sheet.recovery.delete_discarded_entry(dir, entry.id, cx);
                }
            }
        }
        cx.emit(WorkspaceEvent::RecoveryOfferCleared);
    }

    /// Dismisses the launch-time recovery dialog without deleting the recovery files (`UD9`).
    pub fn dismiss_recovery_offer(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        if sheet.pending_recovery.is_empty() {
            return;
        }
        sheet.pending_recovery.clear();
        cx.emit(WorkspaceEvent::RecoveryOfferCleared);
    }

    /// Restores a recovery card selected on the Home screen (`UD9`, `UD15`).
    ///
    /// Loads and locks the recovery copy off-thread before adding a tab or switching away from
    /// Home, so a corrupt/locked/conflicting recovery copy surfaces its error directly on Home
    /// with no Workspace flash and without opening the workspace-only modal `RecoveryDialog`.
    pub fn restore_entry_from_home(
        &mut self,
        entry: RecoveryEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bind_window_subscriptions(window, cx);
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        sheet.pending_recovery.retain(|e| e.id != entry.id);
        let library = sheet.library.clone();
        let doc_path = entry.doc_path.clone();
        let lock_dir = doc_path
            .parent()
            .map(Path::to_path_buf)
            .or_else(|| cx.try_global::<RecoveryDir>().map(|d| d.0.clone()));
        let entry_id = entry.id.clone();
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let Some(dir) = lock_dir else {
                        return RestoreOutcome::Failed(FileError::Read {
                            kind: std::io::ErrorKind::NotFound,
                            message: "missing recovery directory".to_owned(),
                        });
                    };
                    let lock = match recovery::try_lock_recovery_id(&dir, &entry_id) {
                        Ok(Some(file)) => file,
                        Ok(None) => return RestoreOutcome::LockedElsewhere,
                        Err(err) => return RestoreOutcome::Failed(FileError::from_read_io(err)),
                    };
                    match files::load_doc(&doc_path, &library) {
                        Ok(doc) => {
                            let prepared = PreparedTextCache::prepare(&doc);
                            RestoreOutcome::Loaded(Box::new(doc), Box::new(prepared), lock)
                        }
                        Err(err) => RestoreOutcome::Failed(err),
                    }
                })
                .await;
            let _ = this.update_in(cx, |ws, window, cx| {
                ws.finish_home_restore_result(entry, outcome, window, cx);
            });
        })
        .detach();
    }

    fn finish_home_restore_result(
        &mut self,
        entry: RecoveryEntry,
        outcome: RestoreOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match outcome {
            RestoreOutcome::Loaded(loaded_doc, prepared_text, lock) => {
                // Check dirty duplicate before adding a tab so conflicts stay on Home cleanly.
                if let RecoveryOrigin::Path(orig_path) = &entry.meta.origin {
                    let dup_dirty = self.sheet.as_ref().is_some_and(|sheet| {
                        sheet.documents.iter().any(|other| {
                            other
                                .read(cx)
                                .path()
                                .is_some_and(|p| files::paths_match(p, orig_path))
                                && self.document_has_unsaved_changes(other, cx)
                        })
                    });
                    if dup_dirty {
                        let conflict_path = orig_path.clone();
                        self.surface_file_error(
                            FileErrorReport {
                                title: "File already open with unsaved changes".into(),
                                path: Some(conflict_path.clone()),
                                rejected_paths: Vec::new(),
                                file_name: files::display_file_name(&conflict_path),
                                reason: "Save or close the open document before restoring its recovery copy.".into(),
                                detail: None,
                                error: FileError::AlreadyOpen(conflict_path),
                                actions: vec![ErrorAction::Cancel],
                            },
                            None,
                            cx,
                        );
                        cx.emit(WorkspaceEvent::RecentFilesChanged);
                        return;
                    }
                }
                let theme = theme::theme(cx);
                let placeholder_name: SharedString = match &entry.meta.origin {
                    RecoveryOrigin::Path(path) => Document::name_for_path(path),
                    RecoveryOrigin::Untitled => entry.meta.display_name.clone().into(),
                };
                let placeholder =
                    cx.new(|cx| Document::loading_named(None, placeholder_name, theme, cx));
                self.add_document(placeholder.clone(), window, cx);
                self.finish_restore_result(
                    &placeholder,
                    entry,
                    RestoreOutcome::Loaded(loaded_doc, prepared_text, lock),
                    window,
                    cx,
                );
            }
            RestoreOutcome::LockedElsewhere => {
                self.push_toast(
                    ToastKind::Warning,
                    "Recovery copy is open in another Omnia window",
                    None,
                    cx,
                );
                cx.emit(WorkspaceEvent::RecentFilesChanged);
            }
            RestoreOutcome::Failed(err) => {
                let display_name: SharedString = match &entry.meta.origin {
                    RecoveryOrigin::Path(path) => files::display_file_name(path),
                    RecoveryOrigin::Untitled => entry.meta.display_name.clone().into(),
                };
                let detail = match err.detail() {
                    Some(inner) => {
                        format!("Recovery file: {}\n{}", entry.doc_path.display(), inner)
                    }
                    None => format!("Recovery file: {}", entry.doc_path.display()),
                };
                self.surface_file_error(
                    FileErrorReport {
                        title: "Could not restore recovery copy".into(),
                        path: None,
                        rejected_paths: Vec::new(),
                        file_name: display_name,
                        reason: err.reason().into(),
                        detail: Some(detail.into()),
                        error: err,
                        actions: vec![ErrorAction::Cancel],
                    },
                    None,
                    cx,
                );
                cx.emit(WorkspaceEvent::RecentFilesChanged);
            }
        }
    }

    /// Discards a recovery card selected on the Home screen (`UD9`, `UD15`).
    pub fn discard_recovery_entry_from_home(
        &mut self,
        entry: RecoveryEntry,
        cx: &mut Context<Self>,
    ) {
        if let Some(sheet) = &mut self.sheet {
            sheet.pending_recovery.retain(|e| e.id != entry.id);
        }
        let dir = entry
            .doc_path
            .parent()
            .map(Path::to_path_buf)
            .or_else(|| cx.try_global::<RecoveryDir>().map(|d| d.0.clone()));
        if let Some(dir) = dir
            && let Some(sheet) = &mut self.sheet
        {
            sheet.recovery.delete_discarded_entry(dir, entry.id, cx);
        }
    }

    /// Opens a bundled template as a new untitled document (`UD15`).
    pub fn open_template(
        &mut self,
        title: SharedString,
        bytes: &[u8],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bind_window_subscriptions(window, cx);
        let Some(sheet) = &self.sheet else {
            return;
        };
        let library = sheet.library.clone();
        match files::load_doc_from_bytes(bytes, &library) {
            Ok(doc) => {
                let doc_entity = cx.new(|_| doc);
                self.open_doc(doc_entity, None, title, window, cx);
            }
            Err(err) => {
                self.surface_file_error(
                    FileErrorReport {
                        title: err.dialog_title().into(),
                        path: None,
                        rejected_paths: Vec::new(),
                        file_name: title,
                        reason: err.reason().into(),
                        detail: err.detail().map(Into::into),
                        error: err,
                        actions: vec![ErrorAction::Cancel],
                    },
                    None,
                    cx,
                );
            }
        }
    }

    fn emit_recovery_offer_update(&self, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        if sheet.pending_recovery.is_empty() {
            cx.emit(WorkspaceEvent::RecoveryOfferCleared);
        } else {
            cx.emit(WorkspaceEvent::RecoveryOffer(
                sheet.pending_recovery.clone(),
            ));
        }
    }

    fn reinsert_pending_recovery(&mut self, entry: RecoveryEntry, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        if sheet.pending_recovery.iter().any(|e| e.id == entry.id) {
            return;
        }
        sheet.pending_recovery.push(entry);
        sheet.pending_recovery.sort_by(|a, b| {
            b.meta
                .saved_at
                .cmp(&a.meta.saved_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        self.emit_recovery_offer_update(cx);
    }

    fn begin_restore_entry(
        &mut self,
        entry: RecoveryEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let theme = theme::theme(cx);
        let library = sheet.library.clone();
        let placeholder_name: SharedString = match &entry.meta.origin {
            RecoveryOrigin::Path(path) => Document::name_for_path(path),
            RecoveryOrigin::Untitled => entry.meta.display_name.clone().into(),
        };
        let placeholder = cx.new(|cx| Document::loading_named(None, placeholder_name, theme, cx));
        self.add_document(placeholder.clone(), window, cx);

        let doc_path = entry.doc_path.clone();
        let lock_dir = doc_path
            .parent()
            .map(Path::to_path_buf)
            .or_else(|| cx.try_global::<RecoveryDir>().map(|d| d.0.clone()));
        let entry_id = entry.id.clone();
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let Some(dir) = lock_dir else {
                        return RestoreOutcome::Failed(FileError::Read {
                            kind: std::io::ErrorKind::NotFound,
                            message: "missing recovery directory".to_owned(),
                        });
                    };
                    let lock = match recovery::try_lock_recovery_id(&dir, &entry_id) {
                        Ok(Some(file)) => file,
                        Ok(None) => return RestoreOutcome::LockedElsewhere,
                        Err(err) => return RestoreOutcome::Failed(FileError::from_read_io(err)),
                    };
                    match files::load_doc(&doc_path, &library) {
                        Ok(doc) => {
                            let prepared = PreparedTextCache::prepare(&doc);
                            RestoreOutcome::Loaded(Box::new(doc), Box::new(prepared), lock)
                        }
                        Err(err) => RestoreOutcome::Failed(err),
                    }
                })
                .await;
            let _ = this.update_in(cx, |ws, window, cx| {
                ws.finish_restore_result(&placeholder, entry, outcome, window, cx);
            });
        })
        .detach();
    }

    fn finish_restore_result(
        &mut self,
        doc_handle: &Entity<Document>,
        entry: RecoveryEntry,
        outcome: RestoreOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(idx) = self
            .sheet
            .as_ref()
            .and_then(|sheet| sheet.documents.iter().position(|d| d == doc_handle))
        else {
            return;
        };

        match outcome {
            RestoreOutcome::Loaded(loaded_doc, prepared_text, lock) => {
                let (target_path, name, camera) = match &entry.meta.origin {
                    RecoveryOrigin::Path(orig_path) => {
                        let existing_idx = self.sheet.as_ref().and_then(|sheet| {
                            sheet.documents.iter().position(|other| {
                                other != doc_handle
                                    && other
                                        .read(cx)
                                        .path()
                                        .is_some_and(|p| files::paths_match(p, orig_path))
                            })
                        });
                        if let Some(dup_idx) = existing_idx {
                            let dup_dirty = self.sheet.as_ref().is_some_and(|sheet| {
                                self.document_has_unsaved_changes(&sheet.documents[dup_idx], cx)
                            });
                            if dup_dirty {
                                let conflict_path = orig_path.clone();
                                self.remove_document_at(idx, window, cx);
                                self.surface_file_error(
                                    FileErrorReport {
                                        title: "File already open with unsaved changes".into(),
                                        path: Some(conflict_path.clone()),
                                        rejected_paths: Vec::new(),
                                        file_name: files::display_file_name(&conflict_path),
                                        reason: "Save or close the open document before restoring its recovery copy.".into(),
                                        detail: None,
                                        error: FileError::AlreadyOpen(conflict_path),
                                        actions: vec![ErrorAction::Cancel],
                                    },
                                    None,
                                    cx,
                                );
                                self.reinsert_pending_recovery(entry, cx);
                                return;
                            }
                            self.remove_document_at(dup_idx, window, cx);
                        }
                        let camera = cx
                            .try_global::<RecentFiles>()
                            .and_then(|recent| find_recent_entry(recent, orig_path))
                            .and_then(|recent_entry| recent_entry.camera(Bounds::default()).ok())
                            .unwrap_or_else(|| Camera::new(Pt::ZERO, 1.0, Bounds::default()));
                        (
                            Some(orig_path.clone()),
                            Document::name_for_path(orig_path),
                            camera,
                        )
                    }
                    RecoveryOrigin::Untitled => {
                        let target_name = entry.meta.display_name.clone();
                        let existing_idx = self.sheet.as_ref().and_then(|sheet| {
                            sheet.documents.iter().position(|other| {
                                other != doc_handle && other.read(cx).name().as_ref() == target_name
                            })
                        });
                        let assigned_name = if let Some(dup_idx) = existing_idx {
                            let pristine = self.sheet.as_ref().is_some_and(|sheet| {
                                is_pristine_untitled(sheet.documents[dup_idx].read(cx), cx)
                            });
                            if pristine {
                                self.remove_document_at(dup_idx, window, cx);
                                target_name
                            } else {
                                let mut next_num = self
                                    .sheet
                                    .as_ref()
                                    .map_or(1, |sheet| sheet.next_untitled)
                                    .max(parse_untitled_number(&target_name).unwrap_or(1));
                                loop {
                                    let candidate = Document::untitled_name(next_num);
                                    let taken = self.sheet.as_ref().is_some_and(|sheet| {
                                        sheet.documents.iter().any(|other| {
                                            other != doc_handle
                                                && other.read(cx).name().as_ref()
                                                    == candidate.as_ref()
                                        })
                                    });
                                    if !taken {
                                        break candidate.to_string();
                                    }
                                    next_num = next_num.saturating_add(1);
                                }
                            }
                        } else {
                            target_name
                        };
                        if let Some(num) = parse_untitled_number(&assigned_name)
                            && let Some(sheet) = &mut self.sheet
                        {
                            sheet.next_untitled = sheet.next_untitled.max(num.saturating_add(1));
                        }
                        (
                            None,
                            assigned_name.into(),
                            Camera::new(Pt::ZERO, 1.0, Bounds::default()),
                        )
                    }
                };

                let theme = theme::theme(cx);
                let doc_entity = cx.new(|_| *loaded_doc);
                let cursor = doc_entity.read(cx).history_cursor();
                doc_handle.update(cx, |doc, cx| {
                    doc.finish_recovering_prepared(
                        RecoveredDoc {
                            doc: doc_entity,
                            path: target_path,
                            name,
                            camera,
                            theme,
                            prepared_text: Some(*prepared_text),
                        },
                        cx,
                    );
                });
                let wiring_prefs = validated_wiring_prefs(cx);
                let render_prefs = validated_render_prefs(cx);
                let recovered_canvas = doc_handle.read(cx).canvas().clone();
                sync_canvas_wiring_prefs(&recovered_canvas, wiring_prefs, cx);
                sync_canvas_render_prefs(&recovered_canvas, render_prefs, cx);

                let Some(current_idx) = self
                    .sheet
                    .as_ref()
                    .and_then(|sheet| sheet.documents.iter().position(|d| d == doc_handle))
                else {
                    return;
                };
                if let Some(sheet) = &mut self.sheet {
                    let docs = sheet.documents.clone();
                    sheet.recovery.adopt_recovered(
                        doc_handle.entity_id(),
                        entry.id,
                        cursor,
                        lock,
                        &docs,
                        cx,
                    );
                }
                let is_active = self
                    .sheet
                    .as_ref()
                    .is_some_and(|sheet| sheet.active == Some(current_idx));
                if is_active {
                    self.apply_active_index(Some(current_idx), window, cx);
                } else {
                    self.sync_active_ui(Some(window), cx);
                }
            }
            RestoreOutcome::LockedElsewhere => {
                self.remove_document_at(idx, window, cx);
                self.push_toast(
                    ToastKind::Warning,
                    "Recovery copy is open in another Omnia window",
                    None,
                    cx,
                );
            }
            RestoreOutcome::Failed(err) => {
                doc_handle.update(cx, |doc, cx| doc.fail_loading(err.clone(), cx));
                let display_name: SharedString = match &entry.meta.origin {
                    RecoveryOrigin::Path(path) => files::display_file_name(path),
                    RecoveryOrigin::Untitled => entry.meta.display_name.clone().into(),
                };
                let detail = match err.detail() {
                    Some(inner) => {
                        format!("Recovery file: {}\n{}", entry.doc_path.display(), inner)
                    }
                    None => format!("Recovery file: {}", entry.doc_path.display()),
                };
                self.remove_document_at(idx, window, cx);
                self.surface_file_error(
                    FileErrorReport {
                        title: "Could not restore recovery copy".into(),
                        path: None,
                        rejected_paths: Vec::new(),
                        file_name: display_name,
                        reason: err.reason().into(),
                        detail: Some(detail.into()),
                        error: err,
                        actions: vec![ErrorAction::Cancel],
                    },
                    None,
                    cx,
                );
                self.reinsert_pending_recovery(entry, cx);
            }
        }
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    fn text_only() -> gpui::Div {
        div()
            .p_4()
            .gap_2()
            .flex()
            .flex_col()
            .child(
                div()
                    .font_family("Inter")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(17.0))
                    .child("Omnia — Inter SemiBold 17 px"),
            )
            .child(
                div()
                    .font_family("Source Code Pro")
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(13.0))
                    .child("grid 2.54  zoom 100% — Source Code Pro Medium 13 px"),
            )
    }
}

fn theme_choice(cx: &App) -> theme::ThemeChoice {
    cx.try_global::<ActiveTheme>()
        .map_or_else(Default::default, |active| active.choice)
}

/// Returns validated [`WiringPrefs`] from global [`Prefs`], falling back to `WK10` defaults
/// when absent or invalid (`UD14`, `WD12`, `WK10`).
fn validated_wiring_prefs(cx: &App) -> WiringPrefs {
    cx.try_global::<Prefs>()
        .and_then(|prefs| prefs.validate().ok())
        .unwrap_or_default()
}

/// Returns validated simulator defaults `(EngineChoice, SolverOptions)` from global [`Prefs`]
/// (`SQ6`, `SK2`, `S4.3`).
fn validated_simulator_prefs(cx: &App) -> (EngineChoice, SolverOptions) {
    let Some(prefs) = cx.try_global::<Prefs>() else {
        return (EngineChoice::default(), SolverOptions::INTERACTIVE);
    };
    let engine = prefs.simulator.engine.into();
    let options = prefs
        .simulator
        .to_solver_options()
        .unwrap_or(SolverOptions::INTERACTIVE);
    (engine, options)
}

/// Pushes `prefs` onto `canvas` only when its current [`WiringPrefs`] differ, avoiding
/// unnecessary overlay or view updates (`UINV2`, `UB3`, `WD12`).
fn sync_canvas_wiring_prefs(canvas: &Entity<SheetCanvas>, prefs: WiringPrefs, cx: &mut App) {
    if canvas.read(cx).wiring_prefs() != prefs {
        canvas.update(cx, |canvas, cx| canvas.set_wiring_prefs(prefs, cx));
    }
}

/// Whether the part dropdowns show descriptions (U6.3; on without a `Prefs` global).
pub(crate) fn part_descriptions_pref(cx: &App) -> bool {
    cx.try_global::<Prefs>()
        .is_none_or(|prefs| prefs.wiring.part_descriptions)
}

#[derive(Clone, Copy, Default)]
struct RenderPrefs {
    always_draw_sprites: bool,
    wire_hops: bool,
    /// Layer visibility (UD22, T8.2): every layer on without a `Prefs` global.
    layers: LayerVisibility,
}

/// Returns the user's rendering preferences from global [`Prefs`] (`K9`, `WK11`, `UD14`).
fn validated_render_prefs(cx: &App) -> RenderPrefs {
    cx.try_global::<Prefs>()
        .map(|prefs| RenderPrefs {
            always_draw_sprites: prefs.always_draw_sprites,
            wire_hops: prefs.wire_hops,
            layers: prefs.visibility.layers(),
        })
        .unwrap_or_default()
}

/// Pushes render preferences onto `canvas` only when they differ, avoiding unnecessary sheet
/// repaints on unrelated preference changes (`UINV2`, `UB3`, `INV11`).
fn sync_canvas_render_prefs(canvas: &Entity<SheetCanvas>, prefs: RenderPrefs, cx: &mut App) {
    let differs = {
        let canvas_ref = canvas.read(cx);
        canvas_ref.always_draw_sprites() != prefs.always_draw_sprites
            || canvas_ref.wire_hops() != prefs.wire_hops
            || canvas_ref.layer_visibility() != prefs.layers
    };
    if differs {
        canvas.update(cx, |canvas, cx| {
            if canvas.always_draw_sprites() != prefs.always_draw_sprites {
                canvas.set_always_draw_sprites(prefs.always_draw_sprites, cx);
            }
            if canvas.wire_hops() != prefs.wire_hops {
                canvas.set_wire_hops(prefs.wire_hops, cx);
            }
            if canvas.layer_visibility() != prefs.layers {
                canvas.set_layer_visibility(prefs.layers, cx);
            }
        });
    }
}

fn find_recent_entry<'a>(recent: &'a RecentFiles, path: &Path) -> Option<&'a RecentEntry> {
    recent.get(path).or_else(|| {
        recent
            .entries()
            .iter()
            .find(|e| files::paths_match(&e.path, path))
    })
}

fn capture_camera_state(canvas: &SheetCanvas) -> (Pt, f64) {
    let camera = canvas.camera();
    let viewport = canvas.viewport();
    let center_px = point(
        f64::from(viewport.origin.x) + f64::from(viewport.size.width) / 2.0,
        f64::from(viewport.origin.y) + f64::from(viewport.size.height) / 2.0,
    );
    (camera.screen_to_world(center_px), camera.zoom())
}

/// App-scoped coordinator serializing all `recent.ron` writes across windows and tracking which
/// revision reached disk so an older background write never overwrites a newer preview or a
/// close/Quit flush (`UD7`, `UD10`, `U4.6`).
#[derive(Default)]
struct RecentSaver {
    io_lock: Arc<Mutex<()>>,
    latest_rev: Arc<AtomicU64>,
    saved_rev: Arc<AtomicU64>,
    worker_done_rev: u64,
    pending: Option<(PathBuf, RecentFiles)>,
    task: Option<Task<()>>,
}

impl Global for RecentSaver {}

pub(crate) fn write_recent_revision_locked_with(
    rev: u64,
    path: &Path,
    snapshot: &RecentFiles,
    io_lock: &Mutex<()>,
    latest_rev: &AtomicU64,
    saved_rev: &AtomicU64,
    save: impl FnOnce(&Path, &RecentFiles) -> Result<(), PersistError>,
) -> Result<bool, PersistError> {
    let _guard = io_lock.lock().unwrap_or_else(|e| e.into_inner());
    if rev < latest_rev.load(Ordering::Acquire) || rev <= saved_rev.load(Ordering::Acquire) {
        return Ok(false);
    }
    save(path, snapshot)?;
    saved_rev.fetch_max(rev, Ordering::AcqRel);
    Ok(true)
}

pub(crate) fn write_recent_revision_locked(
    rev: u64,
    path: &Path,
    snapshot: &RecentFiles,
    io_lock: &Mutex<()>,
    latest_rev: &AtomicU64,
    saved_rev: &AtomicU64,
) -> Result<bool, PersistError> {
    write_recent_revision_locked_with(
        rev,
        path,
        snapshot,
        io_lock,
        latest_rev,
        saved_rev,
        |p, s| s.save(p),
    )
}

fn stage_recent_save(path: PathBuf, snapshot: RecentFiles, cx: &mut App) -> bool {
    let saver = cx.default_global::<RecentSaver>();
    saver.latest_rev.fetch_add(1, Ordering::AcqRel);
    saver.pending = Some((path, snapshot));
    saver.task.is_none()
}

/// Synchronously flushes the latest pending `RecentFiles` revision to disk under `io_lock`,
/// preventing any stale background write from overwriting a newer preview on Quit (`UD7`, `U4.6`).
pub(crate) fn flush_pending_recent_save(cx: &mut App) {
    let Some((io_lock, latest_rev, saved_rev, pending)) =
        cx.try_global::<RecentSaver>().map(|saver| {
            (
                Arc::clone(&saver.io_lock),
                Arc::clone(&saver.latest_rev),
                Arc::clone(&saver.saved_rev),
                saver.pending.clone(),
            )
        })
    else {
        return;
    };
    let latest = latest_rev.load(Ordering::Acquire);
    if latest == 0 || saved_rev.load(Ordering::Acquire) >= latest {
        return;
    }
    let resolved = pending.or_else(|| {
        let path = cx.try_global::<RecentFilesPath>().map(|p| p.0.clone())?;
        let snapshot = cx.try_global::<RecentFiles>().cloned()?;
        Some((path, snapshot))
    });
    if let Some((path, snapshot)) = resolved {
        let wrote = write_recent_revision_locked(
            latest,
            &path,
            &snapshot,
            &io_lock,
            &latest_rev,
            &saved_rev,
        );
        if wrote.is_ok()
            && saved_rev.load(Ordering::Acquire) >= latest_rev.load(Ordering::Acquire)
            && cx.has_global::<RecentSaver>()
        {
            cx.global_mut::<RecentSaver>().pending = None;
        }
    }
}

fn persist_recent_if_configured(cx: &mut App) {
    let Some(path) = cx
        .try_global::<RecentFilesPath>()
        .map(|store| store.0.clone())
    else {
        return;
    };
    let Some(snapshot) = cx.try_global::<RecentFiles>().cloned() else {
        return;
    };
    if !stage_recent_save(path, snapshot, cx) {
        return;
    }
    let task = cx.spawn(async move |cx| {
        loop {
            let job = cx.update(|cx| {
                let (latest, saved, worker_done_rev, pending, io_lock, latest_rev, saved_rev) = {
                    let saver = cx.try_global::<RecentSaver>()?;
                    (
                        saver.latest_rev.load(Ordering::Acquire),
                        saver.saved_rev.load(Ordering::Acquire),
                        saver.worker_done_rev,
                        saver.pending.clone(),
                        Arc::clone(&saver.io_lock),
                        Arc::clone(&saver.latest_rev),
                        Arc::clone(&saver.saved_rev),
                    )
                };
                if saved >= latest || worker_done_rev >= latest {
                    let saver = cx.global_mut::<RecentSaver>();
                    if saved >= latest {
                        saver.pending = None;
                    }
                    saver.task = None;
                    return None;
                }
                let resolved = pending.or_else(|| {
                    let path = cx.try_global::<RecentFilesPath>().map(|p| p.0.clone())?;
                    let snapshot = cx.try_global::<RecentFiles>().cloned()?;
                    Some((path, snapshot))
                });
                match resolved {
                    Some((path, snapshot)) => {
                        Some((latest, path, snapshot, io_lock, latest_rev, saved_rev))
                    }
                    None => {
                        let saver = cx.global_mut::<RecentSaver>();
                        saver.worker_done_rev = saver.worker_done_rev.max(latest);
                        saver.task = None;
                        None
                    }
                }
            });
            let Some((rev, path, snapshot, io_lock, latest_rev, saved_rev)) = job else {
                break;
            };
            let _ = cx
                .background_executor()
                .spawn(async move {
                    write_recent_revision_locked(
                        rev,
                        &path,
                        &snapshot,
                        &io_lock,
                        &latest_rev,
                        &saved_rev,
                    )
                })
                .await;
            cx.update(|cx| {
                if cx.has_global::<RecentSaver>() {
                    let saver = cx.global_mut::<RecentSaver>();
                    saver.worker_done_rev = saver.worker_done_rev.max(rev);
                }
            });
        }
    });
    cx.global_mut::<RecentSaver>().task = Some(task);
}

enum RestoreOutcome {
    Loaded(Box<Doc>, Box<PreparedTextCache>, File),
    LockedElsewhere,
    Failed(FileError),
}

fn is_pristine_untitled(doc: &Document, cx: &App) -> bool {
    doc.path().is_none()
        && doc.state() == DocState::Ready
        && !doc.is_modified(cx)
        && doc.part_count(cx) == 0
        && doc.net_count(cx) == 0
        && !doc.can_undo(cx)
        && !doc.can_redo(cx)
}

fn parse_untitled_number(name: &str) -> Option<u32> {
    name.strip_prefix("Untitled ")?.trim().parse::<u32>().ok()
}

fn register_mouse_input_capture<E: gpui::MouseEvent>(
    window: &mut Window,
    clock: &Rc<Cell<Option<Instant>>>,
) {
    let clock = clock.clone();
    window.on_mouse_event(move |_: &E, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            clock.set(Some(cx.background_executor().now()));
        }
    });
}

/// The Toolbox's splitter, or the bottom dock's for any other panel (the Agent dock has none).
fn splitter(panel: Panel, cx: &mut Context<Workspace>) -> Splitter {
    let (splitter, label, dragged) = if panel == Panel::Toolbox {
        (
            Splitter::vertical("splitter-toolbox"),
            "Toolbox splitter",
            DraggedSplitter::Toolbox,
        )
    } else {
        (
            Splitter::horizontal("splitter-bottom"),
            "Bottom dock splitter",
            DraggedSplitter::Bottom,
        )
    };
    splitter
        .aria_label(label)
        .on_drag_start(cx.listener(move |this, _, _, _| this.start_splitter_drag(dragged)))
        .on_drag(cx.listener(move |this, event: &SplitterDragEvent, _, cx| {
            this.drag_splitter(panel, f32::from(event.delta), cx);
        }))
        .on_drag_end(cx.listener(move |this, _, _, _| this.end_splitter_drag(dragged)))
}

fn cached_panel(panel: &Entity<StubPanel>) -> impl IntoElement {
    panel
        .clone()
        .cached(StyleRefinement::default().flex_1().min_w_0().h_full())
}

struct DispatchGuard(Rc<Cell<bool>>);

impl Drop for DispatchGuard {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// Guard the shared canvas actions on the workspace path (UINV5). A menu dispatch
/// bubbles here when focus is in the chrome, so route it to the sheet's own listener.
fn canvas_action<A: gpui::Action>(
    root: gpui::Div,
    sheet: &Sheet,
    id: &str,
    focus_sheet: bool,
) -> gpui::Div {
    let enabled = actions::action_spec(id).unwrap().enabled;
    let state = sheet.state.clone();
    let canvas_capture = sheet.canvas.as_ref().map(Entity::downgrade);
    let canvas_bubble = sheet.canvas.as_ref().map(Entity::downgrade);
    let dispatching = Rc::new(Cell::new(false));
    root.capture_action(move |_: &A, _, cx| {
        let editing_label = canvas_capture
            .as_ref()
            .and_then(|canvas| canvas.upgrade())
            .is_some_and(|canvas| canvas.read(cx).is_editing_label(cx));
        if !enabled(state.read(cx)) || editing_label {
            cx.stop_propagation();
        }
    })
    .on_action(move |action: &A, window, cx| {
        if dispatching.get() {
            return;
        }
        let Some(canvas) = canvas_bubble.as_ref().and_then(|canvas| canvas.upgrade()) else {
            return;
        };
        if canvas.read(cx).is_editing_label(cx) {
            return;
        }
        let focus = canvas.read(cx).focus_handle().clone();
        // If focus is already inside the canvas, the action already traversed its
        // listeners without being handled; re-dispatching would recurse endlessly.
        if focus.contains_focused(window, cx) {
            return;
        }
        dispatching.set(true);
        let _guard = DispatchGuard(dispatching.clone());
        // Starting a tool from the toolbar restores the sheet's single-key context (UQ14).
        if focus_sheet {
            window.focus(&focus, cx);
        }
        focus.dispatch_action(action, window, cx);
    })
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        if let Some(remaining) = self.frames_remaining {
            self.frames_remaining = NonZeroU64::new(remaining.get() - 1);
            if self.frames_remaining.is_some() {
                window.request_animation_frame();
            } else {
                // At this pin next-frame callbacks run before the following draw, so the
                // final render has been presented before we quit. No timer estimates.
                window.on_next_frame(|_, cx| cx.quit());
            }
        }
        let root = div()
            .size_full()
            .bg(theme::color(active.bg_backdrop))
            .text_color(theme::color(active.text_primary))
            .flex()
            .flex_col();
        if self.sheet.is_none() {
            return root
                .bg(theme::color(active.stage_paper))
                .text_color(theme::color(active.stage_ink))
                .child(Self::text_only());
        }
        self.bind_window_subscriptions(window, cx);
        let sheet = self.sheet.as_mut().expect("checked above");

        let viewport = window.viewport_size();
        let inset = if cfg!(target_os = "linux") {
            f32::from(window.client_inset().unwrap_or_default()) * 2.0
        } else {
            0.0
        };
        sheet.area = dock_area((
            f32::from(viewport.width) - inset,
            f32::from(viewport.height) - inset,
        ));
        let ResolvedDocks {
            toolbox,
            bottom,
            agent,
        } = sheet.docks.resolve(sheet.area);
        let was = std::mem::replace(&mut sheet.drawn, (toolbox.is_some(), agent));
        for (left, is_toolbox) in [(was.0 && toolbox.is_none(), true), (was.1 && !agent, false)] {
            if left {
                cx.defer_in(window, move |this, window, cx| {
                    this.side_dock_left(is_toolbox, window, cx)
                });
            }
        }
        // The dock is back on screen: its tree catches up before it is drawn.
        if sheet.tree_stale && sheet.window_visible && toolbox.is_some() {
            self.feed_tree(cx);
        }
        let sheet = self.sheet.as_mut().expect("checked above");
        if sheet.agent_stale && sheet.window_visible && agent {
            sheet.agent_stale = false;
            sheet.agent_panel.update(cx, |panel, cx| panel.refresh(cx));
        }
        if toolbox.is_none() {
            sheet.tree_left_screen();
        }
        // A dock the window became too small for takes its splitter along mid-drag (11.6.2).
        let drawn = match sheet.splitter_drag {
            Some(DraggedSplitter::Toolbox | DraggedSplitter::Inspector) => toolbox.is_some(),
            Some(DraggedSplitter::Bottom) => bottom.is_some(),
            None => false,
        };
        if !drawn {
            sheet.splitter_drag = None;
        }

        let loading_name = sheet.active.and_then(|idx| {
            let doc = sheet.documents.get(idx)?.read(cx);
            (doc.state() == DocState::Loading).then(|| doc.name().clone())
        });
        let sheet_focus_visible = sheet.canvas.as_ref().is_some_and(|canvas| {
            canvas.read(cx).focus_handle().is_focused(window) && window.last_input_was_keyboard()
        });
        let inspector_for_sheet = sheet.inspector.clone();
        let sheet_area = div()
            .id("sheet-area")
            .debug_selector(|| "sheet-area".to_owned())
            .capture_any_mouse_down(move |event, window, cx| {
                if event.button == gpui::MouseButton::Left {
                    inspector_for_sheet.update(cx, |inspector, cx| {
                        inspector.flush_valid_drafts(Some(window), cx);
                    });
                }
            })
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded(px(SHEET_RADIUS))
            .overflow_hidden()
            .when_some(loading_name, |area, name| {
                area.bg(theme::color(active.stage_paper))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .id("sheet-loading")
                            .debug_selector(|| "sheet-loading".to_owned())
                            .font_family("Inter")
                            .text_size(px(14.0))
                            .text_color(theme::color(active.stage_ink))
                            .child(format!("Loading {name}\u{2026}")),
                    )
            })
            .when_some(sheet.canvas.clone(), |area, canvas| {
                // Mount the static CachedSheet BEFORE the dynamic SheetCanvas/OverlayView as flat
                // sibling `.cached()` views (never nested): `CachedSheet` paints beneath the
                // overlay and stays off the overlay's dirty path so GPUI's cache-miss
                // `window.refreshing` never repaints the static sheet on overlay updates (D7, INV11).
                let static_sheet = canvas.read(cx).static_sheet_view(cx);
                let fill = StyleRefinement::default()
                    .absolute()
                    .top(px(0.0))
                    .right(px(0.0))
                    .bottom(px(0.0))
                    .left(px(0.0));
                area.when_some(static_sheet, |area, sheet_view| {
                    area.child(sheet_view.cached(fill.clone()))
                })
                .child(canvas.cached(fill))
            })
            .when(sheet_focus_visible, |area| {
                area.child(
                    div()
                        .id("sheet-focus-ring")
                        .debug_selector(|| "sheet-focus-ring".to_owned())
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .rounded(px(SHEET_RADIUS))
                        .border_2()
                        .border_color(theme::color(active.focus_ring)),
                )
            })
            .child(
                sheet.instruments.clone().cached(
                    StyleRefinement::default()
                        .absolute()
                        .top(px(0.0))
                        .right(px(0.0))
                        .bottom(px(0.0))
                        .left(px(0.0)),
                ),
            )
            .child(
                sheet.toast_layer.clone().cached(
                    StyleRefinement::default()
                        .absolute()
                        .top(px(12.0))
                        .right(px(12.0))
                        .bottom(px(12.0))
                        .left(px(12.0)),
                ),
            );
        let top = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .w_full()
            .when_some(toolbox, |row, width| {
                let toolbox = div()
                    .flex_none()
                    .w(px(width))
                    .h_full()
                    .child(cached_panel(&sheet.panels[Panel::Toolbox as usize]));
                // The stub has no controls. Tests can mount a focused node in its dock.
                #[cfg(test)]
                let toolbox = toolbox.when_some(sheet.toolbox_focus.as_ref(), |dock, focus| {
                    dock.track_focus(focus)
                        .key_context(actions::KeyContext::Panel.as_str())
                });
                row.child(toolbox).child(splitter(Panel::Toolbox, cx))
            })
            .child(sheet_area);
        let docks = sheet.docks;
        let left = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(top)
            .when_some(bottom, |column, height| {
                column.child(splitter(Panel::Spreadsheet, cx)).child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_none()
                        .gap(px(BOTTOM_PANEL_GAP))
                        .w_full()
                        .h(px(height))
                        .when(docks.spreadsheet, |row| {
                            row.child(cached_panel(&sheet.panels[Panel::Spreadsheet as usize]))
                        })
                        .when(docks.results, |row| {
                            row.child(cached_panel(&sheet.panels[Panel::Results as usize]))
                        }),
                )
            });
        let body = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .w_full()
            .mt(px(SHEET_TOP_GAP))
            .px(px(EDGE_INSET))
            .gap(px(STRIP_GAP))
            .child(left)
            // Its gap is the row's (UK18).
            .when(agent, |row| {
                row.child(
                    div()
                        .flex_none()
                        .w(px(AGENT_WIDTH))
                        .h_full()
                        .child(cached_panel(&sheet.panels[Panel::Agent as usize])),
                )
            })
            .child(
                sheet.strip.clone().cached(
                    StyleRefinement::default()
                        .w(px(STRIP_WIDTH))
                        .h_full()
                        .flex_none(),
                ),
            );

        let input_clock_up = sheet.recovery.input_clock();
        let input_clock_mouse = sheet.recovery.input_clock();
        let workspace_focus = sheet.focus_handle.clone();
        let root = canvas_action::<Rotate>(root, sheet, "edit.rotate", false);
        let root = canvas_action::<MirrorHorizontal>(root, sheet, "edit.mirror_horizontal", false);
        let root = canvas_action::<MirrorVertical>(root, sheet, "edit.mirror_vertical", false);
        let root = canvas_action::<PlaceWire>(root, sheet, "place.wire", true);
        root.track_focus(&workspace_focus)
            .key_context(actions::KeyContext::Workspace.as_str())
            .capture_key_up(move |_, _, cx| {
                input_clock_up.set(Some(cx.background_executor().now()));
            })
            .child(
                gpui::canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        register_mouse_input_capture::<MouseDownEvent>(window, &input_clock_mouse);
                        register_mouse_input_capture::<MouseMoveEvent>(window, &input_clock_mouse);
                        register_mouse_input_capture::<MouseUpEvent>(window, &input_clock_mouse);
                        register_mouse_input_capture::<ScrollEvent>(window, &input_clock_mouse);
                        register_mouse_input_capture::<PinchEvent>(window, &input_clock_mouse);
                    },
                )
                .absolute()
                .size_0(),
            )
            .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.handle_drop(paths.paths(), window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewDocument, window, cx| {
                this.new_document(window, cx);
            }))
            .on_action(cx.listener(|this, _: &Open, window, cx| {
                this.open_prompt(window, cx);
            }))
            .on_action(cx.listener(|this, action: &OpenRecent, window, cx| {
                this.open_recent_index(action.index, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Save, window, cx| {
                this.save_active(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SaveAs, window, cx| {
                this.save_active_as(window, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                this.close_active_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowHome, _, cx| {
                this.show_home(cx);
            }))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| {
                this.next_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousTab, window, cx| {
                this.previous_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &Undo, window, cx| {
                this.undo(window, cx);
            }))
            .on_action(cx.listener(|this, _: &Redo, window, cx| {
                this.redo(window, cx);
            }))
            .on_action(cx.listener(|this, _: &Cut, _, cx| {
                this.cut(cx);
            }))
            .on_action(cx.listener(|this, _: &actions::Copy, _, cx| {
                this.copy(cx);
            }))
            .on_action(cx.listener(|this, _: &Paste, window, cx| {
                this.paste(window, cx);
            }))
            .on_action(cx.listener(|this, _: &Delete, window, cx| {
                this.delete_selection(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                this.select_all(cx);
            }))
            .on_action(cx.listener(|this, _: &RunSimulation, _, cx| {
                this.sim_run(cx);
            }))
            .on_action(cx.listener(|this, _: &PauseSimulation, _, cx| {
                this.sim_pause(cx);
            }))
            .on_action(cx.listener(|this, _: &StopSimulation, _, cx| {
                this.sim_stop(cx);
            }))
            .on_action(cx.listener(|this, _: &TransientAnalysis, _, cx| {
                this.sim_select_analysis(AnalysisChoice::Transient, cx);
            }))
            .on_action(cx.listener(|this, _: &AcSweepAnalysis, _, cx| {
                this.sim_select_analysis(AnalysisChoice::AcSweep, cx);
            }))
            .on_action(cx.listener(|this, _: &DcSweepAnalysis, _, cx| {
                this.sim_select_analysis(AnalysisChoice::DcSweep, cx);
            }))
            .on_action(cx.listener(|this, _: &DcOpAnalysis, _, cx| {
                this.sim_select_analysis(AnalysisChoice::DcOp, cx);
            }))
            .on_action(cx.listener(|this, _: &CycleSimEngine, _, cx| {
                this.sim_cycle_engine(cx);
            }))
            .on_action(cx.listener(
                |this, action: &PlacePart, window, cx| match &action.source {
                    Some(source) => this.place_catalog_part(Arc::clone(source), window, cx),
                    None => this.place_part(action.symbol, window, cx),
                },
            ))
            .on_action(cx.listener(|this, _: &PlaceNetLabel, window, cx| {
                this.place_net_label(window, cx);
            }))
            .on_action(cx.listener(|this, _: &PlaceGlobalLabel, window, cx| {
                this.place_global_label(window, cx);
            }))
            .on_action(cx.listener(|this, _: &PlaceGround, window, cx| {
                this.place_ground(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectTool, window, cx| {
                this.select_tool(window, cx);
            }))
            .on_action(cx.listener(|this, action: &ToggleInstrument, window, cx| {
                this.toggle_instrument(action.kind, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleToolbox, window, cx| {
                // Closing the Toolbox while focus is on one of its tabs or pane controls hands
                // focus back to the sheet, so the keyboard stays alive (UINV12, UD22).
                let refocus = this.sheet.as_ref().is_some_and(|sheet| {
                    sheet.docks.toolbox && sheet.toolbox.read(cx).holds_focus(window, cx)
                });
                this.toggle_panel(Panel::Toolbox, cx);
                if refocus {
                    let _ = KeyTargetRouter::focus_sheet(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSpreadsheet, _, cx| {
                this.toggle_panel(Panel::Spreadsheet, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleResults, _, cx| {
                this.toggle_panel(Panel::Results, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleAgent, _, cx| {
                this.toggle_panel(Panel::Agent, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, window, cx| this.zoom(1, window, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, window, cx| this.zoom(-1, window, cx)))
            .on_action(cx.listener(|this, _: &ZoomFit, window, cx| this.zoom_fit(window, cx)))
            .child(
                sheet.title_bar.clone().cached(
                    StyleRefinement::default()
                        .w_full()
                        .h(px(TITLE_BAR_HEIGHT))
                        .flex_none(),
                ),
            )
            .child(
                sheet.toolbar.clone().cached(
                    StyleRefinement::default()
                        .w_full()
                        .h(px(TOOLBAR_HEIGHT))
                        .flex_none(),
                ),
            )
            .child(body)
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .h(px(TAB_ROW_HEIGHT))
                    .mt(px(TAB_ROW_GAP))
                    .mb(px(STATUS_GAP))
                    .px(px(EDGE_INSET))
                    .child(
                        sheet
                            .tab_strip
                            .clone()
                            .cached(StyleRefinement::default().size_full()),
                    ),
            )
            // UD18/US3: the static StatusBar and the dynamic Readouts are sibling
            // `.cached()` views in the bottom row, never nested: a status update then
            // re-renders only Readouts (mark_view_dirty walks ancestor views).
            .child(
                div()
                    .flex()
                    .flex_row()
                    .w_full()
                    .h(px(STATUS_BAR_HEIGHT))
                    .flex_none()
                    .bg(theme::color(active.bg_panel))
                    .border_t_1()
                    .border_color(theme::color(active.rule))
                    .child(
                        sheet
                            .status_bar
                            .clone()
                            .cached(StyleRefinement::default().flex_1().min_w_0().h_full()),
                    )
                    .child(
                        sheet.readouts.clone().cached(
                            StyleRefinement::default()
                                .w(px(READOUTS_WIDTH))
                                .h_full()
                                .flex_none(),
                        ),
                    ),
            )
    }
}

fn tran_traces_for_scope<'a>(
    result: &'a SimResult,
    bindings: &InstrumentBindings,
) -> Option<(&'a [Sample], &'a [Sample], SharedString)> {
    let find_tran = |name: Option<&str>| -> &'a [Sample] {
        let Some(name) = name else {
            return &[];
        };
        result
            .trace(name)
            .ok()
            .and_then(|trace| match trace {
                Trace::Real(TraceKind::Transient, samples) => Some(samples.as_slice()),
                _ => None,
            })
            .unwrap_or(&[])
    };
    let ch_a = find_tran(bindings.scope_ch_a.as_deref());
    let ch_b = find_tran(bindings.scope_ch_b.as_deref());
    if ch_a.is_empty() && ch_b.is_empty() {
        return None;
    }
    Some((ch_a, ch_b, bindings.scope_subtitle()))
}

fn extract_multimeter_voltage(
    result: &SimResult,
    bindings: &InstrumentBindings,
) -> Option<MultimeterReading> {
    match (
        bindings.multimeter_pos.as_ref(),
        bindings.multimeter_neg.as_ref(),
    ) {
        (Some(InstrumentPort::Signal(pos)), Some(InstrumentPort::Signal(neg))) => {
            compute_diff_reading_from_result(result, pos, neg, None).ok()
        }
        (Some(InstrumentPort::Signal(pos)), Some(InstrumentPort::Ground) | None) => {
            compute_reading_from_result(result, Some(pos), None).ok()
        }
        (Some(InstrumentPort::Ground), Some(InstrumentPort::Signal(neg))) => {
            compute_reading_from_result(result, Some(neg), None)
                .ok()
                .map(|mut r| {
                    r.dc_v = r.dc_v.map(|v| if v == 0.0 { 0.0 } else { -v });
                    r
                })
        }
        (Some(InstrumentPort::Ground), Some(InstrumentPort::Ground)) => Some(MultimeterReading {
            dc_v: Some(0.0),
            ac_v_rms: Some(0.0),
            dc_i: None,
            ac_i_rms: None,
            resistance_ohm: None,
        }),
        _ => None,
    }
}

fn extract_multimeter_reading(
    result: &SimResult,
    bindings: &InstrumentBindings,
) -> Option<MultimeterReading> {
    match bindings.multimeter_function {
        MultimeterFunction::Voltage => extract_multimeter_voltage(result, bindings),
        MultimeterFunction::Current => bindings
            .multimeter_current
            .as_deref()
            .and_then(|sig| compute_current_reading_from_result(result, sig).ok()),
        MultimeterFunction::Resistance => {
            let v_reading = extract_multimeter_voltage(result, bindings)?;
            Some(compute_ohmmeter_reading_from_voltage(v_reading.dc_v))
        }
    }
}

fn multimeter_status_hint(
    mode: MultimeterMode,
    input_config: MultimeterInputConfig,
    phase: &SimPhase,
    run_analysis: Option<AnalysisChoice>,
    has_result: bool,
    bindings: &InstrumentBindings,
    erc: &[omnia_sim::ErcDiagnostic],
) -> Option<SharedString> {
    let target_fn = mode.function();
    if target_fn == MultimeterFunction::Resistance
        && erc.iter().any(|d| {
            d.severity == ErcSeverity::Error && d.message.contains("cannot measure resistance")
        })
    {
        return Some(SharedString::new_static("De-energize sources"));
    }
    if target_fn == MultimeterFunction::Current
        && erc.iter().any(|d| {
            d.severity == ErcSeverity::Error
                && d.code == ErcCode::Erc004
                && d.message.to_ascii_lowercase().contains("ammeter")
        })
    {
        return Some(SharedString::new_static("Shorted — wire in series"));
    }
    if !input_config.sheet_part_present && target_fn != MultimeterFunction::Voltage {
        return Some(SharedString::new_static("Place XMM1 on sheet"));
    }
    if matches!(phase, SimPhase::Stale) {
        return Some(SharedString::new_static("Stale — re-run"));
    }
    if matches!(phase, SimPhase::Completed { .. }) && has_result {
        if bindings.multimeter_function != target_fn {
            return Some(SharedString::new_static(match target_fn {
                MultimeterFunction::Voltage => "Run to measure (V)",
                MultimeterFunction::Current => "Run to measure (series)",
                MultimeterFunction::Resistance => "Run to measure (R)",
            }));
        }
        if run_analysis == Some(AnalysisChoice::AcSweep) {
            return Some(SharedString::new_static("Run DC OP or Transient"));
        }
        if matches!(mode, MultimeterMode::AcV | MultimeterMode::AcI) {
            return Some(SharedString::new_static("Run Transient for AC"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        chrome::tab_strip::{NEW_TAB_SIZE, TAB_EXTRA_WIDTH, TAB_GAP, tab_selector},
        instruments::strip::{
            STRIP_ITEM_INSET, STRIP_ITEM_PITCH, STRIP_ITEM_SIZE, STRIP_PADDING_TOP, item_selector,
        },
        panels::{BOTTOM_DEFAULT_HEIGHT, SHEET_MIN_HEIGHT, SHEET_MIN_WIDTH, TOOLBOX_DEFAULT_WIDTH},
        shell::test_support::*,
        widgets::splitter::SPLITTER_HIT_SIZE,
    };
    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, point, size};

    /// The sheet at 1440x900 with no dock open (UK4, UK16): x = 8, y = 115 (6 below the 36 + 73 of
    /// title bar and toolbar), 6 left of the 52 px strip that ends 8 from the right edge, and
    /// 8 above the tab row, which ends 10 above the 40 px status bar.
    const SHEET: (f32, f32, f32, f32) = (8.0, 115.0, 1366.0, 695.0);

    #[gpui::test]
    fn uk4_sheet_area_and_instruments_strip_at_1440x900(cx: &mut TestAppContext) {
        let (_h, cx) = open(cx);
        assert_eq!(rect(bounds(cx, "sheet-area")), SHEET);
        assert_eq!(dock_area((1440.0, 900.0)), (SHEET.2, SHEET.3));
        let strip = rect(bounds(cx, "instruments-strip"));
        assert_eq!(strip, (1380.0, 115.0, STRIP_WIDTH, 695.0), "strip");
        assert_eq!(strip.0 - (SHEET.0 + SHEET.2), STRIP_GAP, "6 from the sheet");
        assert_eq!(
            1440.0 - (strip.0 + strip.2),
            EDGE_INSET,
            "8 from the right edge"
        );

        // UK4: exactly three 36x36 buttons on a 44 px pitch.
        let instruments = [
            InstrumentKind::Multimeter,
            InstrumentKind::Oscilloscope,
            InstrumentKind::BodePlotter,
        ];
        for (index, kind) in instruments.iter().enumerate() {
            let item = rect(bounds(cx, &item_selector(*kind)));
            let y = strip.1 + STRIP_PADDING_TOP + STRIP_ITEM_PITCH * index as f32;
            assert_eq!(
                item,
                (
                    strip.0 + STRIP_ITEM_INSET,
                    y,
                    STRIP_ITEM_SIZE,
                    STRIP_ITEM_SIZE
                ),
                "{kind:?}"
            );
        }
        assert!(cx.debug_bounds("strip-divider").is_none());
        for kind in InstrumentKind::ALL {
            if !instruments.contains(&kind) {
                assert!(
                    cx.debug_bounds(Box::leak(item_selector(kind).into_boxed_str()))
                        .is_none(),
                    "{kind:?} must not appear in the strip"
                );
            }
        }
    }

    /// UK6 status slots (U1.8, U6.2): message at x = 14, hint at x = 220, the ERC pill ending
    /// at the readouts (x = 840) at 1440x900; at the 960 minimum the hint shrinks and ERC stays
    /// in the bar.
    #[gpui::test]
    fn uk6_status_slots_at_1440x900_and_at_minimum_width(cx: &mut TestAppContext) {
        let (_h, cx) = open(cx);
        let message = rect(bounds(cx, "status-message"));
        let hint = rect(bounds(cx, "status-hint"));
        let erc = rect(bounds(cx, "status-erc"));
        assert_eq!(message.0, 14.0, "message at x = 14 (UK6)");
        assert_eq!(hint.0, 220.0, "hint at x = 220 (UK6)");
        // U6.2: the ERC pill (UK6) is right-aligned and ends exactly at the readouts.
        assert_eq!(
            erc.0 + erc.2,
            840.0,
            "ERC ends at the readouts, got {erc:?}"
        );
        assert!(erc.0 > hint.0, "ERC after the hint, got {erc:?}");

        cx.simulate_resize(size(px(960.0), px(600.0)));
        cx.run_until_parked();
        let erc = rect(bounds(cx, "status-erc"));
        assert!(
            erc.0 >= 220.0 && erc.0 + erc.2 <= 360.0,
            "ERC stays inside the 360 px bar at minimum width, got {erc:?}"
        );
    }

    #[gpui::test]
    fn uk5_tab_row_at_1440x900(cx: &mut TestAppContext) {
        let (_h, cx) = open(cx);
        let row = rect(bounds(cx, "tab-strip"));
        assert_eq!(
            row,
            (8.0, 818.0, 1424.0, TAB_ROW_HEIGHT),
            "8 below the sheet"
        );
        assert_eq!(row.1 - (SHEET.1 + SHEET.3), TAB_ROW_GAP);
        assert_eq!(900.0 - STATUS_BAR_HEIGHT - (row.1 + row.3), STATUS_GAP);

        let tab = rect(bounds(cx, &tab_selector(0)));
        let label = rect(bounds(cx, "tab-0-label"));
        assert_eq!((tab.0, tab.1, tab.3), (8.0, 818.0, TAB_ROW_HEIGHT));
        assert_eq!(tab.2, label.2 + TAB_EXTRA_WIDTH, "tab = label + 32 (UK5)");
        assert_eq!(
            label.0 - tab.0,
            14.0,
            "label 14 from the tab's edge (mockup)"
        );
        assert!(
            cx.debug_bounds("tab-0-modified").is_none(),
            "untitled, not modified"
        );
        let plus = rect(bounds(cx, "tab-new"));
        assert_eq!(
            plus,
            (tab.0 + tab.2 + TAB_GAP, 818.0, NEW_TAB_SIZE, NEW_TAB_SIZE),
            "\"+\" 32x32, 6 after the tab"
        );

        assert_eq!(1440.0 - (row.0 + row.2), EDGE_INSET);
        // UD23: the panel toggles are in the toolbar.
        assert!(cx.debug_bounds("tab-toggles").is_none());
    }

    #[gpui::test]
    fn uk5_a_modified_tab_is_12_wider_with_its_dot(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let plain = rect(bounds(cx, "tab-0"));
        let strip = cx.update(|_, cx| h.workspace.read(cx).tab_strip().unwrap().clone());
        cx.update(|_, cx| {
            strip.update(cx, |strip, cx| {
                let tabs = vec![TabInfo {
                    title: FIRST_UNTITLED.into(),
                    modified: true,
                }];
                strip.set_tabs(tabs, 0, cx);
            })
        });
        cx.run_until_parked();
        let modified = rect(bounds(cx, "tab-0"));
        let dot = rect(bounds(cx, "tab-0-modified"));
        assert_eq!(
            modified.2,
            plain.2 + 12.0,
            "UK5: + 12 with the modified dot"
        );
        assert_eq!((dot.2, dot.3), (6.0, 6.0), "6 px dot");
        assert_eq!(
            modified.0 + modified.2 - (dot.0 + dot.2),
            12.0,
            "12 from the edge"
        );
    }

    #[gpui::test]
    fn uk11_docks_at_1440x900(cx: &mut TestAppContext) {
        let (_h, cx) = open(cx);
        keys(cx, "ctrl-1 ctrl-2 ctrl-3");
        let top = SHEET.3 - BOTTOM_DEFAULT_HEIGHT - SPLITTER_HIT_SIZE;
        assert_eq!(
            rect(bounds(cx, "dock-toolbox")),
            (8.0, SHEET.1, TOOLBOX_DEFAULT_WIDTH, top),
            "Toolbox left of the sheet, 260 wide"
        );
        assert_eq!(
            rect(bounds(cx, "splitter-toolbox")),
            (268.0, SHEET.1, SPLITTER_HIT_SIZE, top),
            "6 px splitter hit area"
        );
        assert_eq!(
            rect(bounds(cx, "sheet-area")),
            (
                274.0,
                SHEET.1,
                SHEET.2 - TOOLBOX_DEFAULT_WIDTH - SPLITTER_HIT_SIZE,
                top
            )
        );
        assert_eq!(
            rect(bounds(cx, "splitter-bottom")),
            (8.0, SHEET.1 + top, SHEET.2, SPLITTER_HIT_SIZE)
        );
        let bottom_y = SHEET.1 + top + SPLITTER_HIT_SIZE;
        let half = (SHEET.2 - crate::panels::BOTTOM_PANEL_GAP) / 2.0;
        assert_eq!(
            rect(bounds(cx, "dock-spreadsheet")),
            (8.0, bottom_y, half, BOTTOM_DEFAULT_HEIGHT),
            "Spreadsheet and Results side by side, 240 high"
        );
        assert_eq!(
            rect(bounds(cx, "dock-results")),
            (8.0 + half + 6.0, bottom_y, half, BOTTOM_DEFAULT_HEIGHT)
        );
        // The strip and the tab row do not move.
        assert_eq!(rect(bounds(cx, "instruments-strip")).1, SHEET.1);
        assert_eq!(rect(bounds(cx, "tab-strip")).1, 818.0);

        // At the minimum window size the bottom dock gives way so the sheet keeps 240.
        cx.simulate_resize(size(px(960.0), px(600.0)));
        cx.run_until_parked();
        let sheet = rect(bounds(cx, "sheet-area"));
        assert!(
            sheet.2 >= SHEET_MIN_WIDTH && sheet.3 >= SHEET_MIN_HEIGHT,
            "{sheet:?}"
        );
        assert_eq!(
            sheet.3, SHEET_MIN_HEIGHT,
            "the bottom dock shrank to keep 240"
        );
        assert_eq!(rect(bounds(cx, "dock-toolbox")).2, TOOLBOX_DEFAULT_WIDTH);
    }

    #[gpui::test]
    fn utc_dock_toggles_draw_next_frame_and_a_splitter_drag_paints_at_most_once_per_frame(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let overlay = cx.update(|_, cx| h.canvas.read(cx).overlay().unwrap());
        let static_paints =
            |cx: &mut VisualTestContext| cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        assert!(
            static_paints(cx) > 0,
            "the mounted overlay renders the sheet"
        );
        // Ctrl+1 is the first key in a fresh, mouse-modality window: one modality switch.
        let (mut modality_paints, mut modality_switches) = to_keyboard(&h, cx);
        for (key, panel) in [
            ("ctrl-1", Panel::Toolbox),
            ("ctrl-2", Panel::Spreadsheet),
            ("ctrl-3", Panel::Results),
        ] {
            assert!(cx.debug_bounds(panel.selector()).is_none());
            let before = h.sheet_paints(cx);
            let static_before = static_paints(cx);
            keys(cx, key);
            assert!(
                cx.debug_bounds(panel.selector()).is_some(),
                "{key}: {panel:?} drawn in the next frame"
            );
            let paints = h.sheet_paints(cx) - before;
            assert!(paints <= 1, "{key}: {paints} sheet paints for one frame");
            assert!(
                static_paints(cx) - static_before <= 1,
                "{key}: D7 static sheet"
            );
            let sheet = rect(bounds(cx, "sheet-area"));
            assert!(sheet.2 >= SHEET_MIN_WIDTH && sheet.3 >= SHEET_MIN_HEIGHT);
        }

        // Drag the bottom splitter 100 px up over 20 frames.
        let splitter = bounds(cx, "splitter-bottom").center();
        let (paints, switches) = to_mouse(&h, cx);
        modality_paints += paints;
        modality_switches += switches;
        assert_eq!(switches, 1);
        let dock_before = rect(bounds(cx, "dock-spreadsheet")).3;
        // Already in mouse modality: hovering the splitter and pressing it change no viewport,
        // so each is measured on its own and paints the sheet 0 times.
        assert!(!keyboard_modality(cx));
        let before = h.sheet_paints(cx);
        cx.simulate_mouse_move(splitter, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            h.sheet_paints(cx),
            before,
            "moving onto the splitter: 0 sheet paints"
        );
        let before = h.sheet_paints(cx);
        cx.simulate_mouse_down(splitter, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            h.sheet_paints(cx),
            before,
            "pressing the splitter: 0 sheet paints"
        );
        let mut at = splitter;
        for frame in 0..20 {
            let before = h.sheet_paints(cx);
            let static_before = static_paints(cx);
            at = point(at.x, at.y - px(5.0));
            cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
            let paints = h.sheet_paints(cx) - before;
            assert!(paints <= 1, "frame {frame}: {paints} sheet paints");
            assert!(
                static_paints(cx) - static_before <= 1,
                "frame {frame}: D7 static sheet"
            );
            let sheet = rect(bounds(cx, "sheet-area"));
            assert!(
                sheet.2 >= SHEET_MIN_WIDTH && sheet.3 >= SHEET_MIN_HEIGHT,
                "frame {frame}: sheet {sheet:?}"
            );
        }
        let before = h.sheet_paints(cx);
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            h.sheet_paints(cx),
            before,
            "releasing the splitter: 0 sheet paints"
        );
        assert!(!keyboard_modality(cx), "no modality switch during the drag");
        assert_eq!(
            rect(bounds(cx, "dock-spreadsheet")).3,
            dock_before + 100.0,
            "the bottom dock followed the drag"
        );
        assert!(h.sheet_focused(cx), "the drag moved no focus");
        assert!(modality_paints <= modality_switches);
    }

    fn place_symbol_cmd(name: &str, designator: &str, x: i32) -> omnia_doc::Command {
        let lib = SymbolLibrary::builtin();
        let symbol = lib.by_name(name).unwrap();
        lib.place_command(
            symbol,
            omnia_doc::Pt {
                x: x * omnia_doc::GRID_NM,
                y: 0,
            },
            omnia_doc::Orient::default(),
            designator.into(),
            "1k".into(),
        )
    }

    fn doc_at(h: &H, index: usize, cx: &mut VisualTestContext) -> Entity<Document> {
        cx.update(|_, cx| h.workspace.read(cx).documents()[index].clone())
    }

    fn active_title(h: &H, cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .title_bar()
                .unwrap()
                .read(cx)
                .title()
                .to_string()
        })
    }

    #[gpui::test]
    fn utc_new_creates_sequential_untitled_tabs_and_activates_them(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        assert_eq!(cx.update(|_, cx| h.workspace.read(cx).documents().len()), 1);
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );
        assert_eq!(active_title(&h, cx), "Untitled 1 \u{2014} Omnia");

        keys(cx, "ctrl-n ctrl-n");
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.documents().len(), 3);
            assert_eq!(ws.active_index(), Some(2));
            let strip = ws.tab_strip().unwrap().read(cx);
            assert_eq!(strip.active(), 2);
            assert_eq!(
                strip
                    .tabs()
                    .iter()
                    .map(|t| (t.title.as_ref(), t.modified))
                    .collect::<Vec<_>>(),
                vec![
                    ("Untitled 1", false),
                    ("Untitled 2", false),
                    ("Untitled 3", false),
                ]
            );
            let state = ws.command_state().unwrap().read(cx);
            assert_eq!(state.tab_count, 3);
            assert!(state.has_document);
            assert!(!state.modified);
            assert!(state.untitled);
        });
        assert_eq!(active_title(&h, cx), "Untitled 3 \u{2014} Omnia");
        assert!(cx.debug_bounds("tab-0-modified").is_none());
        assert!(cx.debug_bounds("tab-1-modified").is_none());
        assert!(cx.debug_bounds("tab-2-modified").is_none());
        assert!(cx.debug_bounds("tab-2").is_some());

        // Clicking "+" creates Untitled 4 and activates it.
        click_on(cx, "tab-new");
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.documents().len(), 4);
            assert_eq!(ws.active_index(), Some(3));
            assert_eq!(
                ws.active_document().unwrap().read(cx).name().as_ref(),
                "Untitled 4"
            );
        });
        assert_eq!(active_title(&h, cx), "Untitled 4 \u{2014} Omnia");
    }

    #[gpui::test]
    fn next_and_previous_tab_gate_on_count_and_wrap(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        // With one tab, NextTab and PreviousTab are disabled (UINV5) and do nothing.
        keys(cx, "ctrl-tab");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );
        keys(cx, "ctrl-shift-tab");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );

        keys(cx, "ctrl-n ctrl-n");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(2)
        );
        keys(cx, "ctrl-tab");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );
        keys(cx, "ctrl-shift-tab");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(2)
        );
        keys(cx, "ctrl-shift-tab");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(1)
        );

        // Clicking tab 0 activates it without stealing focus from the sheet.
        click_on(cx, "tab-0");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );
        assert!(cx.update(|window, cx| {
            h.workspace
                .read(cx)
                .canvas()
                .unwrap()
                .read(cx)
                .focus_handle()
                .is_focused(window)
        }));

        // Window > Next Tab and Window > Previous Tab in the menu bar match Ctrl+Tab.
        keys(cx, "alt-w enter");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(1)
        );
        keys(cx, "alt-w down enter");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );
    }

    #[gpui::test]
    fn utc_tabs_preserves_camera_selection_undo_and_cursor_across_switches(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let doc_a = doc_at(&h, 0, cx);
        let canvas_a = cx.update(|_, cx| doc_a.read(cx).canvas().clone());
        let entity_a = cx.update(|_, cx| doc_a.read(cx).doc().clone());
        let overlay_a = cx.update(|_, cx| canvas_a.read(cx).overlay().unwrap());

        // Populate A with two parts and undo one so undo and redo depths are non-zero.
        let mut r1_id = None;
        cx.update(|_, cx| {
            entity_a.update(cx, |doc, cx| {
                let ch = doc
                    .apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
                    .unwrap();
                r1_id = ch.added.first().copied();
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R2", 6))
                    .unwrap();
                doc.undo().unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();

        // Select R1 in A, pan via middle-drag, and zoom via scroll wheel.
        cx.update(|_, cx| {
            overlay_a.update(cx, |o, cx| o.set_selection(r1_id, cx));
        });
        cx.simulate_mouse_down(SHEET_POINT, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_move(
            point(SHEET_POINT.x + px(48.0), SHEET_POINT.y - px(32.0)),
            MouseButton::Middle,
            Modifiers::none(),
        );
        cx.simulate_mouse_up(
            point(SHEET_POINT.x + px(48.0), SHEET_POINT.y - px(32.0)),
            MouseButton::Middle,
            Modifiers::none(),
        );
        cx.simulate_event(gpui::ScrollEvent {
            position: SHEET_POINT,
            delta: gpui::ScrollDelta::Lines(point(0.0, 6.0)),
            ..Default::default()
        });
        cx.run_until_parked();

        let (zoom_a, origin_a, sel_a, cursor_a, can_undo_a, can_redo_a) = cx.update(|_, cx| {
            let cam = canvas_a.read(cx).camera();
            let d = entity_a.read(cx);
            (
                cam.zoom(),
                cam.world_to_screen(omnia_doc::Pt::ZERO),
                overlay_a.read(cx).selection().to_vec(),
                d.history_cursor(),
                d.can_undo(),
                d.can_redo(),
            )
        });
        assert!(zoom_a > 1.0);
        assert_eq!(sel_a.len(), 1);
        assert!(can_undo_a && can_redo_a);

        // Open B (starts fresh at 100%, empty selection, cursor 0).
        keys(cx, "ctrl-n");
        let doc_b = doc_at(&h, 1, cx);
        let canvas_b = cx.update(|_, cx| doc_b.read(cx).canvas().clone());
        let entity_b = cx.update(|_, cx| doc_b.read(cx).doc().clone());
        let (zoom_b, origin_b, cursor_b) = cx.update(|_, cx| {
            let cam = canvas_b.read(cx).camera();
            (
                cam.zoom(),
                cam.world_to_screen(omnia_doc::Pt::ZERO),
                entity_b.read(cx).history_cursor(),
            )
        });
        assert_eq!(zoom_b, 1.0);
        assert_ne!(origin_b, origin_a);

        // Switch back to A, then switch between A and B ten times.
        click_on(cx, "tab-0");
        assert!(
            (f64::from(cx.update(|_, cx| {
                h.workspace
                    .read(cx)
                    .readouts()
                    .unwrap()
                    .read(cx)
                    .status()
                    .zoom
            })) - zoom_a)
                .abs()
                < 1e-4,
            "Readouts follows A's zoom on switch (U1.8 follow)"
        );
        for _ in 0..10 {
            keys(cx, "ctrl-tab");
            assert_eq!(
                cx.update(|_, cx| h.workspace.read(cx).active_index()),
                Some(1)
            );
            assert_eq!(
                cx.update(|_, cx| h
                    .workspace
                    .read(cx)
                    .readouts()
                    .unwrap()
                    .read(cx)
                    .status()
                    .zoom),
                zoom_b as f32
            );
            keys(cx, "ctrl-shift-tab");
            assert_eq!(
                cx.update(|_, cx| h.workspace.read(cx).active_index()),
                Some(0)
            );
        }

        cx.update(|_, cx| {
            let cam = canvas_a.read(cx).camera();
            let d = entity_a.read(cx);
            assert_eq!(cam.zoom(), zoom_a);
            assert_eq!(cam.world_to_screen(omnia_doc::Pt::ZERO), origin_a);
            assert_eq!(overlay_a.read(cx).selection(), sel_a.as_slice());
            assert_eq!(d.history_cursor(), cursor_a);
            assert_eq!(d.can_undo(), can_undo_a);
            assert_eq!(d.can_redo(), can_redo_a);

            let cam_b = canvas_b.read(cx).camera();
            let db = entity_b.read(cx);
            assert_eq!(cam_b.zoom(), zoom_b);
            assert_eq!(cam_b.world_to_screen(omnia_doc::Pt::ZERO), origin_b);
            assert!(
                canvas_b
                    .read(cx)
                    .overlay()
                    .unwrap()
                    .read(cx)
                    .selection()
                    .is_empty()
            );
            assert_eq!(db.history_cursor(), cursor_b);
            assert!(!db.can_undo());
            assert!(!db.can_redo());
        });

        // Esc routes to the active tab's SheetCanvas (`set_sheet_cancel` updated on switch).
        click_on(cx, "tab-1");
        click_on(cx, &item_selector(InstrumentKind::Oscilloscope));
        assert!(matches!(
            cx.update(|_, cx| canvas_b.read(cx).tool(cx)),
            Tool::Place(_)
        ));
        keys(cx, "escape");
        assert_eq!(cx.update(|_, cx| canvas_b.read(cx).tool(cx)), Tool::Select);
    }

    #[gpui::test]
    fn uinv6_modified_dot_title_command_state_and_part_picker_sync_in_same_frame(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let doc_a = doc_at(&h, 0, cx);
        let entity_a = cx.update(|_, cx| doc_a.read(cx).doc().clone());

        // Add one resistor to A: tab dot, title dot, CommandState, PartPicker, MenuBar and
        // active_counts all update in the same frame.
        cx.update(|_, cx| {
            entity_a.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
                    .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();

        assert!(cx.debug_bounds("tab-0-modified").is_some());
        assert_eq!(active_title(&h, cx), "Untitled 1 \u{2022} \u{2014} Omnia");
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert!(ws.command_state().unwrap().read(cx).modified);
            assert!(ws.command_state().unwrap().read(cx).can_undo);
            assert_eq!(ws.active_counts(), Some((1, 2)));
            let picker = ws.toolbar().unwrap().read(cx).picker().read(cx);
            assert_eq!(picker.in_use_total(), 1);
            assert_eq!(picker.in_use()[0].label, "Resistor");
            assert_eq!(picker.in_use()[0].count, 1);
        });

        // Open Place > Part > In use and confirm MenuBar follows A.
        let resistor_id = SymbolLibrary::builtin()
            .by_name("Resistor-IEEE-Standard")
            .unwrap();
        keys(cx, "alt-p");
        assert!(cx.debug_bounds("menu-sub-part").is_some());
        keys(cx, "right");
        assert!(cx.debug_bounds("menu-sub-part-in-use").is_some());
        keys(cx, "up right");
        let _ = bounds(cx, &format!("menu-part-{}", resistor_id.0));
        keys(cx, "escape escape escape");

        // Mark A saved: dot disappears from tab, title and CommandState in the same frame.
        cx.update(|_, cx| doc_a.update(cx, |d, cx| d.mark_saved(cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-0-modified").is_none());
        assert_eq!(active_title(&h, cx), "Untitled 1 \u{2014} Omnia");
        assert!(!cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .command_state()
                .unwrap()
                .read(cx)
                .modified
        }));

        // Open B (0 parts): PartPicker, counts and title follow B; A keeps its state.
        keys(cx, "ctrl-n");
        let doc_b = doc_at(&h, 1, cx);
        let entity_b = cx.update(|_, cx| doc_b.read(cx).doc().clone());
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.active_counts(), Some((0, 0)));
            assert_eq!(
                ws.toolbar()
                    .unwrap()
                    .read(cx)
                    .picker()
                    .read(cx)
                    .in_use_total(),
                0
            );
            assert!(!ws.command_state().unwrap().read(cx).modified);
        });
        assert_eq!(active_title(&h, cx), "Untitled 2 \u{2014} Omnia");

        // Edit A while B is active: tab-0 shows its dot, while B remains unmodified and active.
        cx.update(|_, cx| {
            entity_a.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Capacitor-IEEE-NonPolarized", "C1", 6))
                    .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-0-modified").is_some());
        assert!(cx.debug_bounds("tab-1-modified").is_none());
        assert_eq!(active_title(&h, cx), "Untitled 2 \u{2014} Omnia");
        assert!(!cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .command_state()
                .unwrap()
                .read(cx)
                .modified
        }));

        // Switch back to A: TitleBar, CommandState, PartPicker and counts reflect A (2 parts, 4 nets).
        click_on(cx, "tab-0");
        assert_eq!(active_title(&h, cx), "Untitled 1 \u{2022} \u{2014} Omnia");
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert!(ws.command_state().unwrap().read(cx).modified);
            assert_eq!(ws.active_counts(), Some((2, 4)));
            assert_eq!(
                ws.toolbar()
                    .unwrap()
                    .read(cx)
                    .picker()
                    .read(cx)
                    .in_use_total(),
                2
            );
            // Undo back to R1 (the save point) clears modified in the same frame.
            entity_a.update(cx, |doc, cx| {
                doc.undo().unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-0-modified").is_none());
        assert_eq!(active_title(&h, cx), "Untitled 1 \u{2014} Omnia");
        assert!(!cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .command_state()
                .unwrap()
                .read(cx)
                .modified
        }));
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_counts()),
            Some((1, 2))
        );
        let _ = entity_b;
    }

    #[gpui::test]
    fn uinv2_tab_hover_active_click_and_doc_events_do_not_paint_the_sheet(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        keys(cx, "ctrl-n");
        let (paints, switches) = to_mouse(&h, cx);
        assert!(paints <= switches);
        let active_canvas = cx.update(|_, cx| h.workspace.read(cx).canvas().unwrap().clone());
        let doc_0 = doc_at(&h, 0, cx);
        let inactive_canvas = cx.update(|_, cx| doc_0.read(cx).canvas().clone());
        let before_active = cx.update(|_, cx| active_canvas.read(cx).render_count());
        let before_inactive = cx.update(|_, cx| inactive_canvas.read(cx).render_count());

        for selector in ["tab-0", "tab-1", "tab-new"] {
            move_to(cx, selector);
            assert_eq!(to_mouse(&h, cx), (0, 0));
        }
        // Clicking the already-active tab (tab-1) paints nothing.
        click_on(cx, "tab-1");
        assert_eq!(
            cx.update(|_, cx| active_canvas.read(cx).render_count()),
            before_active
        );
        assert_eq!(
            cx.update(|_, cx| inactive_canvas.read(cx).render_count()),
            before_inactive
        );

        // Editing the active document via Doc updates chrome without painting SheetView.
        let active_doc = cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone()
        });
        cx.update(|_, cx| {
            active_doc.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
                    .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| active_canvas.read(cx).render_count()),
            before_active,
            "DocumentEvent chrome updates never paint SheetView"
        );

        // Switching to an inactive tab paints the incoming sheet at most once and the outgoing
        // sheet 0 times.
        let before_outgoing = cx.update(|_, cx| active_canvas.read(cx).render_count());
        let before_incoming = cx.update(|_, cx| inactive_canvas.read(cx).render_count());
        click_on(cx, "tab-0");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );
        let outgoing_paints =
            cx.update(|_, cx| active_canvas.read(cx).render_count()) - before_outgoing;
        let incoming_paints =
            cx.update(|_, cx| inactive_canvas.read(cx).render_count()) - before_incoming;
        assert_eq!(outgoing_paints, 0, "outgoing sheet never paints on switch");
        assert!(
            incoming_paints <= 1,
            "incoming sheet paints at most once on switch (got {incoming_paints})"
        );
    }

    #[gpui::test]
    fn uq14_tab_switch_preserves_chrome_focus_and_focuses_sheet_when_unfocused(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        keys(cx, "ctrl-n");
        let doc_0 = doc_at(&h, 0, cx);
        let doc_1 = doc_at(&h, 1, cx);
        let canvas_0 = cx.update(|_, cx| doc_0.read(cx).canvas().clone());
        let canvas_1 = cx.update(|_, cx| doc_1.read(cx).canvas().clone());

        // (a) Switching tabs while focus is on a chrome control leaves focus unchanged.
        let chrome_focus = cx.update(|window, cx| {
            let focus = h
                .workspace
                .read(cx)
                .toolbar()
                .unwrap()
                .read(cx)
                .picker()
                .read(cx)
                .trigger_focus(crate::parts::picker::PickerPopover::Category(0))
                .clone();
            window.focus(&focus, cx);
            focus
        });
        cx.run_until_parked();
        assert!(cx.update(|window, _| chrome_focus.is_focused(window)));
        assert!(!cx.update(|window, cx| canvas_1.read(cx).focus_handle().is_focused(window)));

        click_on(cx, "tab-0");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );
        assert!(
            cx.update(|window, _| chrome_focus.is_focused(window)),
            "pointer tab switch preserves focus outside the sheet"
        );
        assert!(!cx.update(|window, cx| canvas_0.read(cx).focus_handle().is_focused(window)));

        keys(cx, "ctrl-tab");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(1)
        );
        assert!(
            cx.update(|window, _| chrome_focus.is_focused(window)),
            "keyboard tab switch preserves focus outside the sheet"
        );

        // (b) Switching tabs when nothing is focused focuses the incoming sheet.
        cx.update(|window, cx| window.blur(cx));
        cx.run_until_parked();
        assert!(cx.update(|window, cx| window.focused(cx).is_none()));

        click_on(cx, "tab-0");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );
        assert!(
            cx.update(|window, cx| canvas_0.read(cx).focus_handle().is_focused(window)),
            "tab switch focuses incoming sheet when nothing was focused"
        );
    }

    #[derive(Clone, Debug)]
    enum TabOp {
        Switch(usize),
        Next,
        Prev,
        Pan(i8, i8),
        Zoom(i8),
        Select(u8),
        SetTool(u8),
        Apply,
        Undo,
        Redo,
    }

    fn op_strategy() -> proptest::strategy::BoxedStrategy<TabOp> {
        use proptest::prelude::*;
        prop_oneof![
            (0usize..3).prop_map(TabOp::Switch),
            Just(TabOp::Next),
            Just(TabOp::Prev),
            (-40i8..=40, -40i8..=40).prop_map(|(dx, dy)| TabOp::Pan(dx, dy)),
            (-3i8..=3)
                .prop_filter("non-zero zoom", |z| *z != 0)
                .prop_map(TabOp::Zoom),
            (0u8..4).prop_map(TabOp::Select),
            (0u8..3).prop_map(TabOp::SetTool),
            Just(TabOp::Apply),
            Just(TabOp::Undo),
            Just(TabOp::Redo),
        ]
        .boxed()
    }

    #[derive(Clone, Debug)]
    struct DocOracle {
        zoom: f64,
        origin: gpui::Point<f64>,
        selection: Vec<omnia_doc::ItemId>,
        tool: Tool,
        cursor: u64,
        can_undo: bool,
        can_redo: bool,
        modified: bool,
    }

    fn snapshot_doc(doc: &Entity<Document>, cx: &App) -> DocOracle {
        let d = doc.read(cx);
        let canvas = d.canvas().read(cx);
        let cam = canvas.camera();
        let overlay = canvas.overlay().unwrap();
        let raw_doc = d.doc().read(cx);
        DocOracle {
            zoom: cam.zoom(),
            origin: cam.world_to_screen(omnia_doc::Pt::ZERO),
            selection: overlay.read(cx).selection().to_vec(),
            tool: canvas.tool(cx),
            cursor: raw_doc.history_cursor(),
            can_undo: raw_doc.can_undo(),
            can_redo: raw_doc.can_redo(),
            modified: d.is_modified(cx),
        }
    }

    fn run_uinv8_tab_op_sequence(ops: Vec<TabOp>) {
        let mut app = TestAppContext::single();
        let (h, cx) = open(&mut app);
        keys(cx, "ctrl-n ctrl-n");
        assert_eq!(cx.update(|_, cx| h.workspace.read(cx).documents().len()), 3);

        let docs: Vec<Entity<Document>> =
            cx.update(|_, cx| h.workspace.read(cx).documents().to_vec());
        // Seed each tab with 3 distinct parts so selection & undo/redo are meaningful.
        let mut items_by_doc: Vec<Vec<omnia_doc::ItemId>> = vec![Vec::new(); 3];
        cx.update(|_, cx| {
            for (i, doc) in docs.iter().enumerate() {
                let raw = doc.read(cx).doc().clone();
                raw.update(cx, |d, cx| {
                    for k in 0..3 {
                        let des = format!("R{}_{}", i + 1, k + 1);
                        let ch = d
                            .apply(place_symbol_cmd("Resistor-IEEE-Standard", &des, k * 8))
                            .unwrap();
                        items_by_doc[i].push(ch.added[0]);
                    }
                    cx.notify();
                });
                doc.update(cx, |d, cx| d.mark_saved(cx));
            }
        });
        cx.run_until_parked();

        let mut oracle: Vec<DocOracle> =
            cx.update(|_, cx| docs.iter().map(|d| snapshot_doc(d, cx)).collect());
        let mut active = 2usize;
        let mut next_part_x = 30i32;

        for op in ops {
            match op {
                TabOp::Switch(target) => {
                    let sel = tab_selector(target);
                    click_on(cx, &sel);
                    active = target;
                }
                TabOp::Next => {
                    keys(cx, "ctrl-tab");
                    active = (active + 1) % 3;
                }
                TabOp::Prev => {
                    keys(cx, "ctrl-shift-tab");
                    active = if active == 0 { 2 } else { active - 1 };
                }
                TabOp::Pan(dx, dy) => {
                    if dx != 0 || dy != 0 {
                        cx.simulate_mouse_down(SHEET_POINT, MouseButton::Middle, Modifiers::none());
                        let to = point(
                            SHEET_POINT.x + px(f32::from(dx)),
                            SHEET_POINT.y + px(f32::from(dy)),
                        );
                        cx.simulate_mouse_move(to, MouseButton::Middle, Modifiers::none());
                        cx.simulate_mouse_up(to, MouseButton::Middle, Modifiers::none());
                        cx.run_until_parked();
                    }
                    oracle[active] = cx.update(|_, cx| snapshot_doc(&docs[active], cx));
                }
                TabOp::Zoom(notches) => {
                    cx.simulate_event(gpui::ScrollEvent {
                        position: SHEET_POINT,
                        delta: gpui::ScrollDelta::Lines(point(0.0, f32::from(notches) * 3.0)),
                        ..Default::default()
                    });
                    cx.run_until_parked();
                    oracle[active] = cx.update(|_, cx| snapshot_doc(&docs[active], cx));
                }
                TabOp::Select(mask) => {
                    let items: Vec<_> = items_by_doc[active]
                        .iter()
                        .enumerate()
                        .filter(|&(idx, _)| {
                            u32::try_from(idx)
                                .ok()
                                .and_then(|shift| mask.checked_shr(shift))
                                .is_some_and(|bits| bits & 1 == 1)
                        })
                        .map(|(_, item)| *item)
                        .collect();
                    cx.update(|_, cx| {
                        let overlay = docs[active].read(cx).canvas().read(cx).overlay().unwrap();
                        overlay.update(cx, |o, cx| o.set_selection(items, cx));
                    });
                    cx.run_until_parked();
                    oracle[active] = cx.update(|_, cx| snapshot_doc(&docs[active], cx));
                }
                TabOp::SetTool(kind) => {
                    let tool = match kind % 3 {
                        0 => Tool::Select,
                        1 => Tool::Wire,
                        _ => Tool::Place(
                            SymbolLibrary::builtin()
                                .by_name("Resistor-IEEE-Standard")
                                .unwrap(),
                        ),
                    };
                    cx.update(|_, cx| {
                        let canvas = docs[active].read(cx).canvas().clone();
                        canvas.update(cx, |c, cx| c.set_tool(tool, cx));
                    });
                    cx.run_until_parked();
                    oracle[active] = cx.update(|_, cx| snapshot_doc(&docs[active], cx));
                }
                TabOp::Apply => {
                    next_part_x += 8;
                    let x = next_part_x;
                    cx.update(|_, cx| {
                        let raw = docs[active].read(cx).doc().clone();
                        raw.update(cx, |d, cx| {
                            let des = format!("RX_{x}");
                            let ch = d
                                .apply(place_symbol_cmd("Capacitor-IEEE-NonPolarized", &des, x))
                                .unwrap();
                            items_by_doc[active].push(ch.added[0]);
                            cx.notify();
                        });
                    });
                    cx.run_until_parked();
                    oracle[active] = cx.update(|_, cx| snapshot_doc(&docs[active], cx));
                }
                TabOp::Undo => {
                    cx.update(|_, cx| {
                        let raw = docs[active].read(cx).doc().clone();
                        raw.update(cx, |d, cx| {
                            if d.undo().is_some() {
                                cx.notify();
                            }
                        });
                    });
                    cx.run_until_parked();
                    oracle[active] = cx.update(|_, cx| snapshot_doc(&docs[active], cx));
                }
                TabOp::Redo => {
                    cx.update(|_, cx| {
                        let raw = docs[active].read(cx).doc().clone();
                        raw.update(cx, |d, cx| {
                            if d.redo().is_some() {
                                cx.notify();
                            }
                        });
                    });
                    cx.run_until_parked();
                    oracle[active] = cx.update(|_, cx| snapshot_doc(&docs[active], cx));
                }
            }

            // Every document (active and inactive) must match its oracle after every step.
            cx.update(|_, cx| {
                let ws = h.workspace.read(cx);
                assert_eq!(ws.active_index(), Some(active));
                for (i, doc) in docs.iter().enumerate() {
                    let actual = snapshot_doc(doc, cx);
                    assert_eq!(actual.zoom, oracle[i].zoom, "tab {i} zoom");
                    assert_eq!(actual.origin, oracle[i].origin, "tab {i} origin");
                    assert_eq!(actual.selection, oracle[i].selection, "tab {i} selection");
                    assert_eq!(actual.tool, oracle[i].tool, "tab {i} tool");
                    assert_eq!(actual.cursor, oracle[i].cursor, "tab {i} cursor");
                    assert_eq!(actual.can_undo, oracle[i].can_undo, "tab {i} can_undo");
                    assert_eq!(actual.can_redo, oracle[i].can_redo, "tab {i} can_redo");
                    assert_eq!(actual.modified, oracle[i].modified, "tab {i} modified");
                }
                let state = ws.command_state().unwrap().read(cx);
                assert_eq!(state.modified, oracle[active].modified);
                assert_eq!(state.can_undo, oracle[active].can_undo);
                assert_eq!(state.can_redo, oracle[active].can_redo);
                assert_eq!(ws.active_counts(), Some(docs[active].read(cx).counts(cx)));
                assert_eq!(
                    ws.toolbar()
                        .unwrap()
                        .read(cx)
                        .picker()
                        .read(cx)
                        .in_use_total(),
                    docs[active].read(cx).part_count(cx)
                );
                let strip = ws.tab_strip().unwrap().read(cx);
                assert_eq!(strip.active(), active);
                for (i, tab) in strip.tabs().iter().enumerate() {
                    assert_eq!(tab.modified, oracle[i].modified);
                }
                let expected_title = crate::chrome::title_bar::window_title(
                    Some(docs[active].read(cx).name().as_ref()),
                    oracle[active].modified,
                );
                assert_eq!(
                    ws.title_bar().unwrap().read(cx).title().as_ref(),
                    expected_title
                );
            });
        }

        app.quit();
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(32))]
        #[test]
        fn uinv8_random_tab_switches_preserve_every_documents_state(
            ops in proptest::collection::vec(op_strategy(), 1..25)
        ) {
            run_uinv8_tab_op_sequence(ops);
        }
    }

    #[test]
    fn uinv8_select_mask_does_not_overflow_past_eight_items() {
        // 3 seeded parts + 6 Apply ops = 9 items, exercising idx == 8 against a u8 mask.
        let mut ops = vec![TabOp::Apply; 6];
        ops.push(TabOp::Select(0b11));
        ops.push(TabOp::Switch(0));
        ops.push(TabOp::Switch(2));
        run_uinv8_tab_op_sequence(ops);
    }

    struct TestTempDir {
        path: PathBuf,
        protected: Vec<(PathBuf, std::fs::Permissions)>,
    }

    impl TestTempDir {
        fn new(tag: &str) -> Self {
            static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("omnia_u2_3_{tag}_{}_{n}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self {
                path,
                protected: Vec::new(),
            }
        }

        fn file(&self, name: &str) -> PathBuf {
            self.path.join(name)
        }

        fn restore_on_drop(&mut self, path: PathBuf, original: std::fs::Permissions) {
            self.protected.push((path, original));
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            for (path, orig) in self.protected.iter().rev() {
                let _ = std::fs::set_permissions(path, orig.clone());
            }
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn write_omnia_with_parts(path: &Path, count: usize) -> Vec<u8> {
        let lib = SymbolLibrary::builtin();
        let symbol = lib.by_name("Resistor-IEEE-Standard").unwrap();
        let mut doc = Doc::new();
        for i in 0..count {
            let des = format!("R{}", i + 1);
            let gx = (i % 10) as i32 * 8;
            let gy = (i / 10) as i32 * 8;
            doc.apply(lib.place_command(
                symbol,
                omnia_doc::Pt {
                    x: gx * omnia_doc::GRID_NM,
                    y: gy * omnia_doc::GRID_NM,
                },
                omnia_doc::Orient::default(),
                des.into(),
                "1k".into(),
            ))
            .unwrap();
        }
        let mut bytes = Vec::new();
        doc.save(&mut bytes).unwrap();
        std::fs::write(path, &bytes).unwrap();
        bytes
    }

    fn open_with_workspace(
        cx: &mut TestAppContext,
        make: impl FnOnce(&mut Context<Workspace>) -> Workspace + 'static,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        cx.update(|cx| {
            crate::theme::ActiveTheme::install(cx);
            let bindings = crate::keymap::default_bindings();
            assert!(crate::keymap::conflicts(&bindings).is_empty(), "UINV4");
            cx.bind_keys(bindings);
            cx.set_global(RecentFiles::default());
        });
        let (shell, cx) = cx.add_window_view(|window, cx| {
            let ws = cx.new(make);
            crate::shell::Shell::new(ws, window, cx)
        });
        cx.simulate_resize(size(px(1440.0), px(900.0)));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let ws = cx.update(|_, cx| shell.read(cx).workspace().unwrap().clone());
        (ws, cx)
    }

    #[gpui::test]
    fn utc_open_loads_100_parts_via_picker_shows_loading_tab_and_records_recent(
        cx: &mut TestAppContext,
    ) {
        let dir = TestTempDir::new("utc_open");
        let a_path = dir.file("a.omnia");
        write_omnia_with_parts(&a_path, 100);

        let (h, cx) = open(cx);
        cx.update(|_, cx| cx.set_global(RecentFiles::default()));

        // Same-frame loading state check when open_paths starts.
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.open_paths(vec![a_path.clone()], window, cx);
            });
            let ws = h.workspace.read(cx);
            assert_eq!(ws.documents().len(), 2);
            let loading_doc = ws.documents()[1].read(cx);
            assert_eq!(loading_doc.state(), DocState::Loading);
            assert_eq!(loading_doc.name().as_ref(), "a");
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.active_index(), Some(1));
            assert_eq!(ws.active_counts(), Some((100, 200)));
            let active_doc = ws.active_document().unwrap().read(cx);
            assert_eq!(active_doc.state(), DocState::Ready);
            assert_eq!(active_doc.part_count(cx), 100);
            let readouts = ws.readouts().unwrap().read(cx);
            assert_eq!(readouts.counts(), Some((100, 200)));
            let recent = cx.global::<RecentFiles>();
            assert!(files::paths_match(&recent.entries()[0].path, &a_path));
        });
        assert_eq!(active_title(&h, cx), "a \u{2014} Omnia");

        // Verify Ctrl+O picker flow opens another file as well.
        let b_path = dir.file("b.omnia");
        write_omnia_with_parts(&b_path, 2);
        keys(cx, "ctrl-o");
        assert!(cx.did_prompt_for_paths());
        let chosen = b_path.clone();
        cx.simulate_path_prompt_response(move |_| Some(vec![chosen]));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.documents().len(), 3);
            assert_eq!(ws.active_index(), Some(2));
            assert_eq!(ws.active_counts(), Some((2, 4)));
            let recent = cx.global::<RecentFiles>();
            assert!(files::paths_match(&recent.entries()[0].path, &b_path));
        });
    }

    #[gpui::test]
    fn utc_open_twice_activates_existing_tab_without_duplicating(cx: &mut TestAppContext) {
        let dir = TestTempDir::new("utc_open_twice");
        let a_path = dir.file("a.omnia");
        let b_path = dir.file("b.omnia");
        write_omnia_with_parts(&a_path, 1);
        write_omnia_with_parts(&b_path, 2);

        let (h, cx) = open(cx);
        cx.update(|_, cx| cx.set_global(RecentFiles::default()));
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.open_paths(vec![a_path.clone(), b_path.clone()], window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(h.workspace.read(cx).documents().len(), 3);
            assert_eq!(h.workspace.read(cx).active_index(), Some(2));
        });

        keys(cx, "ctrl-o");
        let chosen = a_path.clone();
        cx.simulate_path_prompt_response(move |_| Some(vec![chosen]));
        cx.run_until_parked();

        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.documents().len(), 3, "no duplicate tab");
            assert_eq!(ws.active_index(), Some(1), "existing tab activated");
        });
    }

    #[gpui::test]
    fn utc_open_bad_closes_placeholder_leaves_no_empty_tab_and_offers_remove_recent(
        cx: &mut TestAppContext,
    ) {
        let dir = TestTempDir::new("utc_open_bad");
        let future_path = dir.file("future.omnia");
        std::fs::write(
            &future_path,
            "(version: 6, revision: 0, part_defs: [], parts: [], wires: [], labels: [], ext: {})",
        )
        .unwrap();
        let corrupt_path = dir.file("corrupt.omnia");
        std::fs::write(&corrupt_path, "(version: 3, parts: [").unwrap();
        let unknown_sym_path = dir.file("unknown.omnia");
        let bad_part = omnia_doc::Part {
            symbol: omnia_doc::SymbolId(999),
            at: Pt::ZERO,
            orient: omnia_doc::Orient::IDENTITY,
            designator: "U1".into(),
            value: "BAD".into(),
        };
        let sym_doc = omnia_doc::Doc::from_items(
            [(
                bad_part,
                vec![Pt::ZERO],
                omnia_doc::Rect::new(Pt::ZERO, Pt::ZERO).unwrap(),
            )],
            [],
            [],
        )
        .unwrap();
        let (sym_bytes, _) = files::serialize_doc(&sym_doc).unwrap();
        std::fs::write(&unknown_sym_path, sym_bytes).unwrap();
        let missing_path = dir.file("missing.omnia");

        type ErrorCheck = fn(&FileErrorReport);
        let (ws, cx) = open_with_workspace(cx, |cx| Workspace::new(None).with_empty_sheet(cx));
        let cases: [(&Path, ErrorCheck); 3] = [
            (&future_path, |err| {
                assert!(
                    matches!(&err.error, FileError::Invalid(msg) if msg.contains("version") && msg.contains('6')),
                    "unexpected error: {:?}",
                    err.error
                );
                assert_eq!(err.actions, vec![ErrorAction::Cancel]);
            }),
            (&corrupt_path, |err| {
                assert!(
                    matches!(&err.error, FileError::Invalid(_)),
                    "unexpected error: {:?}",
                    err.error
                );
                assert_eq!(
                    err.reason.as_ref(),
                    "The file is not a valid Omnia schematic."
                );
                assert_eq!(err.actions, vec![ErrorAction::Cancel]);
            }),
            (&unknown_sym_path, |err| {
                assert_eq!(
                    err.error,
                    FileError::UnknownSymbol(omnia_symbols::UnknownSymbol {
                        symbol: omnia_doc::SymbolId(999)
                    })
                );
                assert_eq!(err.actions, vec![ErrorAction::Cancel]);
            }),
        ];
        for (bad, check_error) in cases {
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| {
                    ws.open_paths(vec![bad.to_path_buf()], window, cx)
                });
            });
            cx.run_until_parked();
            cx.update(|_, cx| {
                let ws_ref = ws.read(cx);
                assert!(
                    ws_ref.documents().is_empty(),
                    "no placeholder/empty tab remains"
                );
                let err = ws_ref.last_file_error().expect("error surfaced");
                let name = bad.file_name().unwrap().to_string_lossy().into_owned();
                assert!(err.file_name.contains(&name), "file_name={}", err.file_name);
                check_error(err);
            });
            cx.update(|_, cx| {
                ws.update(cx, |ws, cx| ws.dismiss_file_error(cx));
            });
        }

        // Missing file opened from RecentFiles offers Remove from Recent and honors it.
        cx.update(|window, cx| {
            let mut recent = RecentFiles::default();
            recent.record(crate::persist::RecentEntry {
                path: missing_path.clone(),
                center: (0, 0),
                zoom: 1.0,
                opened: SystemTime::now(),
                parts: 3,
                preview: None,
            });
            cx.set_global(recent);
            ws.update(cx, |ws, cx| ws.open_recent_index(0, window, cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            {
                let ws_ref = ws.read(cx);
                assert!(ws_ref.documents().is_empty());
                let err = ws_ref.last_file_error().expect("missing recent error");
                assert!(err.file_name.contains("missing.omnia"));
                assert!(err.error.is_missing());
                assert_eq!(err.reason.as_ref(), "The file could not be found.");
                assert_eq!(
                    err.actions,
                    vec![ErrorAction::RemoveFromRecent, ErrorAction::Cancel]
                );
            }
            ws.update(cx, |ws, cx| {
                ws.resolve_file_error(ErrorAction::RemoveFromRecent, window, cx);
            });
            assert!(cx.global::<RecentFiles>().is_empty());
            assert!(ws.read(cx).last_file_error().is_none());
        });
    }

    #[gpui::test]
    fn utc_open_drop_opens_valid_files_and_rejects_non_omnia(cx: &mut TestAppContext) {
        let dir = TestTempDir::new("utc_open_drop");
        let a_path = dir.file("one.omnia");
        let b_path = dir.file("two.omnia");
        let txt_path = dir.file("notes.txt");
        write_omnia_with_parts(&a_path, 1);
        write_omnia_with_parts(&b_path, 2);
        std::fs::write(&txt_path, b"not a schematic").unwrap();

        let (h, cx) = open(cx);
        cx.update(|_, cx| cx.set_global(RecentFiles::default()));
        let dropped = gpui::ExternalPaths(vec![a_path, txt_path, b_path].into());
        cx.update(|window, cx| {
            let _ = window.dispatch_event(
                gpui::PlatformInput::FileDrop(gpui::FileDropEvent::Entered {
                    position: SHEET_POINT,
                    paths: dropped,
                }),
                cx,
            );
            let _ = window.dispatch_event(
                gpui::PlatformInput::FileDrop(gpui::FileDropEvent::Submit {
                    position: SHEET_POINT,
                }),
                cx,
            );
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.documents().len(), 3, "Untitled 1 + two dropped .omnia");
            let err = ws.last_file_error().expect("rejected non-omnia report");
            assert!(err.file_name.contains("notes.txt"), "{}", err.file_name);
        });
    }

    #[gpui::test]
    fn utc_save_untitled_writes_file_clears_modified_and_updates_status_and_recent(
        cx: &mut TestAppContext,
    ) {
        let dir = TestTempDir::new("utc_save_untitled");
        let target_no_ext = dir.file("b");
        let target_omnia = dir.file("b.omnia");

        let (h, cx) = open(cx);
        cx.update(|_, cx| {
            cx.set_global(RecentFiles::default());
            let raw = h
                .workspace
                .read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone();
            raw.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
                    .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();

        keys(cx, "ctrl-s");
        assert!(cx.did_prompt_for_new_path());
        let chosen = target_no_ext.clone();
        cx.simulate_new_path_selection(move |_| Some(chosen));
        cx.run_until_parked();

        assert!(target_omnia.exists());
        let disk = files::load_doc(&target_omnia, &SymbolLibrary::builtin()).unwrap();
        assert_eq!(disk.parts().count(), 1);

        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            let doc = ws.active_document().unwrap().read(cx);
            assert_eq!(doc.name().as_ref(), "b");
            assert!(!doc.is_modified(cx));
            assert_eq!(ws.status_bar().unwrap().read(cx).message(), "Saved b.omnia");
            let recent = cx.global::<RecentFiles>();
            assert!(files::paths_match(&recent.entries()[0].path, &target_omnia));
        });
        assert_eq!(active_title(&h, cx), "b \u{2014} Omnia");
    }

    #[gpui::test]
    fn utc_save_cancel_writes_nothing_keeps_modified_and_raises_no_error(cx: &mut TestAppContext) {
        let dir = TestTempDir::new("utc_save_cancel");
        let (h, cx) = open(cx);
        cx.update(|_, cx| {
            let raw = h
                .workspace
                .read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone();
            raw.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
                    .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();

        keys(cx, "ctrl-s");
        assert!(cx.did_prompt_for_new_path());
        cx.simulate_new_path_selection(|_| None);
        cx.run_until_parked();

        assert_eq!(std::fs::read_dir(&dir.path).unwrap().count(), 0);
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            let doc = ws.active_document().unwrap().read(cx);
            assert!(doc.is_modified(cx));
            assert!(doc.path().is_none());
            assert!(ws.last_file_error().is_none());
        });
    }

    #[gpui::test]
    fn utc_save_fail_keeps_existing_file_modified_state_and_no_temp_files(cx: &mut TestAppContext) {
        let mut dir = TestTempDir::new("utc_save_fail");
        let locked = dir.file("locked.omnia");
        let original = write_omnia_with_parts(&locked, 1);

        let (h, cx) = open(cx);
        cx.update(|_, cx| cx.set_global(RecentFiles::default()));
        cx.update(|window, cx| {
            h.workspace
                .update(cx, |ws, cx| ws.open_paths(vec![locked.clone()], window, cx));
        });
        cx.run_until_parked();

        let orig_locked_perms = std::fs::metadata(&locked).unwrap().permissions();
        let mut perm = orig_locked_perms.clone();
        perm.set_readonly(true);
        std::fs::set_permissions(&locked, perm).unwrap();
        dir.restore_on_drop(locked.clone(), orig_locked_perms);

        cx.update(|_, cx| {
            let raw = h
                .workspace
                .read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone();
            raw.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R2", 20))
                    .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();

        keys(cx, "ctrl-s");
        cx.run_until_parked();

        assert_eq!(std::fs::read(&locked).unwrap(), original);
        for entry in std::fs::read_dir(&dir.path).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.contains(".tmp"), "stray temp file {name}");
        }
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            let doc = ws.active_document().unwrap().read(cx);
            assert!(doc.is_modified(cx));
            let err = ws.last_file_error().expect("save error surfaced");
            assert!(err.file_name.contains("locked.omnia"));
            assert!(matches!(err.error, FileError::Write { .. }));
            assert_eq!(
                err.actions,
                vec![ErrorAction::Retry, ErrorAction::SaveAs, ErrorAction::Cancel]
            );
        });

        // Cross-platform unwritable parent path (regular file blocking directory creation).
        let file_blocker = dir.file("file_blocker");
        std::fs::write(&file_blocker, b"blocker").unwrap();
        let bad_parent_target = file_blocker.join("child.omnia");
        keys(cx, "escape");
        assert!(cx.debug_bounds("modal-scrim").is_none());
        keys(cx, "ctrl-shift-s");
        assert!(cx.did_prompt_for_new_path());
        cx.simulate_new_path_selection(move |_| Some(bad_parent_target));
        cx.run_until_parked();
        assert_eq!(std::fs::read(&file_blocker).unwrap(), b"blocker");
        for entry in std::fs::read_dir(&dir.path).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.contains(".tmp"), "stray temp file {name}");
        }
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            let doc = ws.active_document().unwrap().read(cx);
            assert!(doc.is_modified(cx));
            let err = ws
                .last_file_error()
                .expect("unwritable parent error surfaced");
            assert!(err.file_name.contains("child.omnia"));
            assert!(matches!(err.error, FileError::Write { .. }));
            assert_eq!(
                err.actions,
                vec![ErrorAction::Retry, ErrorAction::SaveAs, ErrorAction::Cancel]
            );
        });

        // Unix 0o555 read-only directory save failure in the app flow.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let ro_dir = dir.file("ro_dir");
            std::fs::create_dir_all(&ro_dir).unwrap();
            let orig_dir_perms = std::fs::metadata(&ro_dir).unwrap().permissions();
            std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            dir.restore_on_drop(ro_dir.clone(), orig_dir_perms);

            let ro_dir_target = ro_dir.join("in_ro.omnia");
            keys(cx, "escape");
            assert!(cx.debug_bounds("modal-scrim").is_none());
            keys(cx, "ctrl-shift-s");
            assert!(cx.did_prompt_for_new_path());
            let target_pick = ro_dir_target.clone();
            cx.simulate_new_path_selection(move |_| Some(target_pick));
            cx.run_until_parked();
            assert!(!ro_dir_target.exists());
            for entry in std::fs::read_dir(&ro_dir).unwrap() {
                let name = entry.unwrap().file_name().to_string_lossy().into_owned();
                assert!(!name.contains(".tmp"), "stray temp file {name}");
            }
            cx.update(|_, cx| {
                let ws = h.workspace.read(cx);
                let doc = ws.active_document().unwrap().read(cx);
                assert!(doc.is_modified(cx));
                let err = ws.last_file_error().expect("ro_dir save error surfaced");
                assert!(err.file_name.contains("in_ro.omnia"));
                assert_eq!(
                    err.actions,
                    vec![ErrorAction::Retry, ErrorAction::SaveAs, ErrorAction::Cancel]
                );
            });
        }

        // Save As over a path open in another tab is refused without overwriting.
        keys(cx, "escape");
        assert!(cx.debug_bounds("modal-scrim").is_none());
        let other = dir.file("other.omnia");
        write_omnia_with_parts(&other, 3);
        cx.update(|window, cx| {
            h.workspace
                .update(cx, |ws, cx| ws.open_paths(vec![other.clone()], window, cx));
        });
        cx.run_until_parked();
        keys(cx, "ctrl-shift-s");
        assert!(cx.did_prompt_for_new_path());
        let dup_target = locked.clone();
        cx.simulate_new_path_selection(move |_| Some(dup_target));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            let err = ws.last_file_error().expect("already-open save refused");
            assert_eq!(err.actions, vec![ErrorAction::Cancel]);
        });
    }

    #[gpui::test]
    fn ud7_edit_during_save_keeps_modified_and_reopen_restores_camera(cx: &mut TestAppContext) {
        let dir = TestTempDir::new("ud7_camera_edit");
        let path = dir.file("cam.omnia");
        write_omnia_with_parts(&path, 1);

        let (h, cx) = open(cx);
        cx.update(|_, cx| cx.set_global(RecentFiles::default()));
        cx.update(|window, cx| {
            h.workspace
                .update(cx, |ws, cx| ws.open_paths(vec![path.clone()], window, cx));
        });
        cx.run_until_parked();

        // Zoom/pan away from origin and verify save + edit-before-completion.
        cx.update(|window, cx| {
            let canvas = h.workspace.read(cx).canvas().unwrap().clone();
            canvas.update(cx, |canvas, cx| {
                canvas.zoom_step(2, window, cx);
            });
            let raw = h
                .workspace
                .read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone();
            raw.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R2", 12))
                    .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| ws.save_active(window, cx));
            assert_eq!(
                h.workspace
                    .read(cx)
                    .active_document()
                    .unwrap()
                    .read(cx)
                    .state(),
                DocState::Saving
            );
            // Concurrent Save / Save As while a save is already in flight is a no-op.
            h.workspace.update(cx, |ws, cx| {
                ws.save_active(window, cx);
                ws.save_active_as(window, cx);
            });
            // Apply an edit while the background save is in flight.
            let raw = h
                .workspace
                .read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone();
            raw.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R3", 24))
                    .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(!cx.did_prompt_for_new_path());

        let disk = files::load_doc(&path, &SymbolLibrary::builtin()).unwrap();
        assert_eq!(disk.parts().count(), 2, "file contains pre-edit snapshot");
        let expected_zoom = cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            let doc = ws.active_document().unwrap().read(cx);
            assert!(
                doc.is_modified(cx),
                "later edit keeps document modified after in-flight save succeeds (UINV7)"
            );
            doc.canvas().read(cx).camera().zoom()
        });

        // Clean save so close proceeds directly, then reopen and verify camera restore.
        keys(cx, "ctrl-s");
        cx.run_until_parked();
        keys(cx, "ctrl-w");
        cx.run_until_parked();
        cx.update(|window, cx| {
            h.workspace
                .update(cx, |ws, cx| ws.open_paths(vec![path.clone()], window, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let zoom = h
                .workspace
                .read(cx)
                .canvas()
                .unwrap()
                .read(cx)
                .camera()
                .zoom();
            assert!((zoom - expected_zoom).abs() < 1e-6);
        });
    }

    #[gpui::test]
    fn close_tab_handles_ctrl_w_middle_click_hover_x_and_dirty_guard(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        keys(cx, "ctrl-n ctrl-n");
        cx.update(|_, cx| assert_eq!(h.workspace.read(cx).documents().len(), 3));

        // Close clean active tab via Ctrl+W.
        keys(cx, "ctrl-w");
        cx.update(|_, cx| assert_eq!(h.workspace.read(cx).documents().len(), 2));

        // Close clean tab 0 via middle-click.
        let tab0 = rect(bounds(cx, &tab_selector(0)));
        let mid = point(px(tab0.0 + tab0.2 * 0.5), px(tab0.1 + tab0.3 * 0.5));
        cx.simulate_mouse_down(mid, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(mid, MouseButton::Middle, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(h.workspace.read(cx).documents().len(), 1));

        // Dirty tab refuses silent close and records hook for U2.4.
        cx.update(|_, cx| {
            let raw = h
                .workspace
                .read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone();
            raw.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
                    .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        keys(cx, "ctrl-w");
        cx.update(|_, cx| {
            let doc = h.workspace.read(cx).active_document().unwrap().clone();
            assert_eq!(h.workspace.read(cx).documents().len(), 1);
            assert_eq!(h.workspace.read(cx).pending_close_dirty(), Some(&doc));
        });
        keys(cx, "escape");
        cx.update(|_, cx| {
            assert!(h.workspace.read(cx).pending_close_dirty().is_none());
        });

        let tab0 = rect(bounds(cx, &tab_selector(0)));
        cx.simulate_mouse_move(
            point(px(tab0.0 + tab0.2 * 0.5), px(tab0.1 + tab0.3 * 0.5)),
            None,
            Modifiers::none(),
        );
        cx.run_until_parked();
        click_on(cx, "tab-0-close");
        cx.update(|window, cx| {
            let doc = h.workspace.read(cx).active_document().unwrap().clone();
            assert_eq!(h.workspace.read(cx).documents().len(), 1);
            assert_eq!(h.workspace.read(cx).pending_close_dirty(), Some(&doc));
            h.workspace
                .update(cx, |ws, cx| ws.force_close_document(&doc, window, cx));
            assert!(h.workspace.read(cx).documents().is_empty());
        });
    }

    #[gpui::test]
    fn cli_paths_open_documents_and_surface_missing_path(cx: &mut TestAppContext) {
        let dir = TestTempDir::new("cli_paths");
        let valid = dir.file("cli.omnia");
        let missing = dir.file("nope.omnia");
        write_omnia_with_parts(&valid, 4);

        let (ws, cx) = open_with_workspace(cx, move |cx| {
            Workspace::new(None).with_paths(vec![valid.clone(), missing.clone()], cx)
        });
        cx.update(|_, cx| {
            let ws_ref = ws.read(cx);
            assert_eq!(ws_ref.documents().len(), 1);
            assert_eq!(ws_ref.active_counts(), Some((4, 8)));
            let err = ws_ref.last_file_error().expect("missing CLI path reported");
            assert!(err.file_name.contains("nope.omnia"), "{}", err.file_name);
        });
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum RustToken {
        Ident(String),
        ColonColon,
        Hash,
        LBracket,
        RBracket,
        LBrace,
        RBrace,
        LParen,
        RParen,
        Dot,
        Semi,
        Other,
    }

    fn tokenize_rust(src: &str) -> Vec<(usize, RustToken)> {
        let bytes = src.as_bytes();
        let mut tokens = Vec::new();
        let mut i = 0;
        let mut line = 1usize;

        let is_ident_start = |b: u8| b.is_ascii_alphabetic() || b == b'_';
        let is_ident_cont = |b: u8| b.is_ascii_alphanumeric() || b == b'_';

        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\n' {
                line += 1;
                i += 1;
                continue;
            }
            if b.is_ascii_whitespace() {
                i += 1;
                continue;
            }
            if bytes[i..].starts_with(b"//") {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if bytes[i..].starts_with(b"/*") {
                i += 2;
                let mut depth = 1usize;
                while i < bytes.len() && depth > 0 {
                    if bytes[i..].starts_with(b"/*") {
                        depth += 1;
                        i += 2;
                    } else if bytes[i..].starts_with(b"*/") {
                        depth -= 1;
                        i += 2;
                    } else {
                        if bytes[i] == b'\n' {
                            line += 1;
                        }
                        i += 1;
                    }
                }
                continue;
            }
            let raw_prefix = if bytes[i..].starts_with(b"br") || bytes[i..].starts_with(b"cr") {
                Some(2)
            } else if b == b'r' {
                Some(1)
            } else {
                None
            };
            if let Some(plen) = raw_prefix {
                let mut j = i + plen;
                let mut hashes = 0usize;
                while j < bytes.len() && bytes[j] == b'#' {
                    hashes += 1;
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'"' {
                    j += 1;
                    while j < bytes.len() {
                        if bytes[j] == b'\n' {
                            line += 1;
                        }
                        if bytes[j] == b'"'
                            && j + 1 + hashes <= bytes.len()
                            && bytes[j + 1..j + 1 + hashes].iter().all(|&c| c == b'#')
                        {
                            j += 1 + hashes;
                            break;
                        }
                        j += 1;
                    }
                    tokens.push((line, RustToken::Other));
                    i = j;
                    continue;
                }
            }
            if bytes[i..].starts_with(b"r#") && i + 2 < bytes.len() && is_ident_start(bytes[i + 2])
            {
                let start = i + 2;
                let mut j = start + 1;
                while j < bytes.len() && is_ident_cont(bytes[j]) {
                    j += 1;
                }
                tokens.push((line, RustToken::Ident(src[start..j].to_owned())));
                i = j;
                continue;
            }
            let str_prefix = if bytes[i..].starts_with(b"b\"") || bytes[i..].starts_with(b"c\"") {
                Some(2)
            } else if b == b'"' {
                Some(1)
            } else {
                None
            };
            if let Some(plen) = str_prefix {
                let mut j = i + plen;
                while j < bytes.len() {
                    if bytes[j] == b'\n' {
                        line += 1;
                    }
                    if bytes[j] == b'\\' {
                        if j + 1 < bytes.len() && bytes[j + 1] == b'\n' {
                            line += 1;
                        }
                        j = (j + 2).min(bytes.len());
                        continue;
                    }
                    if bytes[j] == b'"' {
                        j += 1;
                        break;
                    }
                    j += 1;
                }
                tokens.push((line, RustToken::Other));
                i = j;
                continue;
            }
            if bytes[i..].starts_with(b"b'") || b == b'\'' {
                let quote_at = if b == b'b' { i + 1 } else { i };
                let after = quote_at + 1;
                if after < bytes.len() {
                    if bytes[after] == b'\\' {
                        let mut j = (after + 2).min(bytes.len());
                        while j < bytes.len() && bytes[j] != b'\'' && bytes[j] != b'\n' {
                            j += 1;
                        }
                        if j < bytes.len() && bytes[j] == b'\'' {
                            j += 1;
                        }
                        tokens.push((line, RustToken::Other));
                        i = j;
                        continue;
                    }
                    if let Some(ch) = src[after..].chars().next() {
                        let next = after + ch.len_utf8();
                        if next < bytes.len() && bytes[next] == b'\'' && ch != '\'' {
                            tokens.push((line, RustToken::Other));
                            i = next + 1;
                            continue;
                        }
                    }
                }
                let mut j = after;
                if j < bytes.len() && is_ident_start(bytes[j]) {
                    while j < bytes.len() && is_ident_cont(bytes[j]) {
                        j += 1;
                    }
                }
                tokens.push((line, RustToken::Other));
                i = j;
                continue;
            }
            if is_ident_start(b) {
                let start = i;
                i += 1;
                while i < bytes.len() && is_ident_cont(bytes[i]) {
                    i += 1;
                }
                tokens.push((line, RustToken::Ident(src[start..i].to_owned())));
                continue;
            }
            if bytes[i..].starts_with(b"::") {
                tokens.push((line, RustToken::ColonColon));
                i += 2;
                continue;
            }
            let tok = match b {
                b'#' => RustToken::Hash,
                b'[' => RustToken::LBracket,
                b']' => RustToken::RBracket,
                b'{' => RustToken::LBrace,
                b'}' => RustToken::RBrace,
                b'(' => RustToken::LParen,
                b')' => RustToken::RParen,
                b'.' => RustToken::Dot,
                b';' => RustToken::Semi,
                _ => RustToken::Other,
            };
            tokens.push((line, tok));
            i += 1;
        }
        tokens
    }

    fn is_test_attr(attr: &[RustToken]) -> bool {
        if matches!(attr, [RustToken::Ident(name)] if name == "test") {
            return true;
        }
        if matches!(
            attr,
            [RustToken::Ident(ns), RustToken::ColonColon, RustToken::Ident(name)]
                if ns == "gpui" && name == "test"
        ) {
            return true;
        }
        if !matches!(attr.first(), Some(RustToken::Ident(name)) if name == "cfg")
            || !matches!(attr.get(1), Some(RustToken::LParen))
        {
            return false;
        }
        let mut paren_depth = 0usize;
        let mut skip_depth: Option<usize> = None;
        for (idx, tok) in attr.iter().enumerate() {
            match tok {
                RustToken::LParen => {
                    paren_depth += 1;
                    if skip_depth.is_none()
                        && matches!(
                            idx.checked_sub(1).and_then(|prev| attr.get(prev)),
                            Some(RustToken::Ident(name)) if name == "not" || name == "any"
                        )
                    {
                        skip_depth = Some(paren_depth);
                    }
                }
                RustToken::RParen => {
                    if skip_depth == Some(paren_depth) {
                        skip_depth = None;
                    }
                    paren_depth = paren_depth.saturating_sub(1);
                }
                RustToken::Ident(name) if skip_depth.is_none() && name == "test" => return true,
                _ => {}
            }
        }
        false
    }

    fn doc_apply_calls_in_non_test_code(src: &str) -> Vec<(usize, &'static str)> {
        let tokens = tokenize_rust(src);
        let mut found = Vec::new();
        let mut brace_depth = 0usize;
        let mut paren_depth = 0usize;
        let mut bracket_depth = 0usize;
        let mut pending_test_item = false;
        let mut test_depth: Option<usize> = None;
        let mut idx = 0usize;

        while idx < tokens.len() {
            let (line, ref tok) = tokens[idx];
            if test_depth.is_none()
                && paren_depth == 0
                && bracket_depth == 0
                && *tok == RustToken::Hash
                && matches!(tokens.get(idx + 1), Some((_, RustToken::LBracket)))
            {
                let mut end = idx + 2;
                let mut inner_brackets = 1usize;
                while end < tokens.len() && inner_brackets > 0 {
                    match tokens[end].1 {
                        RustToken::LBracket => inner_brackets += 1,
                        RustToken::RBracket => inner_brackets -= 1,
                        _ => {}
                    }
                    end += 1;
                }
                let attr_end = if inner_brackets == 0 { end - 1 } else { end };
                let attr_tokens: Vec<RustToken> = tokens[idx + 2..attr_end]
                    .iter()
                    .map(|(_, t)| t.clone())
                    .collect();
                if is_test_attr(&attr_tokens) {
                    pending_test_item = true;
                }
                idx = end;
                continue;
            }

            match tok {
                RustToken::LBrace => {
                    brace_depth += 1;
                    if pending_test_item && test_depth.is_none() {
                        test_depth = Some(brace_depth);
                        pending_test_item = false;
                    }
                }
                RustToken::RBrace => {
                    if test_depth == Some(brace_depth) {
                        test_depth = None;
                    }
                    brace_depth = brace_depth.saturating_sub(1);
                }
                RustToken::LParen => paren_depth += 1,
                RustToken::RParen => paren_depth = paren_depth.saturating_sub(1),
                RustToken::LBracket => bracket_depth += 1,
                RustToken::RBracket => bracket_depth = bracket_depth.saturating_sub(1),
                RustToken::Semi if paren_depth == 0 && bracket_depth == 0 => {
                    pending_test_item = false;
                }
                _ => {}
            }

            if test_depth.is_none() && !pending_test_item {
                if let (
                    Some((_, RustToken::Ident(ty))),
                    Some((_, RustToken::ColonColon)),
                    Some((_, RustToken::Ident(method))),
                ) = (tokens.get(idx), tokens.get(idx + 1), tokens.get(idx + 2))
                    && ty == "Doc"
                    && method == "apply"
                {
                    found.push((line, "Doc::apply"));
                }
                if let (
                    Some((_, RustToken::Dot)),
                    Some((_, RustToken::Ident(method))),
                    Some((_, RustToken::LParen)),
                ) = (tokens.get(idx), tokens.get(idx + 1), tokens.get(idx + 2))
                    && method == "apply"
                {
                    found.push((line, ".apply("));
                }
            }
            idx += 1;
        }
        found
    }

    fn scan_non_test_doc_apply(dir: &Path, hits: &mut Vec<String>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
            .map(|entry| entry.expect("directory entry").path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                scan_non_test_doc_apply(&path, hits);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                let text = std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
                for (line, kind) in doc_apply_calls_in_non_test_code(&text) {
                    hits.push(format!("{}:{line}: {kind}", path.display()));
                }
            }
        }
    }

    #[test]
    fn uinv14_omnia_app_has_no_doc_apply_outside_tests() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        assert!(src.is_dir(), "{} is missing", src.display());
        let mut hits = Vec::new();
        scan_non_test_doc_apply(&src, &mut hits);
        // UINV14's one exception (owner decision 2026-12-07, A4.2): the agent host's
        // `DocHost::apply`, which omnia-agent gates (AINV1, AINV13, AD4). Exactly one call.
        let agent_host = src.join("agent_host.rs").display().to_string();
        let (allowed, hits): (Vec<_>, Vec<_>) = hits
            .into_iter()
            .partition(|hit| hit.starts_with(&format!("{agent_host}:")));
        assert_eq!(
            allowed.len(),
            1,
            "UINV14: agent_host.rs may call Doc::apply exactly once (AppDocHost::apply):\n{}",
            allowed.join("\n")
        );
        // Pinned to `fn apply` inside `impl DocHost for AppDocHost`, not anywhere in the file.
        let text = std::fs::read_to_string(src.join("agent_host.rs")).expect("agent_host.rs");
        let lines: Vec<&str> = text.lines().collect();
        let find = |from: usize, needle: &str| {
            (from..lines.len())
                .find(|&i| lines[i].trim_start().starts_with(needle))
                .unwrap_or_else(|| panic!("agent_host.rs: `{needle}` not found"))
        };
        let imp = find(0, "impl DocHost for AppDocHost");
        let start = find(imp, "fn apply(") + 1;
        let end = find(start, "fn undo(") + 1;
        let line: usize = allowed[0]
            .strip_prefix(&format!("{agent_host}:"))
            .and_then(|rest| rest.split_once(':'))
            .and_then(|(l, _)| l.parse().ok())
            .expect("hit line");
        assert!(
            (start..end).contains(&line),
            "UINV14: the allowed Doc::apply at line {line} is not in AppDocHost::apply \
             (lines {start}..{end})"
        );
        assert!(
            hits.is_empty(),
            "UINV14: non-test code in omnia-app must not call Doc::apply:\n{}",
            hits.join("\n")
        );
    }

    #[test]
    fn uinv14_scanner_catches_planted_calls_and_respects_test_scopes() {
        let planted_static = format!(
            "fn prod(doc: &mut Doc) {{ let _ = {}::apply(doc, cmd); }}",
            "Doc"
        );
        assert_eq!(
            doc_apply_calls_in_non_test_code(&planted_static),
            vec![(1, "Doc::apply")]
        );

        let planted_method = format!("fn prod(doc: &mut Doc) {{ doc.{}(cmd); }}", "apply");
        assert_eq!(
            doc_apply_calls_in_non_test_code(&planted_method),
            vec![(1, ".apply(")]
        );

        let after_cfg_test = format!(
            "#[cfg(test)]\nmod tests {{ fn t() {{ doc.{}(cmd); }} }}\nfn prod() {{ {}::apply(doc, cmd); }}",
            "apply", "Doc"
        );
        assert_eq!(
            doc_apply_calls_in_non_test_code(&after_cfg_test),
            vec![(3, "Doc::apply")]
        );

        let cfg_not_test = format!("#[cfg(not(test))]\nfn prod() {{ doc.{}(cmd); }}", "apply");
        assert_eq!(
            doc_apply_calls_in_non_test_code(&cfg_not_test),
            vec![(2, ".apply(")]
        );

        let allowed = format!(
            "#[cfg(test)]\nmod tests {{ fn t() {{ doc.{}(cmd); {}::apply(doc, cmd); }} }}\n#[gpui::test]\nfn g() {{ doc.{}(cmd); }}\nfn prod() {{ let s = \"{}::apply\"; /* doc.{}(cmd); */ self.apply_active_index(); }}",
            "apply", "Doc", "apply", "Doc", "apply"
        );
        assert!(doc_apply_calls_in_non_test_code(&allowed).is_empty());
    }

    #[gpui::test]
    fn utc_disabled_edit_actions_with_no_selection_change_nothing(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let doc_handle = doc_at(&h, 0, cx);
        let raw_doc = cx.update(|_, cx| doc_handle.read(cx).doc().clone());
        let menu_bar = cx.update(|_, cx| h.workspace.read(cx).menu_bar().unwrap().clone());
        let state_entity = cx.update(|_, cx| h.workspace.read(cx).command_state().unwrap().clone());

        cx.update(|_, cx| {
            raw_doc.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
                    .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();

        let assert_unchanged = |cx: &mut VisualTestContext,
                                expected_rev: u64,
                                expected_cursor: u64,
                                expected_state: CommandState| {
            cx.update(|_, cx| {
                let d = raw_doc.read(cx);
                assert_eq!(d.revision(), expected_rev);
                assert_eq!(d.history_cursor(), expected_cursor);
                assert_eq!(d.part_count(), 1);
                assert_eq!(*state_entity.read(cx), expected_state);
                assert!(!SheetCanvas::has_clip(cx));
            });
        };

        // Check both with the flags off and with them on + no selection/clip (UTC-disabled).
        for enable_flags in [false, true] {
            cx.update(|_, cx| {
                state_entity.update(cx, |s, cx| {
                    s.canvas_edits.delete = enable_flags;
                    s.canvas_edits.clipboard = enable_flags;
                    cx.notify();
                });
            });
            cx.run_until_parked();

            let (rev, cursor, state_snapshot) = cx.update(|_, cx| {
                let d = raw_doc.read(cx);
                let s = *state_entity.read(cx);
                assert!(!s.has_selection);
                assert!(!s.has_clip);
                for id in ["edit.delete", "edit.cut", "edit.copy", "edit.paste"] {
                    assert!(
                        !(actions::action_spec(id).unwrap().enabled)(&s),
                        "{id} must be disabled (enable_flags={enable_flags})"
                    );
                }
                (d.revision(), d.history_cursor(), s)
            });

            for key in ["delete", "ctrl-x", "ctrl-c", "ctrl-v"] {
                keys(cx, key);
                assert_unchanged(cx, rev, cursor, state_snapshot);
            }

            keys(cx, "alt-e");
            let entries = crate::chrome::menu_bar::menu_entries(
                actions::TopMenu::Edit,
                &SymbolLibrary::builtin(),
                &[],
            );
            for _ in 0..entries.len() {
                let highlighted = cx.update(|_, cx| menu_bar.read(cx).highlighted());
                if let Some(row) = highlighted[0]
                    && let crate::chrome::menu_bar::MenuEntry::Action(spec) = &entries[row]
                {
                    assert!(
                        !["edit.delete", "edit.cut", "edit.copy", "edit.paste"].contains(&spec.id),
                        "disabled {} must be skipped in Edit menu (enable_flags={enable_flags})",
                        spec.id
                    );
                }
                keys(cx, "down");
            }
            let activations_before = cx.update(|_, cx| menu_bar.read(cx).activation_count());
            for selector in [
                "menu-item-edit.delete",
                "menu-item-edit.cut",
                "menu-item-edit.copy",
                "menu-item-edit.paste",
            ] {
                click_on(cx, selector);
                assert_eq!(
                    cx.update(|_, cx| menu_bar.read(cx).mode()),
                    crate::chrome::menu_bar::MenuBarMode::Open(actions::TopMenu::Edit),
                    "clicking disabled {selector} keeps Edit menu open"
                );
                assert_eq!(
                    cx.update(|_, cx| menu_bar.read(cx).activation_count()),
                    activations_before
                );
                assert_unchanged(cx, rev, cursor, state_snapshot);
            }
            keys(cx, "escape");
            assert_eq!(
                cx.update(|_, cx| menu_bar.read(cx).mode()),
                crate::chrome::menu_bar::MenuBarMode::Closed
            );

            for selector in [
                "toolbar-edit.cut",
                "toolbar-edit.copy",
                "toolbar-edit.paste",
            ] {
                assert!(cx.debug_bounds(selector).is_some());
                click_on(cx, selector);
                assert_unchanged(cx, rev, cursor, state_snapshot);
            }
        }
    }

    fn focus_toolbox(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> FocusHandle {
        let focus = cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                let focus = cx.focus_handle();
                ws.sheet.as_mut().unwrap().toolbox_focus = Some(focus.clone());
                ws.toggle_panel(Panel::Toolbox, cx);
                focus
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(focus.is_rendered(window));
            window.focus(&focus, cx);
        });
        cx.run_until_parked();
        focus
    }

    #[gpui::test]
    fn u5_1_inv5_menu_undo_and_dock_shortcuts_step_canvas_drag_once(cx: &mut TestAppContext) {
        let dir = TestTempDir::new("u5_1_drag");
        let path = dir.file("drag.omnia");
        write_omnia_with_parts(&path, 1);
        let (workspace, cx) = open_with_workspace(cx, move |cx| {
            Workspace::new(None).with_paths(vec![path], cx)
        });
        let (canvas, raw) = cx.update(|_, cx| {
            let doc = workspace.read(cx).active_document().unwrap().read(cx);
            assert_eq!(doc.state(), DocState::Ready);
            (doc.canvas().clone(), doc.doc().clone())
        });

        let end = Pt {
            x: 6 * omnia_doc::GRID_NM,
            y: 2 * omnia_doc::GRID_NM,
        };
        let (start_px, end_px, revision) = cx.update(|_, cx| {
            let camera = canvas.read(cx).camera();
            (
                camera.world_to_pixels(Pt::ZERO),
                camera.world_to_pixels(end),
                raw.read(cx).revision(),
            )
        });
        let assert_history = |cx: &mut VisualTestContext, at, modified, undo, redo| {
            cx.update(|_, cx| {
                let ws = workspace.read(cx);
                let state = ws.command_state().unwrap().read(cx);
                assert_eq!(
                    (state.modified, state.can_undo, state.can_redo),
                    (modified, undo, redo)
                );
                assert_eq!(raw.read(cx).parts().next().unwrap().1.at, at);
                assert_eq!(raw.read(cx).part_count(), 1);
                assert_eq!(
                    ws.tab_strip().unwrap().read(cx).tabs()[0].modified,
                    modified
                );
                let title = ws.title_bar().unwrap().read(cx).title();
                assert_eq!(
                    title.as_ref(),
                    crate::chrome::title_bar::window_title(Some("drag"), modified)
                );
            });
        };
        assert_history(cx, Pt::ZERO, false, false, false);
        cx.simulate_mouse_move(start_px, None, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_mouse_down(start_px, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(end_px, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let state = canvas.read(cx).tool_state(cx);
            assert!(
                matches!(state, omnia_canvas::tool::ToolState::Dragging(_)),
                "expected drag from {start_px:?} to {end_px:?}, got {state:?}"
            );
            assert_eq!(raw.read(cx).revision(), revision);
        });
        cx.simulate_mouse_up(end_px, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| raw.read(cx).revision()), revision + 1);
        assert_history(cx, end, true, true, false);

        let dock = focus_toolbox(&workspace, cx);
        click_on(cx, "menu-edit");
        click_on(cx, "menu-item-edit.undo");
        assert!(cx.update(|window, _| dock.is_focused(window)));
        assert_history(cx, Pt::ZERO, false, false, true);

        keys(cx, "ctrl-y");
        assert_history(cx, end, true, true, false);
        click_on(cx, "menu-edit");
        keys(cx, "ctrl-z");
        assert_history(cx, Pt::ZERO, false, false, true);
        assert!(cx.update(|window, _| dock.is_focused(window)));
        keys(cx, "escape");

        // A tab switch while the pointer is captured ends the gesture with no edit (C4).
        let at = cx.update(|_, cx| canvas.read(cx).camera().world_to_pixels(Pt::ZERO));
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        assert!(cx.update(|window, _| window.captured_hitbox().is_some()));
        keys(cx, "ctrl-n");
        cx.update(|window, cx| {
            assert!(window.captured_hitbox().is_none());
            assert_eq!(workspace.read(cx).active_index(), Some(1));
            assert_eq!(
                canvas.read(cx).tool_state(cx).phase(),
                omnia_canvas::tool::ToolPhase::Idle
            );
            let active_state = workspace.read(cx).command_state().unwrap().read(cx);
            assert!(!active_state.modified && !active_state.can_undo && !active_state.can_redo);
        });
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        click_on(cx, "tab-0");
        assert_history(cx, Pt::ZERO, false, false, true);
    }

    #[gpui::test]
    fn u5_1_edit_and_wire_actions_work_from_menus_and_shortcuts(cx: &mut TestAppContext) {
        use omnia_doc::Orient;

        let (h, cx) = open(cx);
        let doc = doc_at(&h, 0, cx);
        let (raw, sheet_focus) = cx.update(|_, cx| {
            let raw = doc.read(cx).doc().clone();
            raw.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
                    .unwrap();
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R2", 8))
                    .unwrap();
                cx.notify();
            });
            let focus = h.canvas.read(cx).focus_handle().clone();
            (raw, focus)
        });
        let dock = focus_toolbox(&h.workspace, cx);

        click_on(cx, "menu-edit");
        click_on(cx, "menu-item-edit.select_all");
        cx.update(|_, cx| {
            let overlay = h.canvas.read(cx).overlay().unwrap();
            assert_eq!(overlay.read(cx).selection().len(), 2);
        });

        let assert_orientation = |cx: &mut VisualTestContext, expected| {
            cx.update(|_, cx| {
                let raw = raw.read(cx);
                assert_eq!(raw.part_count(), 2);
                assert!(raw.parts().all(|(_, part)| part.orient == expected));
            });
        };
        keys(cx, "r x y w");
        assert_orientation(cx, Orient::IDENTITY);
        assert_eq!(cx.update(|_, cx| h.canvas.read(cx).tool(cx)), Tool::Select);
        let actions = [
            ("r", "menu-item-edit.rotate", Orient::ROT_90),
            ("x", "menu-item-edit.mirror_horizontal", Orient::FLIP_X),
            ("y", "menu-item-edit.mirror_vertical", Orient::FLIP_Y),
        ];
        let mut expected = Orient::IDENTITY;
        for (_, item, by) in actions {
            click_on(cx, "menu-edit");
            click_on(cx, item);
            expected = expected.then(by);
            assert_orientation(cx, expected);
            assert!(cx.update(|window, _| dock.is_focused(window)));
        }

        click_on(cx, "menu-edit");
        click_on(cx, "menu-item-edit.delete");
        assert_eq!(cx.update(|_, cx| raw.read(cx).part_count()), 0);
        keys(cx, "ctrl-z ctrl-a");
        cx.update(|_, cx| {
            let overlay = h.canvas.read(cx).overlay().unwrap();
            assert_eq!(overlay.read(cx).selection().len(), 2);
        });

        click_on(cx, "menu-place");
        click_on(cx, "menu-item-place.wire");
        assert!(cx.update(|window, _| sheet_focus.is_focused(window)));
        assert_eq!(cx.update(|_, cx| h.canvas.read(cx).tool(cx)), Tool::Wire);
        keys(cx, "escape");
        assert_eq!(cx.update(|_, cx| h.canvas.read(cx).tool(cx)), Tool::Select);
        keys(cx, "w");
        assert_eq!(cx.update(|_, cx| h.canvas.read(cx).tool(cx)), Tool::Wire);
        keys(cx, "escape");

        keys(cx, "ctrl-a");
        for (key, _, by) in actions {
            keys(cx, key);
            expected = expected.then(by);
            assert_orientation(cx, expected);
        }
        keys(cx, "delete");
        assert_eq!(cx.update(|_, cx| raw.read(cx).part_count()), 0);

        keys(cx, "w");
        let a = Pt::ZERO;
        let b = Pt {
            x: 4 * omnia_doc::GRID_NM,
            y: 0,
        };
        let (start, end, revision) = cx.update(|_, cx| {
            let camera = h.canvas.read(cx).camera();
            (
                camera.world_to_pixels(a),
                camera.world_to_pixels(b),
                raw.read(cx).revision(),
            )
        });
        cx.simulate_click(start, Modifiers::none());
        cx.simulate_mouse_move(end, None, Modifiers::none());
        cx.simulate_click(end, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let raw = raw.read(cx);
            assert_eq!(raw.revision(), revision + 1);
            assert_eq!(
                raw.wires().map(|(_, wire)| *wire).collect::<Vec<_>>(),
                [omnia_doc::Wire { a, b }]
            );
        });
    }

    #[gpui::test]
    fn u5_1_menu_canvas_actions_do_not_recurse_while_editing_label(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let doc = doc_at(&h, 0, cx);
        let (raw, label_pos, revision) = cx.update(|_, cx| {
            let raw = doc.read(cx).doc().clone();
            raw.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 8))
                    .unwrap();
                doc.apply(omnia_doc::Command::AddLabel(omnia_doc::Label {
                    at: Pt::ZERO,
                    text: "VIN".into(),
                }))
                .unwrap();
                cx.notify();
            });
            let pos = h.canvas.read(cx).camera().world_to_pixels(Pt::ZERO);
            let revision = raw.read(cx).revision();
            (raw, pos, revision)
        });
        cx.run_until_parked();

        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: label_pos,
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_mouse_up(label_pos, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(
            cx.update(|_, cx| h.canvas.read(cx).is_editing_label(cx)),
            "double-clicking a net label must open the inline label editor"
        );

        let menu_items = [
            ("menu-edit", "menu-item-edit.rotate"),
            ("menu-edit", "menu-item-edit.mirror_horizontal"),
            ("menu-edit", "menu-item-edit.mirror_vertical"),
            ("menu-place", "menu-item-place.wire"),
        ];
        // With focus inside the label editor (on the canvas focus handle), clicking any of the
        // four menu actions must neither stack-overflow nor alter the document/tool.
        for (menu, item) in menu_items {
            click_on(cx, menu);
            click_on(cx, item);
            cx.update(|_, cx| {
                assert!(h.canvas.read(cx).is_editing_label(cx));
                assert_eq!(h.canvas.read(cx).tool(cx), Tool::Select);
                assert_eq!(raw.read(cx).revision(), revision);
            });
        }

        // Same guard when focus is in a dock while the label editor is still open.
        let _dock = focus_toolbox(&h.workspace, cx);
        for (menu, item) in menu_items {
            click_on(cx, menu);
            click_on(cx, item);
            cx.update(|_, cx| {
                assert!(h.canvas.read(cx).is_editing_label(cx));
                assert_eq!(h.canvas.read(cx).tool(cx), Tool::Select);
                assert_eq!(raw.read(cx).revision(), revision);
            });
        }
    }

    #[gpui::test]
    fn u2_5_undo_and_redo_via_menu_keys_and_toolbar_update_modified_state(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let doc_handle = doc_at(&h, 0, cx);
        let raw_doc = cx.update(|_, cx| doc_handle.read(cx).doc().clone());
        let state_entity = cx.update(|_, cx| h.workspace.read(cx).command_state().unwrap().clone());

        // Initially Undo and Redo are disabled and invoking them changes nothing (UINV5).
        let (rev0, cur0) = cx.update(|_, cx| {
            let d = raw_doc.read(cx);
            let s = *state_entity.read(cx);
            assert!(s.canvas_edits.undo);
            assert!(!s.can_undo && !s.can_redo);
            assert!(!(actions::action_spec("edit.undo").unwrap().enabled)(&s));
            assert!(!(actions::action_spec("edit.redo").unwrap().enabled)(&s));
            (d.revision(), d.history_cursor())
        });
        for key in ["ctrl-z", "ctrl-y", "ctrl-shift-z"] {
            keys(cx, key);
        }
        click_on(cx, "toolbar-edit.undo");
        click_on(cx, "toolbar-edit.redo");
        cx.update(|_, cx| {
            let d = raw_doc.read(cx);
            assert_eq!(d.revision(), rev0);
            assert_eq!(d.history_cursor(), cur0);
        });

        // Apply R1 and mark saved (save point = 1 part); then apply R2, R3, R4 (4 parts).
        cx.update(|_, cx| {
            raw_doc.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
                    .unwrap();
                cx.notify();
            });
            doc_handle.update(cx, |d, cx| d.mark_saved(cx));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-0-modified").is_none());
        assert_eq!(active_title(&h, cx), "Untitled 1 \u{2014} Omnia");

        cx.update(|_, cx| {
            raw_doc.update(cx, |doc, cx| {
                for (des, x) in [("R2", 6), ("R3", 12), ("R4", 18)] {
                    doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", des, x))
                        .unwrap();
                }
                cx.notify();
            });
        });
        cx.run_until_parked();

        let assert_state = |cx: &mut VisualTestContext,
                            parts: usize,
                            modified: bool,
                            can_undo: bool,
                            can_redo: bool| {
            cx.update(|_, cx| {
                let ws = h.workspace.read(cx);
                let doc = doc_handle.read(cx);
                assert_eq!(doc.counts(cx), (parts, parts * 2));
                assert_eq!(doc.is_modified(cx), modified);
                assert_eq!(doc.can_undo(cx), can_undo);
                assert_eq!(doc.can_redo(cx), can_redo);
                let state = state_entity.read(cx);
                assert_eq!(state.modified, modified);
                assert_eq!(state.can_undo, can_undo);
                assert_eq!(state.can_redo, can_redo);
                let tab = &ws.tab_strip().unwrap().read(cx).tabs()[0];
                assert_eq!(tab.modified, modified);
            });
            if modified {
                assert!(cx.debug_bounds("tab-0-modified").is_some());
                assert_eq!(active_title(&h, cx), "Untitled 1 \u{2022} \u{2014} Omnia");
            } else {
                assert!(cx.debug_bounds("tab-0-modified").is_none());
                assert_eq!(active_title(&h, cx), "Untitled 1 \u{2014} Omnia");
            }
        };

        assert_state(cx, 4, true, true, false);

        // 1. Undo via Menu item (4 -> 3), notifying SheetCanvas.
        let paints_before = h.sheet_paints(cx);
        click_on(cx, "menu-edit");
        click_on(cx, "menu-item-edit.undo");
        assert!(h.sheet_paints(cx) > paints_before);
        assert_state(cx, 3, true, true, true);

        // 2. Undo via Ctrl+Z (3 -> 2).
        let paints_before = h.sheet_paints(cx);
        keys(cx, "ctrl-z");
        assert!(h.sheet_paints(cx) > paints_before);
        assert_state(cx, 2, true, true, true);

        // 3. Undo via Toolbar button (2 -> 1, back at save point -> unmodified per UINV6).
        let paints_before = h.sheet_paints(cx);
        click_on(cx, "toolbar-edit.undo");
        assert!(h.sheet_paints(cx) > paints_before);
        assert_state(cx, 1, false, true, true);

        // 4. Redo via Menu item (1 -> 2, leaves save point -> modified).
        let paints_before = h.sheet_paints(cx);
        click_on(cx, "menu-edit");
        click_on(cx, "menu-item-edit.redo");
        assert!(h.sheet_paints(cx) > paints_before);
        assert_state(cx, 2, true, true, true);

        // 5. Redo via Ctrl+Y (2 -> 3).
        let paints_before = h.sheet_paints(cx);
        keys(cx, "ctrl-y");
        assert!(h.sheet_paints(cx) > paints_before);
        assert_state(cx, 3, true, true, true);

        // 6. Redo via Toolbar button (3 -> 4).
        let paints_before = h.sheet_paints(cx);
        click_on(cx, "toolbar-edit.redo");
        assert!(h.sheet_paints(cx) > paints_before);
        assert_state(cx, 4, true, true, false);

        // 7. Undo directly and check metadata after GPUI delivers CanvasHistory,
        //    before the test drives another frame. Then Redo via Ctrl+Shift+Z (3 -> 4).
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.undo(window, cx)));
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            let s = ws.command_state().unwrap().read(cx);
            assert!(s.modified);
            assert!(s.can_undo);
            assert!(s.can_redo);
            assert!(ws.tab_strip().unwrap().read(cx).tabs()[0].modified);
            assert_eq!(
                ws.title_bar().unwrap().read(cx).title().as_ref(),
                "Untitled 1 \u{2022} \u{2014} Omnia"
            );
        });
        cx.run_until_parked();
        assert_state(cx, 3, true, true, true);

        keys(cx, "ctrl-shift-z");
        assert_state(cx, 4, true, true, false);

        // 8. Undo past the save point (4 -> 0 -> stays modified) and redo back to save point (0 -> 1).
        for _ in 0..4 {
            keys(cx, "ctrl-z");
        }
        assert_state(cx, 0, true, false, true);
        keys(cx, "ctrl-y");
        assert_state(cx, 1, false, true, true);
    }

    #[gpui::test]
    fn u2_5_undo_cancels_active_canvas_gesture_before_stepping_history(cx: &mut TestAppContext) {
        use omnia_canvas::tool::ToolState;

        let (h, cx) = open(cx);
        let doc_handle = doc_at(&h, 0, cx);
        let raw_doc = cx.update(|_, cx| doc_handle.read(cx).doc().clone());
        let canvas = cx.update(|_, cx| doc_handle.read(cx).canvas().clone());
        let state_entity = cx.update(|_, cx| h.workspace.read(cx).command_state().unwrap().clone());

        cx.update(|_, cx| {
            raw_doc.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
                    .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();

        // Start a live placement gesture on the sheet, then press Ctrl+Z:
        // the gesture cancels cleanly before the undo commits (C4, UINV6).
        click_on(cx, &item_selector(InstrumentKind::Oscilloscope));
        assert!(matches!(
            cx.update(|_, cx| canvas.read(cx).tool(cx)),
            Tool::Place(_)
        ));
        keys(cx, "ctrl-z");
        cx.update(|_, cx| {
            assert_eq!(canvas.read(cx).tool(cx), Tool::Select);
            assert!(matches!(canvas.read(cx).tool_state(cx), ToolState::Idle));
            let doc = doc_handle.read(cx);
            assert_eq!(doc.counts(cx), (0, 0));
            assert!(!doc.is_modified(cx));
            let state = state_entity.read(cx);
            assert!(!state.modified);
            assert!(!state.can_undo);
            assert!(state.can_redo);
        });
        assert!(cx.debug_bounds("tab-0-modified").is_none());
        assert_eq!(active_title(&h, cx), "Untitled 1 \u{2014} Omnia");

        // Re-apply R1, start a live drag gesture on R1 via OverlayView::set_move_preview,
        // then press Ctrl+Z: the drag cancels cleanly (back to ToolState::Idle) and R1 is undone.
        let r1_id = cx.update(|_, cx| {
            raw_doc.update(cx, |doc, cx| {
                let change = doc
                    .apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
                    .unwrap();
                cx.notify();
                change.added[0]
            })
        });
        cx.run_until_parked();

        let started = cx.update(|_, cx| {
            let overlay = canvas.read(cx).overlay().unwrap();
            overlay.update(cx, |o, cx| {
                o.set_move_preview(
                    [r1_id],
                    Pt {
                        x: omnia_doc::GRID_NM,
                        y: 0,
                    },
                    omnia_doc::Orient::IDENTITY,
                    false,
                    cx,
                )
            })
        });
        assert!(started, "set_move_preview should activate drag gesture");
        cx.run_until_parked();
        assert!(
            cx.update(|_, cx| matches!(canvas.read(cx).tool_state(cx), ToolState::Dragging(_))),
            "drag gesture should be active before Ctrl+Z"
        );

        keys(cx, "ctrl-z");
        cx.update(|_, cx| {
            assert_eq!(canvas.read(cx).tool(cx), Tool::Select);
            assert!(matches!(canvas.read(cx).tool_state(cx), ToolState::Idle));
            let doc = doc_handle.read(cx);
            assert_eq!(doc.counts(cx), (0, 0));
            assert!(!doc.is_modified(cx));
            let state = state_entity.read(cx);
            assert!(!state.modified);
            assert!(!state.can_undo);
            assert!(state.can_redo);
        });
        assert!(cx.debug_bounds("tab-0-modified").is_none());
        assert_eq!(active_title(&h, cx), "Untitled 1 \u{2014} Omnia");
    }

    #[gpui::test]
    fn uinv5_every_disabled_action_in_registry_changes_nothing(cx: &mut TestAppContext) {
        let dir = TestTempDir::new("uinv5_all");
        let path = dir.file("clean.omnia");
        write_omnia_with_parts(&path, 1);

        let disk_snapshot = |root: &Path| -> Vec<(PathBuf, Vec<u8>)> {
            let mut files = Vec::new();
            for entry in std::fs::read_dir(root).unwrap() {
                let p = entry.unwrap().path();
                let bytes = std::fs::read(&p).unwrap();
                files.push((p, bytes));
            }
            files.sort_by(|a, b| a.0.cmp(&b.0));
            files
        };

        let (ws, cx) = open_with_workspace(cx, move |cx| {
            Workspace::new(None).with_paths(vec![path.clone()], cx)
        });
        let state_entity = cx.update(|_, cx| ws.read(cx).command_state().unwrap().clone());
        let mut tested_disabled = std::collections::BTreeSet::new();

        // Phase A: saved clean single-tab workspace; Phase B: FirstBoot screen gating.
        for screen in [ScreenKind::Workspace, ScreenKind::FirstBoot] {
            cx.update(|_, cx| {
                state_entity.update(cx, |s, cx| {
                    s.screen = screen;
                    cx.notify();
                });
            });
            cx.run_until_parked();

            let (rev, cursor, counts, state_snap, docks, cam_zoom, cam_origin, tool, disk_snap) =
                cx.update(|_, cx| {
                    let ws_ref = ws.read(cx);
                    let doc = ws_ref.active_document().unwrap().read(cx);
                    let raw = doc.doc().read(cx);
                    let cam = doc.canvas().read(cx).camera();
                    (
                        raw.revision(),
                        raw.history_cursor(),
                        (raw.part_count(), raw.net_count()),
                        *state_entity.read(cx),
                        ws_ref.docks(),
                        cam.zoom(),
                        cam.world_to_screen(Pt::ZERO),
                        doc.canvas().read(cx).tool(cx),
                        disk_snapshot(&dir.path),
                    )
                });

            for spec in actions::ACTIONS {
                if (spec.enabled)(&state_snap) {
                    continue;
                }
                tested_disabled.insert(spec.id);
                cx.update(|window, cx| window.dispatch_action((spec.build)(), cx));
                cx.run_until_parked();

                assert!(!cx.did_prompt_for_paths(), "{}", spec.id);
                assert!(!cx.did_prompt_for_new_path(), "{}", spec.id);
                assert!(cx.debug_bounds("modal-scrim").is_none(), "{}", spec.id);
                assert_eq!(disk_snapshot(&dir.path), disk_snap, "{}", spec.id);
                cx.update(|_, cx| {
                    let ws_ref = ws.read(cx);
                    assert_eq!(ws_ref.documents().len(), 1, "{}", spec.id);
                    assert!(ws_ref.last_file_error().is_none(), "{}", spec.id);
                    assert_eq!(ws_ref.docks(), docks, "{}", spec.id);
                    assert_eq!(*state_entity.read(cx), state_snap, "{}", spec.id);
                    let doc = ws_ref.active_document().unwrap().read(cx);
                    let raw = doc.doc().read(cx);
                    assert_eq!(raw.revision(), rev, "{}", spec.id);
                    assert_eq!(raw.history_cursor(), cursor, "{}", spec.id);
                    assert_eq!((raw.part_count(), raw.net_count()), counts, "{}", spec.id);
                    let cam = doc.canvas().read(cx).camera();
                    assert_eq!(cam.zoom(), cam_zoom, "{}", spec.id);
                    assert_eq!(cam.world_to_screen(Pt::ZERO), cam_origin, "{}", spec.id);
                    assert_eq!(doc.canvas().read(cx).tool(cx), tool, "{}", spec.id);
                });
            }
        }

        // Restore Workspace screen and close the clean tab to test the 0-document state (Phase C).
        cx.update(|_, cx| {
            state_entity.update(cx, |s, cx| {
                s.screen = ScreenKind::Workspace;
                cx.notify();
            });
        });
        cx.run_until_parked();
        keys(cx, "ctrl-w");
        let (empty_state, disk_snap) = cx.update(|_, cx| {
            assert!(ws.read(cx).documents().is_empty());
            (*state_entity.read(cx), disk_snapshot(&dir.path))
        });

        for spec in actions::ACTIONS {
            if (spec.enabled)(&empty_state) {
                continue;
            }
            tested_disabled.insert(spec.id);
            cx.update(|window, cx| window.dispatch_action((spec.build)(), cx));
            cx.run_until_parked();

            assert!(!cx.did_prompt_for_paths(), "{}", spec.id);
            assert!(!cx.did_prompt_for_new_path(), "{}", spec.id);
            assert!(cx.debug_bounds("modal-scrim").is_none(), "{}", spec.id);
            assert_eq!(disk_snapshot(&dir.path), disk_snap, "{}", spec.id);
            cx.update(|_, cx| {
                let ws_ref = ws.read(cx);
                assert!(ws_ref.documents().is_empty(), "{}", spec.id);
                assert!(ws_ref.last_file_error().is_none(), "{}", spec.id);
                assert_eq!(*state_entity.read(cx), empty_state, "{}", spec.id);
            });
        }

        for spec in actions::ACTIONS {
            if matches!(spec.id, "file.quit" | "view.fullscreen") {
                continue;
            }
            assert!(
                tested_disabled.contains(spec.id),
                "UINV5 test missed disabled coverage for {}",
                spec.id
            );
        }
    }

    #[gpui::test]
    fn ub10_open_and_restore_seed_painted_canvas_text_cache(cx: &mut TestAppContext) {
        let dir = TestTempDir::new("ub10_prepared");
        let file_path = dir.path.join("sample.omnia");
        let recovery_dir = dir.path.join("recovery");
        std::fs::create_dir_all(&recovery_dir).unwrap();

        let mut raw = Doc::new();
        for i in 0..5 {
            raw.apply(place_symbol_cmd(
                "Resistor-IEEE-Standard",
                &format!("R{}", i + 1),
                i * 4,
            ))
            .unwrap();
        }
        let (bytes, _) = files::serialize_doc(&raw).unwrap();
        files::save_bytes(&file_path, &bytes).unwrap();

        // Also seed a crash-recovery entry so we test the restore path too.
        let rec_meta = recovery::RecoveryMeta {
            origin: recovery::RecoveryOrigin::Untitled,
            display_name: "Untitled 1".to_owned(),
            saved_at: SystemTime::now(),
        };
        let cancel = std::sync::atomic::AtomicBool::new(false);
        recovery::write_recovery_copy(&recovery_dir, "ub10-rec-1", &bytes, &rec_meta, &cancel)
            .unwrap();

        let (h, cx) = open(cx);
        cx.update(|_, cx| {
            cx.set_global(RecentFilesPath(dir.path.join("recent.ron")));
            cx.set_global(RecoveryDir(recovery_dir.clone()));
        });

        // 1. Open path: after background load completes (without drawing), the painted
        // SheetCanvas must already hold a synced TextCache.
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.open_paths(vec![file_path.clone()], window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            let doc = ws.active_document().unwrap();
            assert_eq!(doc.read(cx).state(), DocState::Ready);
            assert_eq!(doc.read(cx).part_count(cx), 5);
            assert!(
                doc.read(cx).canvas().read(cx).text_cache_synced(cx),
                "open_paths must seed SheetCanvas's painted SheetDocument text cache (UB10)"
            );
        });

        // 2. Recovery restore path: restore must also seed SheetCanvas's painted SheetDocument.
        let scanned = recovery::scan_recovery_dir(&recovery_dir);
        assert_eq!(scanned.len(), 1);
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.begin_restore_entry(scanned[0].clone(), window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            let doc = ws.active_document().unwrap();
            assert_eq!(doc.read(cx).state(), DocState::Ready);
            assert_eq!(doc.read(cx).part_count(cx), 5);
            assert!(
                doc.read(cx).canvas().read(cx).text_cache_synced(cx),
                "begin_restore_entry must seed SheetCanvas's painted SheetDocument text cache (UB10)"
            );
        });
    }

    #[gpui::test]
    fn u5_2_place_resistor_from_toolbar_and_place_part_menu_updates_in_use_and_ctrl_z_undoes(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let resistor_id = SymbolLibrary::builtin()
            .by_name("Resistor-IEEE-Standard")
            .expect("builtin resistor");

        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.active_counts(), Some((0, 0)));
            let picker = ws.toolbar().unwrap().read(cx).picker().read(cx);
            assert_eq!(picker.in_use_total(), 0);
            assert!(picker.in_use().is_empty());
        });

        // 1) Choose resistor from the toolbar part picker and place at SHEET_POINT.
        click_on(cx, "toolbar-place-basic");
        click_on(cx, &format!("picker-place-{}", resistor_id.0));
        cx.update(|_, cx| {
            assert_eq!(h.canvas.read(cx).tool(cx), Tool::Place(resistor_id));
            assert_eq!(
                h.shell.read(cx).router().read(cx).target(),
                crate::key_target::KeyTarget::Sheet
            );
        });
        cx.simulate_mouse_move(SHEET_POINT, None, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.simulate_click(SHEET_POINT, gpui::Modifiers::none());
        cx.run_until_parked();

        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(
                ws.active_document().unwrap().read(cx).part_count(cx),
                1,
                "toolbar placement should commit 1 resistor"
            );
            let picker = ws.toolbar().unwrap().read(cx).picker().read(cx);
            assert_eq!(picker.in_use_total(), 1);
            assert_eq!(picker.in_use().len(), 1);
            assert_eq!(picker.in_use()[0].symbol, resistor_id);
            assert_eq!(picker.in_use()[0].count, 1);
        });

        // 2) Escape placement, choose the same resistor via Place > Part, and place a second copy.
        keys(cx, "escape");
        cx.update(|_, cx| {
            assert_eq!(h.canvas.read(cx).tool(cx), Tool::Select);
        });
        click_on(cx, "menu-place");
        move_to(cx, "menu-sub-part");
        move_to(cx, "menu-sub-part-basic");
        click_on(cx, &format!("menu-part-{}", resistor_id.0));
        cx.update(|_, cx| {
            assert_eq!(h.canvas.read(cx).tool(cx), Tool::Place(resistor_id));
            assert_eq!(
                h.shell.read(cx).router().read(cx).target(),
                crate::key_target::KeyTarget::Sheet
            );
        });
        let second_pt = gpui::point(SHEET_POINT.x + gpui::px(120.), SHEET_POINT.y);
        cx.simulate_mouse_move(second_pt, None, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.simulate_click(second_pt, gpui::Modifiers::none());
        cx.run_until_parked();

        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(
                ws.active_document().unwrap().read(cx).part_count(cx),
                2,
                "Place > Part should commit a second resistor"
            );
            let picker = ws.toolbar().unwrap().read(cx).picker().read(cx);
            assert_eq!(picker.in_use_total(), 2);
            assert_eq!(picker.in_use()[0].count, 2);
        });

        // Confirm MenuBar's Place > Part > In use also reflects count 2.
        keys(cx, "escape alt-p");
        keys(cx, "right up right");
        let _ = bounds(cx, &format!("menu-part-{}", resistor_id.0));
        keys(cx, "escape escape escape");

        // 3) Ctrl+Z undoes each placed resistor and updates In use back to 1 then 0.
        keys(cx, "ctrl-z");
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.active_document().unwrap().read(cx).part_count(cx), 1);
            let picker = ws.toolbar().unwrap().read(cx).picker().read(cx);
            assert_eq!(picker.in_use_total(), 1);
            assert_eq!(picker.in_use()[0].count, 1);
        });

        keys(cx, "ctrl-z");
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.active_document().unwrap().read(cx).part_count(cx), 0);
            let picker = ws.toolbar().unwrap().read(cx).picker().read(cx);
            assert_eq!(picker.in_use_total(), 0);
            assert!(picker.in_use().is_empty());
        });
    }

    #[gpui::test]
    fn u5_2_committing_generic_opamp_through_picker_embeds_catalog_default_binding(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let opamp_id = SymbolLibrary::builtin()
            .by_name("IC-COM-OpAmp")
            .expect("builtin generic opamp");

        // UINV5: when CanvasEdits::place is off, PlacePart changes neither tool nor document.
        cx.update(|window, cx| {
            let state_entity = h
                .workspace
                .read(cx)
                .sheet
                .as_ref()
                .expect("sheet")
                .state
                .clone();
            state_entity.update(cx, |s, _| {
                s.canvas_edits.place = false;
            });
            h.workspace.update(cx, |ws, cx| {
                ws.place_part(opamp_id, window, cx);
            });
            assert_eq!(h.canvas.read(cx).tool(cx), Tool::Select);
            assert_eq!(
                h.workspace
                    .read(cx)
                    .active_document()
                    .unwrap()
                    .read(cx)
                    .part_count(cx),
                0
            );
            state_entity.update(cx, |s, _| {
                s.canvas_edits.place = true;
            });
        });

        // Choose generic op-amp through toolbar Analog category and commit on sheet.
        click_on(cx, "toolbar-place-analog");
        click_on(cx, &format!("picker-place-{}", opamp_id.0));
        cx.update(|_, cx| {
            assert_eq!(h.canvas.read(cx).tool(cx), Tool::Place(opamp_id));
        });
        cx.simulate_mouse_move(SHEET_POINT, None, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.simulate_click(SHEET_POINT, gpui::Modifiers::none());
        cx.run_until_parked();

        cx.update(|_, cx| {
            let doc_entity = h
                .workspace
                .read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone();
            let doc = doc_entity.read(cx);
            assert_eq!(doc.part_count(), 1);
            let (pid, part) = doc.parts().next().expect("placed opamp");
            assert_eq!(part.symbol, opamp_id);
            let def_id = doc
                .part_def_id(pid)
                .expect("catalog provider must bind a PartDefId (PD11/XD3)");
            let def = doc.part_def(def_id).expect("embedded PartDef must exist");
            assert_eq!(&*def.source_id, "omnia:opamp-generic");
            assert!(
                matches!(def.sim, omnia_doc::EmbeddedSimBinding::Subckt { .. }),
                "expected Subckt binding on opamp-generic, got {:?}",
                def.sim
            );
            assert!(
                def.sim.supply().is_some(),
                "expected default [sim.supply] binding on generic op-amp"
            );
        });
    }

    #[gpui::test]
    fn u5_2_placed_dc_source_gets_its_declared_prefix_and_unit_label(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let dc_id = SymbolLibrary::builtin()
            .by_name("Source-COM-DC")
            .expect("builtin DC source symbol");

        click_on(cx, "toolbar-place-sources");
        click_on(cx, &format!("picker-place-{}", dc_id.0));
        cx.update(|_, cx| {
            assert_eq!(h.canvas.read(cx).tool(cx), Tool::Place(dc_id));
        });
        cx.simulate_mouse_move(SHEET_POINT, None, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.simulate_click(SHEET_POINT, gpui::Modifiers::none());
        cx.run_until_parked();

        cx.update(|_, cx| {
            let doc_entity = h
                .workspace
                .read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone();
            let doc = doc_entity.read(cx);
            let (pid, part) = doc.parts().next().expect("placed DC source");
            assert_eq!(
                &*part.designator, "V1",
                "placement must use the definition's declared `V` prefix"
            );
            assert_eq!(&*part.value, "5", "PD6 keeps the raw entered text");
            assert_eq!(doc.part_value_display(pid).unwrap().as_ref(), "5V");
        });
    }

    #[gpui::test]
    fn u5_2_paint_isolation_sheet_focused_vs_toolbar_focused_with_uq15_accounting(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let resistor_id = SymbolLibrary::builtin()
            .by_name("Resistor-IEEE-Standard")
            .expect("builtin resistor");

        // Case 1: sheet is already focused beforehand -> choosing via picker causes 0 shell/focus
        // sheet paints before the placement preview (UQ14).
        assert!(h.sheet_focused(cx), "sheet starts focused");
        cx.update(|_, cx| {
            assert_eq!(
                h.shell.read(cx).router().read(cx).target(),
                crate::key_target::KeyTarget::Sheet
            );
        });
        let (mut modality_paints, mut modality_switches) = (0_u64, 0_u64);
        let (mp, ms) = to_mouse(&h, cx);
        modality_paints += mp;
        modality_switches += ms;

        let overlay = cx.update(|_, cx| h.canvas.read(cx).overlay().expect("overlay mounted"));
        let static_paints =
            |cx: &mut VisualTestContext| cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        let overlay_paints =
            |cx: &mut VisualTestContext| cx.update(|_, cx| overlay.read(cx).overlay_paint_count());
        assert!(
            static_paints(cx) > 0,
            "the mounted overlay renders the static sheet"
        );

        let before_sheet = h.sheet_paints(cx);
        let before_static = static_paints(cx);
        let before_overlay = overlay_paints(cx);
        click_on(cx, "toolbar-place-basic");
        assert_eq!(
            h.sheet_paints(cx),
            before_sheet,
            "opening toolbar picker must cause 0 canvas renders"
        );
        assert_eq!(
            static_paints(cx),
            before_static,
            "opening toolbar picker must cause 0 static sheet paints"
        );
        click_on(cx, &format!("picker-place-{}", resistor_id.0));
        assert_eq!(
            static_paints(cx) - before_static,
            0,
            "UQ14: choosing part while sheet already focused causes 0 shell/focus static sheet paints before preview"
        );
        // Under SheetCanvas::mount_overlay (U5.1), OverlayView::set_tool notifies OverlayView
        // once to arm the placement preview, without repainting the cached static SheetView.
        assert!(
            overlay_paints(cx) - before_overlay <= 1,
            "choosing part should paint OverlayView at most once for tool arming"
        );
        assert!(
            h.sheet_paints(cx) - before_sheet <= 1,
            "choosing part should traverse SheetCanvas at most once for the armed overlay"
        );
        cx.update(|_, cx| {
            assert_eq!(h.canvas.read(cx).tool(cx), Tool::Place(resistor_id));
        });
        assert!(
            h.sheet_focused(cx),
            "sheet keeps focus without extra focus call"
        );

        // Moving into the sheet renders the placement preview cleanly.
        cx.simulate_mouse_move(SHEET_POINT, None, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let overlay = h.canvas.read(cx).overlay().expect("overlay mounted");
            assert!(
                overlay.read(cx).overlay_paint_count() > 0,
                "placement preview should paint on the overlay layer"
            );
        });
        keys(cx, "escape");

        // Case 2: toolbar control Tab-focused in keyboard modality -> PlacePart moves focus to
        // sheet at the cost of at most 1 focus-caused sheet paint before preview.
        let (mp, ms) = to_keyboard(&h, cx);
        modality_paints += mp;
        modality_switches += ms;
        cx.update(|window, cx| {
            let picker = h
                .workspace
                .read(cx)
                .toolbar()
                .unwrap()
                .read(cx)
                .picker()
                .clone();
            let focus = picker
                .read(cx)
                .trigger_focus(crate::parts::picker::PickerPopover::Category(1))
                .clone();
            window.focus(&focus, cx);
        });
        cx.run_until_parked();
        assert!(
            !h.sheet_focused(cx),
            "toolbar control must hold focus before keyboard placement choice"
        );

        let before_kb_choice = h.sheet_paints(cx);
        let before_kb_static = static_paints(cx);
        keys(cx, "enter");
        // Basic rows follow the catalog (U6.3): Resistor, Potentiometer, Capacitor, Inductor;
        // `down` moves from no highlight to the first row (Resistor).
        keys(cx, "down");
        assert_eq!(
            h.sheet_paints(cx) - before_kb_choice,
            0,
            "opening and stepping Basic popover via keyboard causes 0 canvas renders"
        );
        assert_eq!(
            static_paints(cx) - before_kb_static,
            0,
            "opening and stepping Basic popover via keyboard causes 0 static sheet paints"
        );
        // Confirming the highlighted resistor via Enter exercises PartPicker::choose's dismiss ->
        // PlacePart order from a keyboard-focused toolbar control.
        keys(cx, "enter");
        let focus_paints = h.sheet_paints(cx) - before_kb_choice;
        let focus_static_paints = static_paints(cx) - before_kb_static;
        assert!(
            focus_paints <= 1,
            "UQ14: moving focus from toolbar control into sheet costs at most 1 canvas render, got {focus_paints}"
        );
        assert!(
            focus_static_paints <= 1,
            "UQ14/INV11: moving focus from toolbar control into sheet costs at most 1 static sheet paint, got {focus_static_paints}"
        );
        cx.update(|_, cx| {
            assert_eq!(h.canvas.read(cx).tool(cx), Tool::Place(resistor_id));
        });
        assert!(
            h.sheet_focused(cx),
            "sheet should be focused for R/X/Y bindings"
        );
        keys(cx, "escape");

        // Case 3: Tab onto a toolbar control, then pointer-click a part (one modality switch,
        // UQ15: modality_paints <= modality_switches).
        keys(cx, "tab");
        cx.update(|window, cx| {
            let picker = h
                .workspace
                .read(cx)
                .toolbar()
                .unwrap()
                .read(cx)
                .picker()
                .clone();
            let focus = picker
                .read(cx)
                .trigger_focus(crate::parts::picker::PickerPopover::Category(1))
                .clone();
            window.focus(&focus, cx);
        });
        cx.run_until_parked();
        assert!(
            !h.sheet_focused(cx),
            "toolbar control must hold focus before pointer choice"
        );

        // Separate the pointer modality switch via `to_mouse` (UQ15) before measuring the focus
        // move from the toolbar control to the sheet.
        let (mp, ms) = to_mouse(&h, cx);
        modality_paints += mp;
        modality_switches += ms;
        assert!(
            modality_paints <= modality_switches,
            "UQ15: {modality_paints} modality paints for {modality_switches} switches"
        );

        let before_pointer_choice = h.sheet_paints(cx);
        let before_pointer_static = static_paints(cx);
        click_on(cx, "toolbar-place-basic");
        click_on(cx, &format!("picker-place-{}", resistor_id.0));
        let pointer_choice_paints = h.sheet_paints(cx) - before_pointer_choice;
        let pointer_static_paints = static_paints(cx) - before_pointer_static;
        assert!(
            pointer_choice_paints <= 1,
            "UQ14: pointer choice from a focused toolbar control costs at most 1 focus-caused canvas render, got {pointer_choice_paints}"
        );
        assert!(
            pointer_static_paints <= 1,
            "UQ14: pointer choice from a focused toolbar control costs at most 1 focus-caused static sheet paint, got {pointer_static_paints}"
        );
        assert!(
            h.sheet_focused(cx),
            "sheet must regain focus after pointer choice from a focused toolbar control"
        );
    }

    #[gpui::test]
    fn utc_instrument_open_drag_raise_esc_clamp_and_close_with_zero_sheet_paints(
        cx: &mut TestAppContext,
    ) {
        use crate::instruments::{
            layer::key_target as instrument_key_target, strip::item_selector,
        };
        use crate::key_target::KeyTarget;
        use gpui::{MouseButton, ScrollDelta, ScrollEvent};

        let (h, cx) = open(cx);
        let layer = cx.update(|_, cx| h.workspace.read(cx).instrument_layer().unwrap().clone());
        let strip = cx.update(|_, cx| h.workspace.read(cx).instrument_strip().unwrap().clone());
        let router = cx.update(|window, cx| KeyTargetRouter::for_window(window, cx).unwrap());

        // 0. Resizing with no frames open does not re-render InstrumentLayer via redundant notify.
        let renders_before_empty_resize = cx.update(|_, cx| layer.read(cx).render_count());
        cx.simulate_resize(size(px(1400.0), px(900.0)));
        cx.run_until_parked();
        cx.simulate_resize(size(px(1440.0), px(900.0)));
        cx.run_until_parked();
        let renders_after_empty_resize = cx.update(|_, cx| layer.read(cx).render_count());
        assert_eq!(
            renders_after_empty_resize - renders_before_empty_resize,
            2,
            "each window resize renders the layer once for its new bounds with 0 extra clamp_to notifies"
        );

        // S3.2: a strip press opens a frame when its symbol is already on the sheet.
        let doc = doc_at(&h, 0, cx);
        cx.update(|_, cx| {
            let raw = doc.read(cx).doc().clone();
            raw.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Instrument-Omnia-XMM", "XMM1", 0))
                    .unwrap();
                doc.apply(place_symbol_cmd("Instrument-Omnia-XBP", "XBP1", 20))
                    .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        let strip_renders_before_open = cx.update(|_, cx| strip.read(cx).render_count());

        fn click_selector(cx: &mut VisualTestContext, selector: &str) {
            let center = bounds(cx, selector).center();
            cx.simulate_mouse_down(center, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_up(center, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
        }

        // 1. Open two instruments from the strip; GPUI focus stays on the sheet, 0 sheet paints.
        let paints_before_open = h.sheet_paints(cx);
        click_selector(cx, &item_selector(InstrumentKind::Multimeter));
        click_selector(cx, &item_selector(InstrumentKind::BodePlotter));
        assert_eq!(
            h.sheet_paints(cx),
            paints_before_open,
            "opening two floating frames from the strip must cause 0 sheet paints (UINV2)"
        );
        assert!(h.sheet_focused(cx), "GPUI focus must stay on sheet (UQ14)");
        cx.update(|_, cx| {
            let l = layer.read(cx);
            assert_eq!(l.open_count(), 2);
            assert_eq!(l.top_kind(), Some(InstrumentKind::BodePlotter));
            assert_eq!(
                l.frame_origin(InstrumentKind::Multimeter),
                Some(point(px(24.0), px(24.0)))
            );
            assert_eq!(
                l.frame_origin(InstrumentKind::BodePlotter),
                Some(point(px(48.0), px(48.0)))
            );
            assert_eq!(
                router.read(cx).target(),
                instrument_key_target(InstrumentKind::BodePlotter)
            );
            assert!(
                strip.read(cx).render_count() > strip_renders_before_open,
                "opening frames notifies InstrumentStrip to display placed dots (UK4)"
            );
        });

        // 2. Drag the first instrument 200 px over 30 frames via its exposed header top edge.
        let meter_header = cx
            .debug_bounds("instrument-frame-multimeter-header")
            .unwrap();
        let drag_start = point(
            meter_header.origin.x + px(16.0),
            meter_header.origin.y + px(12.0),
        );
        let paints_before_drag = h.sheet_paints(cx);
        cx.simulate_mouse_down(drag_start, MouseButton::Left, Modifiers::none());
        for step in 1..=30 {
            let pos = point(drag_start.x + px(200.0 * step as f32 / 30.0), drag_start.y);
            cx.simulate_mouse_move(pos, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
        }
        cx.simulate_mouse_up(
            point(drag_start.x + px(200.0), drag_start.y),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();

        assert_eq!(
            h.sheet_paints(cx),
            paints_before_drag,
            "30-frame instrument drag must cause 0 sheet paints (UB3, UINV2, UTC-instrument)"
        );
        assert!(h.sheet_focused(cx), "GPUI focus stays on sheet after drag");
        cx.update(|_, cx| {
            let l = layer.read(cx);
            assert_eq!(l.top_kind(), Some(InstrumentKind::Multimeter));
            assert_eq!(
                l.frame_origin(InstrumentKind::Multimeter),
                Some(point(px(224.0), px(24.0)))
            );
            assert_eq!(
                router.read(cx).target(),
                instrument_key_target(InstrumentKind::Multimeter)
            );
        });

        // 3. Click the second instrument: raises it on top and makes it the key target (0 paints).
        let bode_bounds = cx.debug_bounds("instrument-frame-bode_plotter").unwrap();
        let bode_click = point(
            bode_bounds.origin.x + px(24.0),
            bode_bounds.origin.y + px(120.0),
        );
        let paints_before_click = h.sheet_paints(cx);
        cx.simulate_mouse_down(bode_click, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(bode_click, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            h.sheet_paints(cx),
            paints_before_click,
            "raising another frame on click must cause 0 sheet paints (UINV2)"
        );
        assert!(h.sheet_focused(cx), "GPUI focus stays on sheet after click");
        cx.update(|_, cx| {
            assert_eq!(layer.read(cx).top_kind(), Some(InstrumentKind::BodePlotter));
            assert_eq!(
                router.read(cx).target(),
                instrument_key_target(InstrumentKind::BodePlotter)
            );
        });

        // 4. Scroll wheel over a floating frame is occluded and never zooms or paints the sheet.
        let zoom_before_scroll = cx.update(|_, cx| h.canvas.read(cx).camera().zoom());
        let paints_before_scroll = h.sheet_paints(cx);
        cx.simulate_event(ScrollEvent {
            position: bode_click,
            delta: ScrollDelta::Lines(point(0.0, 3.0)),
            modifiers: Modifiers::none(),
            ..Default::default()
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| h.canvas.read(cx).camera().zoom()),
            zoom_before_scroll,
            "scroll wheel over a floating frame must not zoom the sheet"
        );
        assert_eq!(h.sheet_paints(cx), paints_before_scroll);

        // 5. Esc returns key target to Sheet; GPUI focus stays on sheet; at most 1 modality paint.
        let paints_before_esc = h.sheet_paints(cx);
        keys(cx, "escape");
        let modality_paints = h.sheet_paints(cx) - paints_before_esc;
        assert!(
            modality_paints <= 1,
            "Esc after mouse click may trigger at most 1 modality paint (UQ15), got {modality_paints}"
        );
        assert!(h.sheet_focused(cx), "GPUI focus stays on sheet after Esc");
        cx.update(|_, cx| {
            assert_eq!(router.read(cx).target(), KeyTarget::Sheet);
            assert_eq!(layer.read(cx).open_count(), 2);
            assert_eq!(layer.read(cx).top_kind(), Some(InstrumentKind::BodePlotter));
        });

        // 6. Clicking an already-open instrument's strip button raises it (UD5).
        // First click switches modality back from keyboard to mouse (at most 1 modality paint).
        let paints_before_strip_raise = h.sheet_paints(cx);
        click_selector(cx, &item_selector(InstrumentKind::Multimeter));
        assert!(
            h.sheet_paints(cx) - paints_before_strip_raise <= 1,
            "returning to mouse modality may trigger at most 1 modality paint (UQ15)"
        );
        cx.update(|_, cx| {
            assert_eq!(layer.read(cx).top_kind(), Some(InstrumentKind::Multimeter));
            assert_eq!(
                router.read(cx).target(),
                instrument_key_target(InstrumentKind::Multimeter)
            );
        });

        // 7. Close button closes only that frame without dragging and returns key target to Sheet.
        let paints_before_close = h.sheet_paints(cx);
        let strip_renders_before_close = cx.update(|_, cx| strip.read(cx).render_count());
        click_selector(cx, "instrument-frame-multimeter-close");
        assert_eq!(
            h.sheet_paints(cx),
            paints_before_close,
            "closing a floating frame must cause 0 sheet paints (UINV2)"
        );
        cx.update(|_, cx| {
            let l = layer.read(cx);
            assert_eq!(l.open_count(), 1);
            assert!(!l.is_open(InstrumentKind::Multimeter));
            assert_eq!(l.top_kind(), Some(InstrumentKind::BodePlotter));
            assert_eq!(router.read(cx).target(), KeyTarget::Sheet);
            assert!(
                strip.read(cx).render_count() > strip_renders_before_close,
                "closing a frame notifies InstrumentStrip to clear its placed dot (UK4)"
            );
        });

        // 8. Resizing the window clamps open frames so their headers stay inside sheet-area (UD5).
        let bode_hdr = cx
            .debug_bounds("instrument-frame-bode_plotter-header")
            .unwrap();
        let drag_right_start = point(bode_hdr.origin.x + px(16.0), bode_hdr.origin.y + px(12.0));
        cx.simulate_mouse_down(drag_right_start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            point(
                drag_right_start.x + px(900.0),
                drag_right_start.y + px(500.0),
            ),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_up(
            point(
                drag_right_start.x + px(900.0),
                drag_right_start.y + px(500.0),
            ),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
        cx.simulate_resize(size(px(960.0), px(600.0)));
        cx.run_until_parked();
        let sheet_rect = bounds(cx, "sheet-area");
        let clamped_hdr = cx
            .debug_bounds("instrument-frame-bode_plotter-header")
            .unwrap();
        assert!(
            clamped_hdr.origin.x >= sheet_rect.origin.x
                && clamped_hdr.origin.x + clamped_hdr.size.width
                    <= sheet_rect.origin.x + sheet_rect.size.width + px(0.5)
                && clamped_hdr.origin.y >= sheet_rect.origin.y
                && clamped_hdr.origin.y + clamped_hdr.size.height
                    <= sheet_rect.origin.y + sheet_rect.size.height + px(0.5),
            "clamped header {clamped_hdr:?} must stay inside sheet-area {sheet_rect:?} (UD5)"
        );

        // 9. Opening docks shrinks sheet-area and clamps open frames again (UD5).
        keys(cx, "ctrl-1 ctrl-2");
        let docked_sheet = bounds(cx, "sheet-area");
        let docked_hdr = cx
            .debug_bounds("instrument-frame-bode_plotter-header")
            .unwrap();
        assert!(
            docked_hdr.origin.x >= docked_sheet.origin.x
                && docked_hdr.origin.x + docked_hdr.size.width
                    <= docked_sheet.origin.x + docked_sheet.size.width + px(0.5)
                && docked_hdr.origin.y >= docked_sheet.origin.y
                && docked_hdr.origin.y + docked_hdr.size.height
                    <= docked_sheet.origin.y + docked_sheet.size.height + px(0.5),
            "dock-clamped header {docked_hdr:?} must stay inside sheet-area {docked_sheet:?} (UD5)"
        );
    }

    #[gpui::test]
    fn d7_inv11_overlay_hover_selection_and_tool_changes_never_repaint_static_sheet(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let doc = doc_at(&h, 0, cx);
        let (overlay, part_pt, empty_a, empty_b, resistor_id) = cx.update(|_, cx| {
            let raw = doc.read(cx).doc().clone();
            let change = raw.update(cx, |doc, cx| {
                let change = doc
                    .apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
                    .unwrap();
                cx.notify();
                change
            });
            let overlay = h.canvas.read(cx).overlay().expect("overlay mounted");
            overlay.update(cx, |o, cx| o.on_doc_change(&change, cx));
            let cam = h.canvas.read(cx).camera();
            let g = omnia_doc::GRID_NM;
            let resistor = SymbolLibrary::builtin()
                .by_name("Resistor-IEEE-Standard")
                .expect("builtin resistor");
            (
                overlay,
                cam.world_to_pixels(Pt::ZERO),
                cam.world_to_pixels(Pt {
                    x: -6 * g,
                    y: -6 * g,
                }),
                cam.world_to_pixels(Pt { x: 6 * g, y: 6 * g }),
                resistor,
            )
        });
        cx.run_until_parked();

        // Settle initial pointer-modality frame before counting static sheet paints.
        cx.simulate_mouse_move(empty_a, None, Modifiers::none());
        cx.run_until_parked();

        let static_before = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        let overlay_before = cx.update(|_, cx| overlay.read(cx).overlay_paint_count());
        assert!(static_before > 0);

        // 1. Hovering the resistor updates the overlay without repainting the static sheet.
        cx.simulate_mouse_move(part_pt, None, Modifiers::none());
        cx.run_until_parked();

        // 2. Clicking to select updates selection without repainting the static sheet.
        cx.simulate_click(part_pt, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| overlay.read(cx).selection().len()), 1);

        // 3. Rubber-band drag across the sheet repaints only the overlay.
        cx.simulate_mouse_down(empty_a, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(empty_b, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(empty_b, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();

        // 4. Arming Wire, Place, and Select tools repaints only the overlay.
        cx.update(|_, cx| {
            h.canvas.update(cx, |c, cx| c.set_tool(Tool::Wire, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            h.canvas
                .update(cx, |c, cx| c.set_tool(Tool::Place(resistor_id), cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            h.canvas.update(cx, |c, cx| c.set_tool(Tool::Select, cx));
        });
        cx.run_until_parked();

        let static_after = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        let overlay_after = cx.update(|_, cx| overlay.read(cx).overlay_paint_count());
        assert!(
            overlay_after > overlay_before,
            "overlay must paint for hover, selection, rubber band, and tool changes"
        );
        assert_eq!(
            static_after, static_before,
            "D7/INV11: overlay hover, selection, rubber band, and tool changes must cause 0 static SheetView paints"
        );

        // 5. Mounted camera animation (`zoom_step`) settles with SheetCanvas, OverlayView, and
        // CachedSheet all sharing the exact same camera.
        let zoom_before = cx.update(|_, cx| h.canvas.read(cx).camera().zoom());
        cx.update(|window, cx| {
            h.canvas.update(cx, |c, cx| c.zoom_step(2, window, cx));
        });
        cx.run_until_parked();
        for _ in 0..30 {
            cx.background_executor
                .advance_clock(std::time::Duration::from_millis(16));
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
            });
            cx.run_until_parked();
            if !cx.update(|_, cx| h.canvas.read(cx).is_animating()) {
                break;
            }
        }
        cx.update(|_, cx| {
            assert!(!h.canvas.read(cx).is_animating());
            let canvas_cam = h.canvas.read(cx).camera().clone();
            let overlay_cam = overlay.read(cx).camera().clone();
            let sheet_cam = overlay.read(cx).sheet_entity().read(cx).camera().clone();
            assert!(canvas_cam.zoom() > zoom_before);
            assert_eq!(overlay_cam.zoom(), canvas_cam.zoom());
            assert_eq!(sheet_cam.zoom(), canvas_cam.zoom());
            assert_eq!(
                overlay_cam.world_to_screen(Pt::ZERO),
                canvas_cam.world_to_screen(Pt::ZERO)
            );
            assert_eq!(
                sheet_cam.world_to_screen(Pt::ZERO),
                canvas_cam.world_to_screen(Pt::ZERO)
            );
        });
    }

    #[gpui::test]
    fn u5_3_copy_and_paste_between_tabs_preserves_internal_connectivity_with_no_source_link(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let doc0 = doc_at(&h, 0, cx);
        let state_entity = cx.update(|_, cx| h.workspace.read(cx).command_state().unwrap().clone());
        let g = omnia_doc::GRID_NM;

        let check_pair_connectivity =
            |doc: &Doc, p_left: omnia_doc::PartId, p_right: omnia_doc::PartId| {
                let left_pins = doc.pins(p_left).expect("left part pins");
                let right_pins = doc.pins(p_right).expect("right part pins");
                let outer_left = doc
                    .net_at(left_pins[0])
                    .expect("outer left pin has its own net");
                let internal_net = doc
                    .net_at(left_pins[1])
                    .expect("left part pin 1 must connect to internal net");
                let outer_right = doc
                    .net_at(right_pins[1])
                    .expect("outer right pin has its own net");
                assert_eq!(
                    doc.net_at(right_pins[0]),
                    Some(internal_net),
                    "right part pin 0 must share the internal net"
                );
                assert_ne!(
                    outer_left, internal_net,
                    "outer left pin is not on internal net"
                );
                assert_ne!(
                    outer_right, internal_net,
                    "outer right pin is not on internal net"
                );
                assert_ne!(outer_left, outer_right, "outer pins are on distinct nets");
                [outer_left, internal_net, outer_right]
            };

        // Build a 2-resistor connected subcircuit in Tab 0: R1 pin 1 wired to R2 pin 0.
        let (raw0, r1_id, r2_id, rev0) = cx.update(|_, cx| {
            let raw0 = doc0.read(cx).doc().clone();
            let (r1, r2, wire_change) = raw0.update(cx, |doc, cx| {
                let c1 = doc
                    .apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
                    .unwrap();
                let r1 = match c1.added[0] {
                    omnia_doc::ItemId::Part(id) => id,
                    other => panic!("expected part, got {other:?}"),
                };
                let c2 = doc
                    .apply(place_symbol_cmd("Resistor-IEEE-Standard", "R2", 8))
                    .unwrap();
                let r2 = match c2.added[0] {
                    omnia_doc::ItemId::Part(id) => id,
                    other => panic!("expected part, got {other:?}"),
                };
                let p1_out = doc.pins(r1).expect("R1 pins")[1];
                let p2_in = doc.pins(r2).expect("R2 pins")[0];
                let cw = doc
                    .apply(omnia_doc::Command::AddWires(vec![omnia_doc::Wire {
                        a: p1_out,
                        b: p2_in,
                    }]))
                    .unwrap();
                cx.notify();
                (r1, r2, cw)
            });
            let overlay0 = h.canvas.read(cx).overlay().expect("overlay mounted");
            overlay0.update(cx, |o, cx| o.on_doc_change(&wire_change, cx));
            let d0 = raw0.read(cx);
            assert_eq!(d0.part_count(), 2);
            assert_eq!(d0.wires().count(), 1);
            assert_eq!(d0.net_count(), 3);
            let _ = check_pair_connectivity(d0, r1, r2);
            (raw0, r1, r2, d0.revision())
        });
        cx.run_until_parked();

        // Initially clipboard is empty: paste disabled; with no selection cut/copy disabled too.
        cx.update(|_, cx| {
            let s = *state_entity.read(cx);
            assert!(s.canvas_edits.clipboard);
            assert!(!s.has_selection);
            assert!(!s.has_clip);
            assert!(!SheetCanvas::has_clip(cx));
            assert!(!(actions::action_spec("edit.cut").unwrap().enabled)(&s));
            assert!(!(actions::action_spec("edit.copy").unwrap().enabled)(&s));
            assert!(!(actions::action_spec("edit.paste").unwrap().enabled)(&s));
        });

        // Switch to keyboard modality explicitly before counting static paints (UQ15), then
        // select all in Tab 0 and copy via Ctrl+C (0 static sheet paints, INV11).
        let (mp, ms) = to_keyboard(&h, cx);
        assert!(mp <= ms, "UQ15: modality switch paints {mp} <= {ms}");
        let overlay0 = cx.update(|_, cx| h.canvas.read(cx).overlay().unwrap());
        let static_before_copy = cx.update(|_, cx| overlay0.read(cx).sheet_paint_count(cx));
        keys(cx, "ctrl-a");
        cx.update(|_, cx| {
            let s = *state_entity.read(cx);
            assert!(s.has_selection);
            assert!(!s.has_clip);
            assert!((actions::action_spec("edit.cut").unwrap().enabled)(&s));
            assert!((actions::action_spec("edit.copy").unwrap().enabled)(&s));
            assert!(!(actions::action_spec("edit.paste").unwrap().enabled)(&s));
        });
        keys(cx, "ctrl-c");
        cx.update(|_, cx| {
            let s = *state_entity.read(cx);
            assert!(s.has_clip, "CommandState::has_clip must flip on copy");
            assert!(SheetCanvas::has_clip(cx));
            assert!((actions::action_spec("edit.paste").unwrap().enabled)(&s));
            assert_eq!(
                raw0.read(cx).revision(),
                rev0,
                "copy must not modify source doc"
            );
            assert_eq!(
                overlay0.read(cx).sheet_paint_count(cx),
                static_before_copy,
                "INV11: select-all + copy must not repaint static sheet"
            );
        });

        // Open Tab 1 (Ctrl+N): has_clip stays true across tabs and paste is enabled.
        keys(cx, "ctrl-n");
        let (doc1, raw1, canvas1, overlay1) = cx.update(|_, cx| {
            assert_eq!(h.workspace.read(cx).active_index(), Some(1));
            let s = *state_entity.read(cx);
            assert!(s.has_clip, "has_clip must persist across tab switches");
            assert!((actions::action_spec("edit.paste").unwrap().enabled)(&s));
            let doc1 = h.workspace.read(cx).active_document().unwrap().clone();
            let raw1 = doc1.read(cx).doc().clone();
            let canvas1 = doc1.read(cx).canvas().clone();
            let overlay1 = canvas1.read(cx).overlay().expect("Tab 1 overlay mounted");
            (doc1, raw1, canvas1, overlay1)
        });
        assert_eq!(cx.update(|_, cx| raw1.read(cx).part_count()), 0);

        // Paste into Tab 1 via Ctrl+V: enters interactive pasting with 0 static paints before
        // commit, then clicking commits one Command::Paste with identical internal connectivity.
        let static_before_paste1 = cx.update(|_, cx| overlay1.read(cx).sheet_paint_count(cx));
        let target1_px = cx.update(|_, cx| {
            canvas1
                .read(cx)
                .camera()
                .world_to_pixels(Pt { x: 2 * g, y: 2 * g })
        });
        keys(cx, "ctrl-v");
        cx.update(|_, cx| {
            assert!(
                matches!(
                    canvas1.read(cx).tool_state(cx),
                    omnia_canvas::tool::ToolState::Pasting(_)
                ),
                "Ctrl+V must enter ToolState::Pasting"
            );
            assert_eq!(
                overlay1.read(cx).sheet_paint_count(cx),
                static_before_paste1,
                "INV11: arming paste must not repaint static sheet"
            );
        });
        cx.simulate_mouse_move(target1_px, None, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_click(target1_px, Modifiers::none());
        cx.run_until_parked();

        // Check Tab 1 internal connectivity matches source and Tab 0 is untouched.
        cx.update(|_, cx| {
            let d1 = raw1.read(cx);
            assert_eq!(d1.part_count(), 2);
            assert_eq!(d1.wires().count(), 1);
            assert_eq!(d1.net_count(), 3);
            let mut parts: Vec<_> = d1.parts().map(|(id, p)| (id, p.at.x)).collect();
            parts.sort_by_key(|&(_, x)| x);
            let _ = check_pair_connectivity(d1, parts[0].0, parts[1].0);

            // Tab 0 is completely unchanged.
            let d0 = raw0.read(cx);
            assert_eq!(d0.revision(), rev0);
            assert_eq!(d0.part_count(), 2);
            assert_eq!(d0.wires().count(), 1);
            assert_eq!(d0.net_count(), 3);
        });

        // Undo/Redo on Tab 1 satisfies INV4 and restores connectivity cleanly.
        keys(cx, "ctrl-z");
        cx.update(|_, cx| {
            let d1 = raw1.read(cx);
            assert_eq!(d1.part_count(), 0);
            assert_eq!(d1.wires().count(), 0);
            assert_eq!(d1.net_count(), 0);
            assert!(!doc1.read(cx).is_modified(cx));
        });
        keys(cx, "ctrl-y");
        cx.update(|_, cx| {
            let d1 = raw1.read(cx);
            assert_eq!(d1.part_count(), 2);
            assert_eq!(d1.wires().count(), 1);
            assert_eq!(d1.net_count(), 3);
        });

        // Switch back to Tab 0 and paste a second copy on the same sheet at a disjoint offset:
        // proves T7.1's rule (same internal connectivity, unique designators, no connection to
        // source) on the same sheet as well as across tabs.
        click_on(cx, "tab-0");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );
        let target0_px = cx.update(|_, cx| {
            h.canvas
                .read(cx)
                .camera()
                .world_to_pixels(Pt { x: 0, y: 8 * g })
        });
        keys(cx, "ctrl-v");
        cx.simulate_mouse_move(target0_px, None, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_click(target0_px, Modifiers::none());
        cx.run_until_parked();

        cx.update(|_, cx| {
            let d0 = raw0.read(cx);
            assert_eq!(d0.part_count(), 4);
            assert_eq!(d0.wires().count(), 2);
            assert_eq!(
                d0.net_count(),
                6,
                "pasted group must have its own 3 isolated nets"
            );
            let mut pasted_parts: Vec<_> = d0
                .parts()
                .filter(|&(id, _)| id != r1_id && id != r2_id)
                .map(|(id, p)| (id, p.at.x, p.designator.clone()))
                .collect();
            pasted_parts.sort_by_key(|&(_, x, _)| x);
            assert_eq!(pasted_parts.len(), 2);
            assert_ne!(pasted_parts[0].2.as_ref(), "R1");
            assert_ne!(pasted_parts[1].2.as_ref(), "R2");
            assert_ne!(pasted_parts[0].2, pasted_parts[1].2);
            let current_src_nets = check_pair_connectivity(d0, r1_id, r2_id);
            let copy_nets = check_pair_connectivity(d0, pasted_parts[0].0, pasted_parts[1].0);
            for net in copy_nets {
                assert!(
                    !current_src_nets.contains(&net),
                    "T7.1: pasted group must have no connection to source"
                );
            }
        });

        // Deleting everything in Tab 0 leaves Tab 1 completely unaffected.
        keys(cx, "ctrl-a");
        keys(cx, "delete");
        cx.update(|_, cx| {
            assert_eq!(raw0.read(cx).part_count(), 0);
            let d1 = raw1.read(cx);
            assert_eq!(d1.part_count(), 2);
            assert_eq!(d1.wires().count(), 1);
            assert_eq!(d1.net_count(), 3);
        });
    }

    #[gpui::test]
    fn u5_3_cut_paste_menu_toolbar_focus_uq14_and_uinv5_gate(cx: &mut TestAppContext) {
        use omnia_doc::Orient;

        let (h, cx) = open(cx);
        let doc0 = doc_at(&h, 0, cx);
        let state_entity = cx.update(|_, cx| h.workspace.read(cx).command_state().unwrap().clone());
        let g = omnia_doc::GRID_NM;

        let (raw0, overlay0, sheet_focus) = cx.update(|_, cx| {
            let raw0 = doc0.read(cx).doc().clone();
            let change = raw0.update(cx, |doc, cx| {
                let c = doc
                    .apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
                    .unwrap();
                cx.notify();
                c
            });
            let overlay0 = h.canvas.read(cx).overlay().expect("overlay mounted");
            overlay0.update(cx, |o, cx| o.on_doc_change(&change, cx));
            let focus = h.canvas.read(cx).focus_handle().clone();
            (raw0, overlay0, focus)
        });
        cx.run_until_parked();

        // Settle pointer modality before measuring static sheet paints (UQ14/UQ15).
        let _ = to_mouse(&h, cx);
        assert!(h.sheet_focused(cx));

        // Select all, then copy via toolbar button while sheet is already focused: 0 static paints.
        keys(cx, "ctrl-a");
        let _ = to_mouse(&h, cx);
        let static_before = cx.update(|_, cx| overlay0.read(cx).sheet_paint_count(cx));
        click_on(cx, "toolbar-edit.copy");
        cx.update(|_, cx| {
            assert!(state_entity.read(cx).has_clip);
            assert!(SheetCanvas::has_clip(cx));
            assert_eq!(
                overlay0.read(cx).sheet_paint_count(cx),
                static_before,
                "UQ14/INV11: toolbar Copy with sheet focused must cause 0 static sheet paints"
            );
        });

        // Clicking toolbar Paste while sheet is already focused arms paste with 0 static paints.
        click_on(cx, "toolbar-edit.paste");
        cx.update(|_, cx| {
            assert!(matches!(
                h.canvas.read(cx).tool_state(cx),
                omnia_canvas::tool::ToolState::Pasting(_)
            ));
            assert_eq!(
                overlay0.read(cx).sheet_paint_count(cx),
                static_before,
                "UQ14/INV11: toolbar Paste with sheet focused must cause 0 static sheet paints"
            );
        });
        keys(cx, "escape");
        cx.update(|_, cx| {
            assert_eq!(
                h.canvas.read(cx).tool_state(cx).phase(),
                omnia_canvas::tool::ToolPhase::Idle
            );
        });

        // Cut via toolbar button removes R1, clears selection, and keeps has_clip true.
        keys(cx, "ctrl-a");
        click_on(cx, "toolbar-edit.cut");
        cx.update(|_, cx| {
            assert_eq!(raw0.read(cx).part_count(), 0);
            let s = *state_entity.read(cx);
            assert!(!s.has_selection);
            assert!(s.has_clip);
            assert!(s.can_undo);
            assert!(!(actions::action_spec("edit.cut").unwrap().enabled)(&s));
            assert!(!(actions::action_spec("edit.copy").unwrap().enabled)(&s));
            assert!((actions::action_spec("edit.paste").unwrap().enabled)(&s));
        });

        // Move focus outside the sheet (Toolbox dock), then invoke Edit > Paste: focus must move
        // to the sheet (UQ14) so R rotates the live paste ghost before commit.
        let dock = focus_toolbox(&h.workspace, cx);
        assert!(cx.update(|window, _| dock.is_focused(window)));
        click_on(cx, "menu-edit");
        click_on(cx, "menu-item-edit.paste");
        cx.update(|window, cx| {
            assert!(
                sheet_focus.is_focused(window),
                "UQ14: Edit > Paste from non-sheet focus must focus sheet for R/X/Y"
            );
            assert!(matches!(
                h.canvas.read(cx).tool_state(cx),
                omnia_canvas::tool::ToolState::Pasting(_)
            ));
        });
        let paste_px = cx.update(|_, cx| {
            h.canvas
                .read(cx)
                .camera()
                .world_to_pixels(Pt { x: 4 * g, y: 0 })
        });
        cx.simulate_mouse_move(paste_px, None, Modifiers::none());
        cx.run_until_parked();
        keys(cx, "r");
        cx.simulate_click(paste_px, Modifiers::none());
        cx.run_until_parked();

        cx.update(|_, cx| {
            let d0 = raw0.read(cx);
            assert_eq!(d0.part_count(), 1);
            let (_, part) = d0.parts().next().unwrap();
            assert_eq!(part.orient, Orient::ROT_90);
        });

        // Undo paste, then undo cut -> restores the original unrotated R1.
        keys(cx, "ctrl-z");
        assert_eq!(cx.update(|_, cx| raw0.read(cx).part_count()), 0);
        keys(cx, "ctrl-z");
        cx.update(|_, cx| {
            let d0 = raw0.read(cx);
            assert_eq!(d0.part_count(), 1);
            let (_, part) = d0.parts().next().unwrap();
            assert_eq!(part.orient, Orient::IDENTITY);
        });

        // UINV5: when CanvasEdits::clipboard is false, Cut/Copy/Paste do nothing even with
        // selection and clipboard populated, and Copy leaves an empty clipboard empty.
        keys(cx, "ctrl-a");
        cx.update(|_, cx| {
            state_entity.update(cx, |s, cx| {
                s.canvas_edits.clipboard = false;
                cx.notify();
            });
        });
        cx.run_until_parked();
        let rev_before_disabled = cx.update(|_, cx| raw0.read(cx).revision());
        keys(cx, "ctrl-x");
        keys(cx, "ctrl-v");
        cx.update(|_, cx| {
            assert_eq!(raw0.read(cx).revision(), rev_before_disabled);
            assert_eq!(raw0.read(cx).part_count(), 1);
            assert_eq!(
                h.canvas.read(cx).tool_state(cx).phase(),
                omnia_canvas::tool::ToolPhase::Idle
            );
        });

        // External clipboard clear updates CommandState::has_clip via the CanvasClipboard
        // global observer, and with clipboard gate off Ctrl+C / Ctrl+X must not repopulate it.
        cx.update(|_, cx| {
            omnia_canvas::tool::paste::clear_clip(cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let s = *state_entity.read(cx);
            assert!(!SheetCanvas::has_clip(cx));
            assert!(!s.has_clip);
        });
        keys(cx, "ctrl-c");
        keys(cx, "ctrl-x");
        cx.update(|_, cx| {
            assert_eq!(raw0.read(cx).revision(), rev_before_disabled);
            assert_eq!(raw0.read(cx).part_count(), 1);
            assert!(
                !SheetCanvas::has_clip(cx),
                "UINV5: disabled Copy/Cut must not populate clipboard"
            );
            assert!(!state_entity.read(cx).has_clip);
        });

        // Re-enabling the clipboard gate still keeps edit.paste disabled while clipboard is empty.
        cx.update(|_, cx| {
            state_entity.update(cx, |s, cx| {
                s.canvas_edits.clipboard = true;
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let s = *state_entity.read(cx);
            assert!(!s.has_clip);
            assert!(!(actions::action_spec("edit.paste").unwrap().enabled)(&s));
        });
    }

    #[gpui::test]
    fn u5_3_menu_and_toolbar_clipboard_actions_are_noops_while_editing_label(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let doc = doc_at(&h, 0, cx);
        let (raw, overlay, label_pos, revision) = cx.update(|_, cx| {
            let raw = doc.read(cx).doc().clone();
            raw.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 8))
                    .unwrap();
                doc.apply(omnia_doc::Command::AddLabel(omnia_doc::Label {
                    at: Pt::ZERO,
                    text: "VIN".into(),
                }))
                .unwrap();
                cx.notify();
            });
            let overlay = h.canvas.read(cx).overlay().expect("overlay mounted");
            let pos = h.canvas.read(cx).camera().world_to_pixels(Pt::ZERO);
            let revision = raw.read(cx).revision();
            (raw, overlay, pos, revision)
        });
        cx.run_until_parked();

        // Populate both selection and clipboard so Cut, Copy, and Paste are all enabled.
        keys(cx, "ctrl-a");
        keys(cx, "ctrl-c");
        cx.update(|_, cx| {
            assert!(SheetCanvas::has_clip(cx));
            let s = h.workspace.read(cx).command_state().unwrap().read(cx);
            assert!(s.has_selection);
            assert!(s.has_clip);
        });

        // Open inline net-label editing on "VIN".
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: label_pos,
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_mouse_up(label_pos, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        let initial_editor_text = cx.update(|_, cx| {
            assert!(
                h.canvas.read(cx).is_editing_label(cx),
                "double-clicking a net label must open the inline label editor"
            );
            overlay
                .read(cx)
                .label_editor_text(cx)
                .expect("label editor text")
        });
        assert_eq!(initial_editor_text.as_ref(), "VIN");

        let assert_edit_intact = |cx: &mut VisualTestContext, label: &str| {
            cx.update(|_, cx| {
                assert!(
                    h.canvas.read(cx).is_editing_label(cx),
                    "{label}: inline label editor must stay open"
                );
                assert_eq!(
                    overlay.read(cx).label_editor_text(cx).as_deref(),
                    Some("VIN"),
                    "{label}: typed label text must stay intact"
                );
                assert_eq!(
                    raw.read(cx).revision(),
                    revision,
                    "{label}: document must remain unchanged"
                );
                assert!(
                    !matches!(
                        h.canvas.read(cx).tool_state(cx),
                        omnia_canvas::tool::ToolState::Pasting(_)
                    ),
                    "{label}: must not enter pasting while editing a label"
                );
            });
        };

        // 1. With focus in the inline label editor: menu and toolbar Cut/Copy/Paste are no-ops.
        for item in [
            "menu-item-edit.cut",
            "menu-item-edit.copy",
            "menu-item-edit.paste",
        ] {
            click_on(cx, "menu-edit");
            click_on(cx, item);
            assert_edit_intact(cx, item);
        }
        for btn in [
            "toolbar-edit.cut",
            "toolbar-edit.copy",
            "toolbar-edit.paste",
        ] {
            click_on(cx, btn);
            assert_edit_intact(cx, btn);
        }

        // 2. With focus in a dock (outside the sheet) while label editor is still open:
        //    menu and toolbar Paste/Cut/Copy are still no-ops, and Copy does not overwrite
        //    a cleared schematic clipboard.
        let _dock = focus_toolbox(&h.workspace, cx);
        click_on(cx, "menu-edit");
        click_on(cx, "menu-item-edit.paste");
        assert_edit_intact(cx, "dock + menu-item-edit.paste");
        click_on(cx, "toolbar-edit.paste");
        assert_edit_intact(cx, "dock + toolbar-edit.paste");
        cx.update(|_, cx| {
            omnia_canvas::tool::paste::clear_clip(cx);
        });
        cx.run_until_parked();
        click_on(cx, "menu-edit");
        click_on(cx, "menu-item-edit.copy");
        assert_edit_intact(cx, "dock + menu-item-edit.copy");
        assert!(
            !cx.update(|_, cx| SheetCanvas::has_clip(cx)),
            "menu Copy while editing a label must not overwrite the schematic clipboard"
        );
        click_on(cx, "toolbar-edit.copy");
        assert_edit_intact(cx, "dock + toolbar-edit.copy");
        assert!(
            !cx.update(|_, cx| SheetCanvas::has_clip(cx)),
            "toolbar Copy while editing a label must not overwrite the schematic clipboard"
        );
        click_on(cx, "menu-edit");
        click_on(cx, "menu-item-edit.cut");
        assert_edit_intact(cx, "dock + menu-item-edit.cut");
        assert!(!cx.update(|_, cx| SheetCanvas::has_clip(cx)));
        click_on(cx, "toolbar-edit.cut");
        assert_edit_intact(cx, "dock + toolbar-edit.cut");
        assert!(!cx.update(|_, cx| SheetCanvas::has_clip(cx)));
    }

    #[gpui::test]
    fn u4_5_switching_to_loading_tab_updates_router_sheet_focus(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let first_canvas_focus = cx.update(|_, cx| h.canvas.read(cx).focus_handle().clone());
        let (loading_doc, ws_focus, menu_focus) = cx.update(|window, cx| {
            let theme = theme::theme(cx);
            let loading_doc = cx.new(|cx| {
                Document::loading(PathBuf::from("/tmp/u4_5_loading_tab.omnia"), theme, cx)
            });
            h.workspace.update(cx, |ws, cx| {
                ws.add_document(loading_doc.clone(), window, cx);
            });
            let ws = h.workspace.read(cx);
            (
                loading_doc,
                ws.focus_handle().unwrap().clone(),
                ws.menu_bar().unwrap().read(cx).focus_handle().clone(),
            )
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| loading_doc.read(cx).state()),
            DocState::Loading
        );
        assert!(cx.update(|window, _| ws_focus.is_focused(window)));

        for _ in 0..80 {
            if cx.update(|window, _| menu_focus.is_focused(window)) {
                break;
            }
            cx.simulate_keystrokes("tab");
            cx.run_until_parked();
        }
        assert!(cx.update(|window, _| menu_focus.is_focused(window)));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, _| {
            assert!(ws_focus.is_focused(window));
            assert!(!first_canvas_focus.is_focused(window));
        });
    }

    /// UD22: a document that is still loading supplies no counts, so the project view hides
    /// them instead of showing placeholders; a ready document supplies its own.
    #[gpui::test]
    fn ud22_project_view_hides_counts_a_loading_document_cannot_supply(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let loading = cx.update(|window, cx| {
            let theme = theme::theme(cx);
            let loading =
                cx.new(|cx| Document::loading(PathBuf::from("/omnia-u73/c/slow.omnia"), theme, cx));
            h.workspace
                .update(cx, |ws, cx| ws.add_document(loading.clone(), window, cx));
            loading
        });
        cx.run_until_parked();
        let view = cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            ws.sheet.as_ref().unwrap().project_view(cx)
        });
        assert_eq!(view.designs.len(), 2);
        assert_eq!(
            view.designs[0].parts,
            Some(0),
            "a ready document supplies counts"
        );
        assert_eq!(view.designs[0].nets, Some(0));
        let slow = &view.designs[1];
        assert_eq!(slow.id, loading.entity_id().as_u64());
        assert_eq!((slow.parts, slow.nets), (None, None));
        assert_eq!(
            slow.folder.as_deref(),
            Some(std::path::Path::new("/omnia-u73/c"))
        );
        assert_eq!(view.active, Some(1));
        assert_eq!(
            view.instruments, None,
            "no Instruments count for a loading sheet"
        );
    }

    #[gpui::test]
    fn u4_6_edit_during_save_records_saved_parts_and_preview_snapshot(cx: &mut TestAppContext) {
        let dir = TestTempDir::new("u46_edit_during_save");
        let path = dir.file("snapshot.omnia");
        let recent_path = dir.file("recent.ron");

        let mut initial = Doc::new();
        initial
            .apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
            .unwrap();
        let (initial_bytes, _) = files::serialize_doc(&initial).unwrap();
        files::save_bytes(&path, &initial_bytes).unwrap();

        let (h, cx) = open(cx);
        cx.update(|window, cx| {
            cx.set_global(RecentFilesPath(recent_path.clone()));
            cx.set_global(RecentFiles::default());
            h.workspace
                .update(cx, |ws, cx| ws.open_paths(vec![path.clone()], window, cx));
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let raw = h
                .workspace
                .read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone();
            raw.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R2", 12))
                    .unwrap();
                cx.notify();
            });
            h.workspace.update(cx, |ws, cx| {
                ws.active_document().unwrap().update(cx, |d, cx| d.sync(cx));
            });
        });
        cx.run_until_parked();

        // Initiate Save on the 2-part doc, then mutate to 3 parts before the background write completes.
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| ws.save_active(window, cx));
            assert_eq!(
                h.workspace
                    .read(cx)
                    .active_document()
                    .unwrap()
                    .read(cx)
                    .state(),
                DocState::Saving
            );
            let raw = h
                .workspace
                .read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone();
            raw.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R3", 24))
                    .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();

        let disk = files::load_doc(&path, &SymbolLibrary::builtin()).unwrap();
        assert_eq!(
            disk.parts().count(),
            2,
            "disk contains 2-part saved snapshot"
        );
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.active_document().unwrap().read(cx).part_count(cx), 3);
            let recent = cx.global::<RecentFiles>();
            let entry = recent.get(&path).expect("recent entry recorded on save");
            assert_eq!(
                entry.parts, 2,
                "RecentEntry::parts must reflect the 2 saved parts, not the 3 live parts"
            );
            let preview = entry
                .preview
                .as_ref()
                .expect("RecentEntry::preview captured on save");
            assert_eq!(
                preview.boxes.len(),
                2,
                "RecentEntry::preview must contain only the 2 saved part boxes"
            );
        });
        let disk_recent = RecentFiles::load(&recent_path).expect("load recent.ron");
        let disk_entry = disk_recent.get(&path).expect("disk recent entry");
        assert_eq!(disk_entry.parts, 2);
        assert_eq!(disk_entry.preview.as_ref().unwrap().boxes.len(), 2);
    }

    #[gpui::test]
    fn u4_6_recent_saver_serializes_concurrent_writes_and_quit_flush(cx: &mut TestAppContext) {
        use crate::home::preview::{PreviewBox, PreviewWire};
        use std::sync::atomic::AtomicBool;
        use std::sync::mpsc;
        use std::time::Duration;

        let dir = TestTempDir::new("u46_recent_saver");
        let recent_path = dir.file("recent.ron");
        let path_v1 = dir.file("v1.omnia");
        let path_v2 = dir.file("v2.omnia");
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);

        let make_recent = |p: &Path, parts: u32| {
            let mut rf = RecentFiles::new();
            rf.record(RecentEntry {
                path: p.to_path_buf(),
                opened: now,
                center: (0, 0),
                zoom: 1.0,
                parts,
                preview: Some(PreviewSummary {
                    symbols: std::sync::Arc::from([]),
                    bounds: PreviewBox {
                        min_x: 0,
                        min_y: 0,
                        max_x: 2_540_000,
                        max_y: 2_540_000,
                    },
                    boxes: Arc::from([PreviewBox {
                        min_x: 0,
                        min_y: 0,
                        max_x: 2_540_000,
                        max_y: 2_540_000,
                    }]),
                    wires: Arc::from([PreviewWire {
                        vertical: false,
                        line: 0,
                        start: 0,
                        end: 2_540_000,
                    }]),
                }),
            });
            rf
        };

        let recent_v1 = make_recent(&path_v1, 1);
        let recent_v2 = make_recent(&path_v2, 2);

        // Case A: Queue rev 1 then rev 2, synchronously flush on close (`persist_state_on_close`),
        // and verify stale rev 1 is skipped and rev 2 wins on disk without deadlock.
        let (h, cx) = open(cx);
        cx.update(|_, cx| {
            cx.set_global(RecentFilesPath(recent_path.clone()));
            cx.set_global(recent_v1.clone());
            persist_recent_if_configured(cx);
            cx.set_global(recent_v2.clone());
            persist_recent_if_configured(cx);
        });
        let (io_lock, latest_rev, saved_rev) = cx.update(|_, cx| {
            let saver = cx.global::<RecentSaver>();
            (
                Arc::clone(&saver.io_lock),
                Arc::clone(&saver.latest_rev),
                Arc::clone(&saver.saved_rev),
            )
        });
        assert_eq!(latest_rev.load(Ordering::Acquire), 2);
        assert_eq!(saved_rev.load(Ordering::Acquire), 0);

        cx.update(|window, cx| {
            h.workspace
                .update(cx, |ws, cx| ws.persist_state_on_close(window, cx));
        });
        assert_eq!(saved_rev.load(Ordering::Acquire), 3);
        let on_disk = RecentFiles::load(&recent_path).expect("load flushed recent.ron");
        assert_eq!(on_disk, recent_v2);

        let stale_wrote = write_recent_revision_locked(
            1,
            &recent_path,
            &recent_v1,
            &io_lock,
            &latest_rev,
            &saved_rev,
        )
        .unwrap();
        assert!(!stale_wrote, "stale rev 1 must be skipped after quit flush");
        cx.run_until_parked();
        assert_eq!(RecentFiles::load(&recent_path).unwrap(), recent_v2);

        // Case B: Concurrent writers on separate OS threads contend on `io_lock`; verify strict
        // serialization (no overlap, no deadlock) and newest revision ends on disk.
        let concurrent_path = dir.file("concurrent_recent.ron");
        let lock = Mutex::new(());
        let latest = AtomicU64::new(1);
        let saved = AtomicU64::new(0);
        let t1_in_write = AtomicBool::new(false);
        let t1_done = AtomicBool::new(false);
        let t1_saw_overlap = AtomicBool::new(false);
        let t2_entered = AtomicBool::new(false);

        let (t1_res, t2_res, t1_held, t2_held, t2_entry) = std::thread::scope(|scope| {
            let (t1_tx, t1_rx) = mpsc::channel();
            let (t1_rel_tx, t1_rel_rx) = mpsc::channel();
            let (t2_tx, t2_rx) = mpsc::channel();
            let (t2_rel_tx, t2_rel_rx) = mpsc::channel();

            let lock_r = &lock;
            let latest_r = &latest;
            let saved_r = &saved;
            let p_r = &concurrent_path;
            let v1_r = &recent_v1;
            let v2_r = &recent_v2;
            let t1_in_r = &t1_in_write;
            let t1_done_r = &t1_done;
            let t1_ov_r = &t1_saw_overlap;
            let t2_ent_r = &t2_entered;

            let t1 = scope.spawn(move || {
                write_recent_revision_locked_with(
                    1,
                    p_r,
                    v1_r,
                    lock_r,
                    latest_r,
                    saved_r,
                    |p, s| {
                        t1_in_r.store(true, Ordering::SeqCst);
                        let _ = t1_tx.send(());
                        let _ = t1_rel_rx.recv();
                        let overlap = t2_ent_r.load(Ordering::SeqCst);
                        let res = s.save(p);
                        t1_in_r.store(false, Ordering::SeqCst);
                        t1_done_r.store(true, Ordering::SeqCst);
                        t1_ov_r.store(overlap, Ordering::SeqCst);
                        res
                    },
                )
            });

            let t1_entered = t1_rx.recv().is_ok();
            let t1_held =
                t1_entered && matches!(lock_r.try_lock(), Err(std::sync::TryLockError::WouldBlock));
            latest_r.store(2, Ordering::Release);

            let t2 = scope.spawn(move || {
                write_recent_revision_locked_with(
                    2,
                    p_r,
                    v2_r,
                    lock_r,
                    latest_r,
                    saved_r,
                    |p, s| {
                        t2_ent_r.store(true, Ordering::SeqCst);
                        let saw_active = t1_in_r.load(Ordering::SeqCst);
                        let saw_done = t1_done_r.load(Ordering::SeqCst);
                        let _ = t2_tx.send((saw_active, saw_done));
                        let _ = t2_rel_rx.recv();
                        s.save(p)
                    },
                )
            });

            let _ = t1_rel_tx.send(());
            let t2_entry = t2_rx.recv().ok();
            let t2_held = t2_entry.is_some()
                && matches!(lock_r.try_lock(), Err(std::sync::TryLockError::WouldBlock));
            let _ = t2_rel_tx.send(());
            (
                t1.join().unwrap(),
                t2.join().unwrap(),
                t1_held,
                t2_held,
                t2_entry,
            )
        });

        assert!(t1_held);
        assert!(t2_held);
        assert!(!t1_saw_overlap.load(Ordering::SeqCst));
        assert_eq!(t2_entry, Some((false, true)));
        assert!(t1_res.unwrap());
        assert!(t2_res.unwrap());
        assert_eq!(saved.load(Ordering::Acquire), 2);
        assert_eq!(RecentFiles::load(&concurrent_path).unwrap(), recent_v2);
    }

    /// U5.4 / UTC-wiring-prefs / WD12 / UD14 / WK10 / UINV2 / UB3:
    /// Setting follow threshold to 3 in Preferences persists to `prefs.ron`, propagates to all
    /// open (active and hidden), newly created, background-opened, and restarted canvases with
    /// zero spurious `SheetView` repaints or `Workspace` renders, drives live move-drag follow
    /// decisions at threshold 3 (`< 3` follows, `>= 3` detaches), and invalid threshold `0` in
    /// `prefs.ron` is rejected on restart with a warning toast and `WK10` fallback on the canvas.
    #[gpui::test]
    fn u5_4_utc_wiring_prefs_end_to_end(cx: &mut TestAppContext) {
        use crate::{
            dialogs::PreferencesDialog,
            persist::{SymbolStyle, WiringPrefsFile},
            toast::ToastKind,
        };
        use gpui::Focusable as _;
        use omnia_doc::{Command, ItemId, Wire};

        let dir = TestTempDir::new("utc_wiring_prefs_e2e");
        let prefs_path = dir.file("prefs.ron");
        let recent_path = dir.file("recent.ron");
        let window_path = dir.file("window.ron");
        let recovery_dir = dir.file("recovery");
        let opened_path = dir.file("opened.omnia");
        write_omnia_with_parts(&opened_path, 1);

        let (h, cx) = open(cx);
        cx.update(|_, cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(RecentFilesPath(recent_path.clone()));
            cx.set_global(WindowStatePath(window_path.clone()));
            cx.set_global(RecoveryDir(recovery_dir.clone()));
            cx.set_global(RecentFiles::default());
            cx.set_global(Prefs::default());
        });

        // Open a second tab so we have both a hidden tab (Tab 0) and an active tab (Tab 1).
        keys(cx, "ctrl-n");
        let (canvas0, overlay0, canvas1, overlay1) = cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.documents().len(), 2);
            assert_eq!(ws.active_index(), Some(1));
            let c0 = ws.documents()[0].read(cx).canvas().clone();
            let o0 = c0.read(cx).overlay().expect("tab 0 overlay");
            let c1 = ws.documents()[1].read(cx).canvas().clone();
            let o1 = c1.read(cx).overlay().expect("tab 1 overlay");
            assert_eq!(c0.read(cx).wiring_prefs(), WiringPrefs::default());
            assert_eq!(c1.read(cx).wiring_prefs(), WiringPrefs::default());
            (c0, o0, c1, o1)
        });

        // Settle mouse modality so UINV2/UB3 paint checks isolate shell/pref changes cleanly.
        let _ = to_mouse(&h, cx);
        let (ws_renders0, sheet0_paints0, sheet1_paints0) = cx.update(|_, cx| {
            (
                h.workspace.read(cx).renders,
                overlay0.read(cx).sheet_paint_count(cx),
                overlay1.read(cx).sheet_paint_count(cx),
            )
        });

        // 1. UINV2/UB3: unrelated Prefs changes and matching WiringPrefs cause 0 SheetView repaints
        //    and 0 Workspace renders.
        cx.update(|_, cx| {
            let mut next = cx.global::<Prefs>().clone();
            next.autosave = false;
            next.symbols = SymbolStyle::Iec;
            cx.set_global(next);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(h.workspace.read(cx).renders, ws_renders0);
            assert_eq!(overlay0.read(cx).sheet_paint_count(cx), sheet0_paints0);
            assert_eq!(overlay1.read(cx).sheet_paint_count(cx), sheet1_paints0);
            assert_eq!(canvas0.read(cx).wiring_prefs(), WiringPrefs::default());
            assert_eq!(canvas1.read(cx).wiring_prefs(), WiringPrefs::default());
        });

        // Setting matching WiringPrefs again is also a 0-repaint no-op.
        cx.update(|_, cx| {
            let next = cx.global::<Prefs>().clone();
            cx.set_global(next);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(h.workspace.read(cx).renders, ws_renders0);
            assert_eq!(overlay0.read(cx).sheet_paint_count(cx), sheet0_paints0);
            assert_eq!(overlay1.read(cx).sheet_paint_count(cx), sheet1_paints0);
        });

        // 2. Open Preferences (Ctrl+,) and set follow pin threshold to 3 (UTC-wiring-prefs).
        keys(cx, "ctrl-,");
        let dialog = cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .expect("prefs dialog open")
                .clone()
                .downcast::<PreferencesDialog>()
                .expect("PreferencesDialog")
        });
        cx.update(|window, cx| {
            let field_focus = dialog.read(cx).threshold_field().focus_handle(cx);
            window.focus(&field_focus, cx);
        });
        cx.run_until_parked();

        // Record paint baseline once dialog is open and threshold field is focused.
        let (canvas0_renders_dialog, canvas1_renders_dialog, sheet0_dialog, sheet1_dialog) = cx
            .update(|_, cx| {
                (
                    canvas0.read(cx).render_count(),
                    canvas1.read(cx).render_count(),
                    overlay0.read(cx).sheet_paint_count(cx),
                    overlay1.read(cx).sheet_paint_count(cx),
                )
            });

        keys(cx, "ctrl-a");
        keys(cx, "3");
        cx.run_until_parked();

        // Both open canvases (hidden Tab 0 and active Tab 1) and their overlays report 3,
        // `prefs.ron` persists 3, and SheetView / SheetCanvas did 0 repaints (UINV2/UB3).
        cx.update(|_, cx| {
            assert_eq!(canvas0.read(cx).wiring_prefs().follow_pin_threshold(), 3);
            assert_eq!(overlay0.read(cx).wiring_prefs().follow_pin_threshold(), 3);
            assert_eq!(canvas1.read(cx).wiring_prefs().follow_pin_threshold(), 3);
            assert_eq!(overlay1.read(cx).wiring_prefs().follow_pin_threshold(), 3);
            assert_eq!(
                canvas0.read(cx).render_count(),
                canvas0_renders_dialog,
                "UINV2: changing wiring prefs must not re-render hidden SheetCanvas"
            );
            assert_eq!(
                canvas1.read(cx).render_count(),
                canvas1_renders_dialog,
                "UINV2: changing wiring prefs must not re-render active SheetCanvas"
            );
            assert_eq!(
                overlay0.read(cx).sheet_paint_count(cx),
                sheet0_dialog,
                "UINV2/UB3: changing wiring prefs must not repaint hidden SheetView"
            );
            assert_eq!(
                overlay1.read(cx).sheet_paint_count(cx),
                sheet1_dialog,
                "UINV2/UB3: changing wiring prefs must not repaint active SheetView"
            );
        });
        assert_eq!(
            Prefs::load(&prefs_path)
                .expect("prefs.ron written")
                .wiring
                .follow_pin_threshold,
            3
        );

        // Toggle an unrelated preference (autosave) while Preferences is open:
        // first click switches keyboard->mouse modality (at most 1 UQ15 paint); second click
        // stays in mouse modality and causes 0 sheet paints (UINV2/UB3).
        let modality_switches = u64::from(keyboard_modality(cx));
        click_on(cx, "dialog-prefs-autosave");
        cx.run_until_parked();
        let (canvas1_after_first_click, sheet1_after_first_click) = cx.update(|_, cx| {
            let c1 = canvas1.read(cx).render_count();
            let s1 = overlay1.read(cx).sheet_paint_count(cx);
            assert!(
                c1 - canvas1_renders_dialog <= modality_switches,
                "UQ15: pointer click after keyboard had {} canvas renders for {modality_switches} switch",
                c1 - canvas1_renders_dialog
            );
            assert!(
                s1 - sheet1_dialog <= modality_switches,
                "UQ15: pointer click after keyboard had {} sheet paints for {modality_switches} switch",
                s1 - sheet1_dialog
            );
            assert_eq!(canvas0.read(cx).render_count(), canvas0_renders_dialog);
            assert_eq!(overlay0.read(cx).sheet_paint_count(cx), sheet0_dialog);
            (c1, s1)
        });
        click_on(cx, "dialog-prefs-autosave");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(canvas0.read(cx).render_count(), canvas0_renders_dialog);
            assert_eq!(canvas1.read(cx).render_count(), canvas1_after_first_click);
            assert_eq!(overlay0.read(cx).sheet_paint_count(cx), sheet0_dialog);
            assert_eq!(
                overlay1.read(cx).sheet_paint_count(cx),
                sheet1_after_first_click
            );
        });

        // Toggle select_mode (Enclosed -> Intersecting) while Preferences is open: propagates to
        // both open overlays immediately with 0 sheet paints (UINV2/UB3).
        click_on(cx, "dialog-prefs-select-enclosed");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                overlay0.read(cx).select_mode(),
                omnia_doc::prefs::SelectMode::Enclosed
            );
            assert_eq!(
                overlay1.read(cx).select_mode(),
                omnia_doc::prefs::SelectMode::Enclosed
            );
            assert_eq!(overlay0.read(cx).sheet_paint_count(cx), sheet0_dialog);
            assert_eq!(
                overlay1.read(cx).sheet_paint_count(cx),
                sheet1_after_first_click
            );
        });
        click_on(cx, "dialog-prefs-select-intersecting");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                overlay0.read(cx).select_mode(),
                omnia_doc::prefs::SelectMode::Intersecting
            );
            assert_eq!(
                overlay1.read(cx).select_mode(),
                omnia_doc::prefs::SelectMode::Intersecting
            );
        });

        keys(cx, "escape");
        assert!(cx.debug_bounds("dialog-prefs").is_none());

        // 3. Newly created tab (Ctrl+N) and background-opened file tab both inherit threshold 3.
        keys(cx, "ctrl-n");
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                assert_eq!(ws.documents().len(), 3);
                assert_eq!(
                    ws.documents()[2]
                        .read(cx)
                        .canvas()
                        .read(cx)
                        .wiring_prefs()
                        .follow_pin_threshold(),
                    3
                );
                ws.open_paths(vec![opened_path.clone()], window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.documents().len(), 4);
            assert_eq!(ws.documents()[3].read(cx).state(), DocState::Ready);
            for (idx, doc) in ws.documents().iter().enumerate() {
                let c = doc.read(cx).canvas().read(cx);
                assert_eq!(
                    c.wiring_prefs().follow_pin_threshold(),
                    3,
                    "tab {idx} canvas must report threshold 3"
                );
                assert_eq!(
                    c.overlay()
                        .unwrap()
                        .read(cx)
                        .wiring_prefs()
                        .follow_pin_threshold(),
                    3,
                    "tab {idx} overlay must report threshold 3"
                );
            }
        });

        // 4. Simulated restart loads `prefs.ron` (threshold 3) onto initial & newly created
        //    canvases, and threshold 3 actually drives live move-drag follow decisions (WD12/WK10).
        let restart_cx = TestAppContext::single();
        restart_cx.update(|cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(RecentFilesPath(recent_path.clone()));
            cx.set_global(WindowStatePath(window_path.clone()));
            cx.set_global(RecoveryDir(recovery_dir.clone()));
            cx.set_global(RecentFiles::default());
        });
        let restart_win = restart_cx
            .update(|cx| crate::open_workspace(cx, None))
            .expect("restart workspace");
        let mut restart_v = VisualTestContext::from_window(restart_win.into(), &restart_cx);
        restart_v.simulate_resize(size(px(1440.0), px(900.0)));
        restart_v.update(|window, _| window.activate_window());
        restart_v.run_until_parked();

        let (restart_ws, restart_canvas, restart_doc) = restart_cx.update(|cx| {
            let ws = restart_win
                .read(cx)
                .expect("restart shell")
                .workspace_entity()
                .clone();
            let canvas = ws.read(cx).canvas().unwrap().clone();
            let doc = ws.read(cx).active_document().unwrap().clone();
            assert_eq!(canvas.read(cx).wiring_prefs().follow_pin_threshold(), 3);
            assert_eq!(
                canvas
                    .read(cx)
                    .overlay()
                    .unwrap()
                    .read(cx)
                    .wiring_prefs()
                    .follow_pin_threshold(),
                3
            );
            (ws, canvas, doc)
        });

        // Helper: place a 5-pin OpAmp U1 (if not already present), wire `pin_count` pins
        // outward, drag U1 down 1 grid step, and report whether all `pin_count` wires followed.
        let g = omnia_doc::GRID_NM;
        let drag_opamp_with_connected_pins = |target_doc: &Entity<Document>,
                                              target_canvas: &Entity<SheetCanvas>,
                                              pin_count: usize,
                                              v: &mut VisualTestContext|
         -> bool {
            let (raw_doc, start_px, end_px, u1_id, outer_pts) = v.update(|_, cx| {
                let raw = target_doc.read(cx).doc().clone();
                let lib = SymbolLibrary::builtin();
                let opamp = lib.by_name("IC-COM-OpAmp").expect("OpAmp symbol");
                let offsets = [
                    Pt { x: -4 * g, y: 0 },
                    Pt { x: -4 * g, y: 0 },
                    Pt { x: 4 * g, y: 0 },
                ];
                let existing_u1 = raw.read(cx).parts().next().map(|(id, _)| id);
                let (u1_id, outer_pts, changes) = if let Some(u1_id) = existing_u1 {
                    let pins = raw.read(cx).pins(u1_id).unwrap().to_vec();
                    let outers = (0..pin_count).map(|idx| pins[idx] + offsets[idx]).collect();
                    (u1_id, outers, Vec::new())
                } else {
                    raw.update(cx, |doc, cx| {
                        let place_change = doc
                            .apply(lib.place_command(
                                opamp,
                                // Put pin 0 on K2 as the placement tool does. Otherwise the
                                // first vertical drag also snaps sideways onto detached wires.
                                Pt { x: g / 2, y: g / 2 },
                                omnia_doc::Orient::default(),
                                "U1".into(),
                                "OPAMP".into(),
                            ))
                            .unwrap();
                        let u1_id = match place_change.added[0] {
                            ItemId::Part(id) => id,
                            other => panic!("expected Part, got {other:?}"),
                        };
                        let pins = doc.pins(u1_id).unwrap().to_vec();
                        let mut wires = Vec::new();
                        let mut outers = Vec::new();
                        for idx in 0..pin_count {
                            let outer = pins[idx] + offsets[idx];
                            wires.push(Wire {
                                a: pins[idx],
                                b: outer,
                            });
                            outers.push(outer);
                        }
                        let wire_change = doc.apply(Command::AddWires(wires)).unwrap();
                        cx.notify();
                        (u1_id, outers, vec![place_change, wire_change])
                    })
                };
                let overlay = target_canvas.read(cx).overlay().unwrap();
                if !changes.is_empty() {
                    overlay.update(cx, |o, cx| {
                        for change in &changes {
                            o.on_doc_change(change, cx);
                        }
                    });
                }
                let body = raw.read(cx).part_body(u1_id).unwrap();
                let center = Pt {
                    x: (body.min.x + body.max.x) / 2,
                    y: (body.min.y + body.max.y) / 2,
                };
                let cam = target_canvas.read(cx).camera();
                (
                    raw,
                    cam.world_to_pixels(center),
                    cam.world_to_pixels(center + Pt { x: 0, y: g }),
                    u1_id,
                    outer_pts,
                )
            });
            v.run_until_parked();

            v.simulate_mouse_down(start_px, MouseButton::Left, Modifiers::none());
            v.simulate_mouse_move(end_px, MouseButton::Left, Modifiers::none());
            v.simulate_mouse_up(end_px, MouseButton::Left, Modifiers::none());
            v.run_until_parked();

            v.update(|_, cx| {
                let d = raw_doc.read(cx);
                let moved_pins = d.pins(u1_id).unwrap();
                outer_pts.iter().enumerate().all(|(idx, outer)| {
                    d.net_at(moved_pins[idx]).is_some()
                        && d.net_at(moved_pins[idx]) == d.net_at(*outer)
                })
            })
        };

        // At threshold 3: 2 connected pins (< 3) MUST follow.
        assert!(
            drag_opamp_with_connected_pins(&restart_doc, &restart_canvas, 2, &mut restart_v),
            "threshold 3: moving part with 2 connected pins (< 3) must follow"
        );

        // Open a fresh tab (still inherits threshold 3 on restart) and test 3 connected pins
        // (>= 3): at threshold 3 it MUST detach, whereas at default threshold 10 it would follow.
        keys(&mut restart_v, "ctrl-n");
        let (tab2_canvas, tab2_doc) = restart_v.update(|_, cx| {
            let ws = restart_ws.read(cx);
            assert_eq!(ws.documents().len(), 2);
            let c = ws.canvas().unwrap().clone();
            let d = ws.active_document().unwrap().clone();
            assert_eq!(c.read(cx).wiring_prefs().follow_pin_threshold(), 3);
            (c, d)
        });
        assert!(
            !drag_opamp_with_connected_pins(&tab2_doc, &tab2_canvas, 3, &mut restart_v),
            "threshold 3: moving part with 3 connected pins (>= 3) must detach (WK10/WD3)"
        );

        // Undo the detached move, change threshold back to 10 via Prefs, and confirm the same
        // 3-pin drag now follows on the live canvas!
        keys(&mut restart_v, "ctrl-z");
        restart_v.update(|_, cx| {
            let mut next = cx.global::<Prefs>().clone();
            next.wiring = WiringPrefsFile::from(WiringPrefs::default());
            cx.set_global(next);
        });
        restart_v.run_until_parked();
        restart_v.update(|_, cx| {
            assert_eq!(
                tab2_canvas.read(cx).wiring_prefs().follow_pin_threshold(),
                10
            );
        });
        assert!(
            drag_opamp_with_connected_pins(&tab2_doc, &tab2_canvas, 3, &mut restart_v),
            "default threshold 10: moving the same 3-pin part must follow"
        );

        // 5. Corrupt `prefs.ron` with `follow_pin_threshold: 0`: rejected on restart with a
        //    warning toast, default threshold (10) applied to the canvas, and file untouched.
        let saved = Prefs::load(&prefs_path).expect("saved prefs.ron");
        let zero_ron = saved
            .to_ron_string()
            .unwrap()
            .replace("follow_pin_threshold: 3", "follow_pin_threshold: 0");
        assert!(zero_ron.contains("follow_pin_threshold: 0"));
        std::fs::write(&prefs_path, &zero_ron).unwrap();

        let bad_cx = TestAppContext::single();
        bad_cx.update(|cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(RecentFilesPath(recent_path));
            cx.set_global(WindowStatePath(window_path));
            cx.set_global(RecoveryDir(recovery_dir));
            cx.set_global(RecentFiles::default());
        });
        let bad_win = bad_cx
            .update(|cx| crate::open_workspace(cx, None))
            .expect("restart with invalid prefs");
        let bad_v = VisualTestContext::from_window(bad_win.into(), &bad_cx);
        bad_v.run_until_parked();
        bad_cx.update(|cx| {
            let default_threshold = WiringPrefs::default().follow_pin_threshold();
            assert_eq!(
                cx.global::<Prefs>().wiring.follow_pin_threshold,
                default_threshold
            );
            let ws = bad_win
                .read(cx)
                .expect("bad prefs shell")
                .workspace_entity()
                .read(cx);
            assert_eq!(
                ws.canvas()
                    .unwrap()
                    .read(cx)
                    .wiring_prefs()
                    .follow_pin_threshold(),
                default_threshold,
                "invalid threshold 0 must fall back to WK10 default on canvas"
            );
            let toasts = ws.toast_layer().unwrap().read(cx).toasts();
            assert_eq!(toasts.len(), 1);
            assert_eq!(toasts[0].kind, ToastKind::Warning);
            assert!(toasts[0].title.contains("Preferences file unreadable"));
        });
        assert_eq!(std::fs::read_to_string(&prefs_path).unwrap(), zero_ron);
    }

    /// S3.1: simulated toolbar input drives Run/Pause/Stop and the analysis and
    /// engine pickers, and none of it repaints the sheet (`UB3`).
    #[gpui::test]
    fn s3_1_toolbar_run_controls_and_ub3(cx: &mut TestAppContext) {
        use crate::actions::{AnalysisChoice, EngineChoice, SimState as UiSimState};
        use crate::sim::SimPhase;

        let (ws, cx) = open_with_workspace(cx, |cx| Workspace::new(None).with_sheet(cx));
        cx.run_until_parked();
        // Sim is available once the controller binds.
        cx.update(|_, cx| {
            let state = *ws.read(cx).command_state().unwrap().read(cx);
            assert_eq!(state.sim, UiSimState::Idle);
        });
        let overlay = cx.update(|_, cx| {
            ws.read(cx)
                .canvas()
                .unwrap()
                .read(cx)
                .overlay()
                .unwrap()
                .clone()
        });
        let sheet_paints =
            |cx: &mut VisualTestContext| cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        let before = sheet_paints(cx);

        // Choose RIS-C (in-process) and DC OP through the real toolbar popover.
        let analysis_center = cx.debug_bounds("toolbar-analysis").unwrap().center();
        cx.simulate_click(analysis_center, gpui::Modifiers::none());
        cx.run_until_parked();
        let engine_center = cx.debug_bounds("toolbar-engine-risc").unwrap().center();
        cx.simulate_click(engine_center, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                ws.read(cx).command_state().unwrap().read(cx).engine,
                EngineChoice::RiscPreview
            );
        });
        cx.simulate_click(analysis_center, gpui::Modifiers::none());
        cx.run_until_parked();
        let op_center = cx.debug_bounds("toolbar-analysis-dc-op").unwrap().center();
        cx.simulate_click(op_center, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                ws.read(cx).command_state().unwrap().read(cx).analysis,
                AnalysisChoice::DcOp
            );
        });

        // Build a real loop (V1 -> R1 -> ground) on the live sheet, then Run.
        cx.update(|_, cx| {
            let doc_entity = ws
                .read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone();
            doc_entity.update(cx, |doc, _| {
                use omnia_doc::{Command, Orient, Pt, Wire};
                let catalog = omnia_parts::Catalog::builtin();
                let place = |doc: &mut Doc,
                             source: &str,
                             at: Pt,
                             des: &str,
                             value: Option<&str>| {
                    let cmd = catalog
                        .place_command_with_value(source, at, Orient::IDENTITY, des.into(), value)
                        .expect("part places");
                    let change = doc.apply(cmd).expect("part applies");
                    let [omnia_doc::ItemId::Part(part)] = change.added.as_slice() else {
                        panic!("one part");
                    };
                    *part
                };
                let v = place(doc, "omnia:vsource-dc", Pt { x: 0, y: 0 }, "V1", Some("5"));
                let r = place(
                    doc,
                    "omnia:resistor",
                    Pt {
                        x: 20_320_000,
                        y: -10_160_000,
                    },
                    "R1",
                    Some("10k"),
                );
                let g = place(
                    doc,
                    "omnia:ground",
                    Pt {
                        x: 20_320_000,
                        y: 20_320_000,
                    },
                    "",
                    None,
                );
                let vp: Vec<Pt> = doc.pins(v).unwrap().to_vec();
                let rp: Vec<Pt> = doc.pins(r).unwrap().to_vec();
                let gp: Vec<Pt> = doc.pins(g).unwrap().to_vec();
                // Clean non-crossing loop: V1+ -> R1.0, R1.1 -> GND, V1- -> GND.
                let mut add_path = |pts: &[Pt]| {
                    let segs: Vec<Wire> = pts
                        .windows(2)
                        .filter(|w| w[0] != w[1])
                        .map(|w| Wire { a: w[0], b: w[1] })
                        .collect();
                    doc.apply(Command::AddWires(segs)).unwrap();
                };
                add_path(&[
                    vp[0],
                    Pt {
                        x: vp[0].x,
                        y: rp[0].y,
                    },
                    rp[0],
                ]);
                let right_x = rp[1].x + 5_080_000;
                add_path(&[
                    rp[1],
                    Pt {
                        x: right_x,
                        y: rp[1].y,
                    },
                    Pt {
                        x: right_x,
                        y: gp[0].y,
                    },
                    gp[0],
                ]);
                add_path(&[
                    vp[1],
                    Pt {
                        x: vp[1].x,
                        y: gp[0].y,
                    },
                    gp[0],
                ]);
            });
        });
        cx.run_until_parked();
        let before_run = sheet_paints(cx);
        let run_center = cx.debug_bounds("toolbar-simulate.run").unwrap().center();
        cx.simulate_click(run_center, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(500));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ctrl = ws.read(cx).sim_controller().unwrap().read(cx);
            let phase = ctrl.phase().clone();
            let erc = ctrl.erc().to_vec();
            assert!(
                matches!(phase, SimPhase::Completed { .. } | SimPhase::Running { .. }),
                "DC OP run on the wired loop completes or runs, got {phase:?} (erc: {erc:?})"
            );
            assert_ne!(
                ws.read(cx).command_state().unwrap().read(cx).sim,
                UiSimState::Unavailable
            );
        });
        // Toolbar/sim-time updates never repaint the sheet (UB3).
        assert_eq!(sheet_paints(cx), before_run, "UB3: 0 SheetView paints");
        assert_eq!(before_run, before, "UB3: picker clicks painted 0 times");
    }

    /// U6.3: the Preferences flag reaches the part picker at once (no restart), and only a
    /// change notifies it.
    #[gpui::test]
    fn u6_3_part_descriptions_pref_applies_live(cx: &mut TestAppContext) {
        let (ws, cx) = open_with_workspace(cx, |cx| Workspace::new(None).with_sheet(cx));
        cx.run_until_parked();
        let picker = cx.update(|_, cx| ws.read(cx).toolbar().unwrap().read(cx).picker().clone());
        assert!(
            cx.update(|_, cx| picker.read(cx).shows_descriptions()),
            "on by default"
        );
        let set = |cx: &mut VisualTestContext, on: bool| {
            cx.update(|_, cx| {
                let mut prefs = cx.try_global::<Prefs>().cloned().unwrap_or_default();
                prefs.wiring.part_descriptions = on;
                cx.set_global(prefs);
            });
            cx.run_until_parked();
        };
        set(cx, false);
        assert!(!cx.update(|_, cx| picker.read(cx).shows_descriptions()));
        set(cx, true);
        assert!(cx.update(|_, cx| picker.read(cx).shows_descriptions()));
    }

    /// U6.2 (`docs/omnia-5-review.md` item 3): the ERC issues popover. Keyboard activation from
    /// its own `UINV12` stop, row navigation and target cycling, Esc, pointer motion with 0
    /// sheet paints (UINV2), pending rows, never jumping to a deleted part, live refresh and the
    /// move to clear across a tab switch with the popover kept open, the Open Diagnostics
    /// footer, and a narrow, short window.
    #[gpui::test]
    fn u6_2_erc_issues_popover(cx: &mut TestAppContext) {
        use crate::key_target::{KeyTarget, KeyTargetRouter};
        use crate::sim::erc_bar::ERC_POPOVER;

        let (ws, cx) = open_with_workspace(cx, |cx| Workspace::new(None).with_sheet(cx));
        cx.run_until_parked();
        let overlay = cx.update(|_, cx| {
            ws.read(cx)
                .canvas()
                .unwrap()
                .read(cx)
                .overlay()
                .unwrap()
                .clone()
        });
        let sheet_paints =
            |cx: &mut VisualTestContext| cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        let bar = cx.update(|_, cx| ws.read(cx).erc_bar().unwrap().clone());
        let key_target = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                KeyTargetRouter::for_window(window, cx)
                    .unwrap()
                    .read(cx)
                    .target()
            })
        };
        let selected = |cx: &mut VisualTestContext, part: omnia_doc::PartId| {
            cx.update(|_, cx| {
                overlay
                    .read(cx)
                    .selection()
                    .contains(&omnia_doc::ItemId::Part(part))
            })
        };
        let clear_selection = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| overlay.update(cx, |o, cx| o.set_selection([], cx)));
        };

        // Two resistors named "R1": an ERC002 error naming both.
        let doc_entity = cx.update(|_, cx| {
            ws.read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone()
        });
        let (first, dup) = cx.update(|_, cx| {
            doc_entity.update(cx, |doc, _| {
                let catalog = omnia_parts::Catalog::builtin();
                let mut place = |x: i32| {
                    let cmd = catalog
                        .place_command_with_value(
                            "omnia:resistor",
                            Pt { x, y: 0 },
                            omnia_doc::Orient::IDENTITY,
                            "R1".into(),
                            Some("10k"),
                        )
                        .expect("resistor places");
                    let change = doc.apply(cmd).expect("applies");
                    let [omnia_doc::ItemId::Part(part)] = change.added.as_slice() else {
                        panic!("one part");
                    };
                    *part
                };
                (place(0), place(20_320_000))
            })
        });
        let settle = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let controller = ws.read(cx).sim_controller().unwrap().clone();
                controller.update(cx, |c, cx| c.note_live_doc(&doc_entity, cx));
            });
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(200));
            cx.run_until_parked();
        };
        settle(cx);
        let dup_row = cx.update(|_, cx| {
            let bar = bar.read(cx);
            let row = bar
                .issues()
                .iter()
                .position(|i| i.code == omnia_sim::ErcCode::Erc002)
                .expect("ERC002 row");
            assert_eq!(bar.issues()[row].parts, vec![first, dup]);
            assert_eq!(
                bar.issues()[row].title.as_ref(),
                "Duplicate designator · R1"
            );
            // Errors come before warnings.
            let severities: Vec<_> = bar.issues().iter().map(|i| i.severity).collect();
            let mut sorted = severities.clone();
            sorted.sort_by_key(|s| *s != ErcSeverity::Error);
            assert_eq!(severities, sorted);
            row
        });

        // 1. Keyboard: Tab focus on the indicator, Enter opens, Down/Enter jump, Esc closes.
        //    GPUI focus stays on the indicator throughout (UQ14).
        let erc_focus = cx.update(|_, cx| bar.read(cx).focus_handle().unwrap().clone());
        cx.update(|window, cx| window.focus(&erc_focus, cx));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let paints_open = sheet_paints(cx);
        assert!(cx.update(|_, cx| bar.read(cx).is_open()), "Enter opens");
        assert_eq!(key_target(cx), KeyTarget::Popover(ERC_POPOVER));
        let navigable: Vec<usize> = cx.update(|_, cx| {
            bar.read(cx)
                .issues()
                .iter()
                .enumerate()
                .filter(|(_, i)| !i.parts.is_empty())
                .map(|(row, _)| row)
                .collect()
        });
        let steps = navigable.iter().position(|&r| r == dup_row).unwrap() + 1;
        for _ in 0..steps {
            cx.simulate_keystrokes("down");
        }
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(
            selected(cx, first),
            "Enter on the row jumps to its first part"
        );
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(
            selected(cx, dup),
            "a second activation cycles to the next part"
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| bar.read(cx).is_open()), "Esc closes");
        assert_eq!(key_target(cx), KeyTarget::Sheet);
        assert!(cx.update(|window, _| erc_focus.is_focused(window)));
        assert_eq!(sheet_paints(cx), paints_open, "UINV2: keyboard popover use");

        // 2. Pointer: open, move over every row and the footer: 0 sheet paints (UINV2).
        let pill = cx.debug_bounds("status-erc").unwrap().center();
        cx.simulate_click(pill, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(cx.update(|_, cx| bar.read(cx).is_open()), "a click opens");
        let paints_pointer = sheet_paints(cx);
        let rows = cx.update(|_, cx| bar.read(cx).issues().len());
        for row in 0..rows {
            let at = cx
                .debug_bounds(Box::leak(format!("erc-issue-{row}").into_boxed_str()))
                .unwrap()
                .center();
            cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
        }
        let footer = cx.debug_bounds("erc-open-diagnostics").unwrap().center();
        cx.simulate_mouse_move(footer, None, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(sheet_paints(cx), paints_pointer, "UINV2: pointer motion");

        // 3. An edit marks the rows pending; a part deleted since the check is never a jump
        //    target; the fresh check refreshes the rows with the popover still open.
        clear_selection(cx);
        cx.update(|_, cx| {
            doc_entity.update(cx, |doc, _| {
                doc.apply(omnia_doc::Command::Delete {
                    items: vec![omnia_doc::ItemId::Part(dup)],
                    with_wires: false,
                })
                .expect("deletes");
            });
            ws.update(cx, |ws, cx| ws.sync_erc_pending(cx));
        });
        cx.run_until_parked();
        assert!(cx.update(|_, cx| bar.read(cx).is_pending()));
        // The row was activated twice above, so its cycle is back at `first`.
        assert_eq!(
            cx.update(|_, cx| bar.read(cx).next_target(dup_row)),
            Some(first)
        );
        let row_at = cx
            .debug_bounds(Box::leak(format!("erc-issue-{dup_row}").into_boxed_str()))
            .unwrap()
            .center();
        // First activation: `first` (exists). Second: `dup` (deleted): no jump.
        cx.simulate_click(row_at, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(selected(cx, first));
        clear_selection(cx);
        cx.simulate_click(row_at, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(
            !selected(cx, dup) && !selected(cx, first),
            "never jump to a deleted part"
        );
        settle(cx);
        cx.update(|_, cx| {
            let bar = bar.read(cx);
            assert!(bar.is_open(), "the popover stays open as the rows refresh");
            assert!(!bar.is_pending());
            assert!(
                bar.issues()
                    .iter()
                    .all(|i| i.code != omnia_sim::ErcCode::Erc002),
                "the duplicate is gone"
            );
        });

        // 4. A tab switch to a clean sheet: the popover stays open and shows clear.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.new_document(window, cx).expect("new clean tab");
            });
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let bar = bar.read(cx);
            assert!(bar.is_open(), "kept open when the last issue clears");
            assert!(bar.issues().is_empty());
            assert_eq!(bar.summary().label().as_ref(), "ERC clear");
        });
        assert!(cx.debug_bounds("erc-empty-state").is_some());

        // 5. Open Diagnostics: closes the popover and shows Results → Diagnostics.
        let footer = cx.debug_bounds("erc-open-diagnostics").unwrap().center();
        cx.simulate_click(footer, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = ws.read(cx);
            assert!(!bar.read(cx).is_open());
            assert!(
                ws.command_state().unwrap().read(cx).results,
                "Results dock open"
            );
            assert_eq!(
                ws.results_panel().unwrap().read(cx).active_tab(),
                ResultsTab::Diagnostics
            );
        });
        assert_eq!(key_target(cx), KeyTarget::Sheet);

        // 6. The UK1 minimum window: the popover stays inside it.
        cx.simulate_resize(size(px(960.0), px(600.0)));
        cx.run_until_parked();
        let pill = cx.debug_bounds("status-erc").unwrap().center();
        cx.simulate_click(pill, gpui::Modifiers::none());
        cx.run_until_parked();
        let panel = cx.debug_bounds("erc-popover").expect("popover drawn");
        assert!(
            panel.left() >= px(0.0) && panel.right() <= px(960.0),
            "{panel:?}"
        );
        assert!(
            panel.top() >= px(0.0) && panel.bottom() <= px(600.0),
            "{panel:?}"
        );
    }

    /// S3.1: simulated toolbar clicks drive Run -> Pause -> Resume -> Stop, update
    /// the live sim-time pill, click-to-jump on `ErcBar` selects the offending part,
    /// and none of it repaints the static `SheetView` (`UB3`, `UQ14`, `SD8`, `SQ7`).
    #[gpui::test]
    fn s3_1_toolbar_lifecycle_erc_jump_and_ub3(cx: &mut TestAppContext) {
        use crate::actions::SimState as UiSimState;
        use crate::sim::{ErcSummary, SimPhase};
        use omnia_sim::{
            Analysis, CircuitIr, EngineKind, ProbeSpec, SampleRingProducer, SimEngine, SimError,
            SimResult, SimRunHandle, SimState as EngineState,
        };
        use std::sync::{
            Arc,
            atomic::{AtomicBool, AtomicU64, Ordering},
        };

        struct StepInner {
            paused: AtomicBool,
            cancelled: AtomicBool,
            time_ms: AtomicU64,
        }
        struct StepHandle {
            inner: Arc<StepInner>,
            ir: Arc<CircuitIr>,
        }
        impl SimRunHandle for StepHandle {
            fn state(&self) -> EngineState {
                let sim_time_s = self.inner.time_ms.load(Ordering::SeqCst) as f64 / 1_000.0;
                if self.inner.paused.load(Ordering::SeqCst) {
                    EngineState::Paused { sim_time_s }
                } else {
                    EngineState::Running {
                        sim_time_s,
                        progress: None,
                    }
                }
            }
            fn pause(&self) -> Result<(), SimError> {
                self.inner.paused.store(true, Ordering::SeqCst);
                Ok(())
            }
            fn resume(&self) -> Result<(), SimError> {
                self.inner.paused.store(false, Ordering::SeqCst);
                Ok(())
            }
            fn cancel(&self) {
                self.inner.cancelled.store(true, Ordering::SeqCst);
            }
            fn wait(self: Box<Self>) -> Result<SimResult, SimError> {
                Ok(SimResult::new(&self.ir))
            }
        }
        struct StepEngine {
            inner: Arc<StepInner>,
        }
        impl SimEngine for StepEngine {
            fn kind(&self) -> EngineKind {
                EngineKind::RisC
            }
            fn start(
                &self,
                ir: Arc<CircuitIr>,
                _analysis: Analysis,
                _probes: Vec<ProbeSpec>,
                _rings: Vec<SampleRingProducer>,
            ) -> Result<Box<dyn SimRunHandle>, SimError> {
                self.inner.paused.store(false, Ordering::SeqCst);
                self.inner.cancelled.store(false, Ordering::SeqCst);
                Ok(Box::new(StepHandle {
                    inner: self.inner.clone(),
                    ir,
                }))
            }
        }

        let inner = Arc::new(StepInner {
            paused: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            time_ms: AtomicU64::new(12),
        });
        let (ws, cx) = open_with_workspace(cx, |cx| Workspace::new(None).with_sheet(cx));
        cx.run_until_parked();
        let factory_inner = inner.clone();
        cx.update(|_, cx| {
            let controller = ws.read(cx).sim_controller().unwrap().clone();
            controller.update(cx, |c, _| {
                c.set_factory(Arc::new(move |_| {
                    Box::new(StepEngine {
                        inner: factory_inner.clone(),
                    }) as Box<dyn SimEngine>
                }));
            });
        });

        let overlay = cx.update(|_, cx| {
            ws.read(cx)
                .canvas()
                .unwrap()
                .read(cx)
                .overlay()
                .unwrap()
                .clone()
        });
        let sheet_paints =
            |cx: &mut VisualTestContext| cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));

        // 1. Place two resistors with a duplicate designator ("R1", ERC002 error) and
        //    verify debounced ERC + click-to-jump selects the offending part with 0 SheetView paints.
        let bad_part = cx.update(|_, cx| {
            let doc_entity = ws
                .read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone();
            let part = doc_entity.update(cx, |doc, _| {
                let catalog = omnia_parts::Catalog::builtin();
                let place_r1 = |doc: &mut Doc, at: Pt| {
                    let cmd = catalog
                        .place_command_with_value(
                            "omnia:resistor",
                            at,
                            omnia_doc::Orient::IDENTITY,
                            "R1".into(),
                            Some("10k"),
                        )
                        .expect("resistor places");
                    let change = doc.apply(cmd).expect("applies");
                    let [omnia_doc::ItemId::Part(part)] = change.added.as_slice() else {
                        panic!("one part");
                    };
                    *part
                };
                let first = place_r1(doc, Pt { x: 0, y: 0 });
                let _dup = place_r1(
                    doc,
                    Pt {
                        x: 20_320_000,
                        y: 0,
                    },
                );
                first
            });
            let controller = ws.read(cx).sim_controller().unwrap().clone();
            controller.update(cx, |c, cx| c.note_live_doc(&doc_entity, cx));
            part
        });
        // Advance past SK9 (150 ms) debounce.
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(matches!(
                ws.read(cx).erc_bar().unwrap().read(cx).summary(),
                ErcSummary::Fresh { errors, .. } if *errors >= 1
            ));
        });
        let paints_before_erc_click = sheet_paints(cx);
        // U6.2: the indicator opens the issues popover; the duplicate-designator row jumps.
        let erc_center = cx.debug_bounds("status-erc").unwrap().center();
        cx.simulate_click(erc_center, gpui::Modifiers::none());
        cx.run_until_parked();
        let row = cx.update(|_, cx| {
            let bar = ws.read(cx).erc_bar().unwrap().read(cx);
            assert!(
                bar.is_open(),
                "clicking status-erc opens the issues popover"
            );
            bar.issues()
                .iter()
                .position(|issue| issue.parts.contains(&bad_part))
                .expect("a row names the duplicate")
        });
        let row_center = cx
            .debug_bounds(Box::leak(format!("erc-issue-{row}").into_boxed_str()))
            .expect("issue row drawn")
            .center();
        cx.simulate_click(row_center, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(
                overlay
                    .read(cx)
                    .selection()
                    .contains(&omnia_doc::ItemId::Part(bad_part)),
                "activating the issue row must jump to / select the attributed part"
            );
        });
        assert_eq!(
            sheet_paints(cx),
            paints_before_erc_click,
            "UB3/UQ14: clicking status-erc must not repaint SheetView"
        );
        // A press outside closes the popover and does nothing else (UQ14).
        let outside = cx.debug_bounds("status-message").unwrap().center();
        cx.simulate_click(outside, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| assert!(!ws.read(cx).erc_bar().unwrap().read(cx).is_open()));

        // 2. Replace with a clean empty doc (no ERC errors), then drive Run -> Pause ->
        //    Resume -> Stop through real toolbar clicks with 0 SheetView paints.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.new_document(window, cx).expect("new clean tab");
            });
        });
        cx.run_until_parked();
        let overlay = cx.update(|_, cx| {
            ws.read(cx)
                .canvas()
                .unwrap()
                .read(cx)
                .overlay()
                .unwrap()
                .clone()
        });
        let sheet_paints =
            |cx: &mut VisualTestContext| cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        let paints_before = sheet_paints(cx);

        let run_center = cx.debug_bounds("toolbar-simulate.run").unwrap().center();
        let pause_center = cx.debug_bounds("toolbar-simulate.pause").unwrap().center();
        let stop_center = cx.debug_bounds("toolbar-simulate.stop").unwrap().center();

        // Run
        cx.simulate_click(run_center, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(150));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let state = *ws.read(cx).command_state().unwrap().read(cx);
            assert_eq!(state.sim, UiSimState::Running);
            assert_eq!(state.sim_time_ms, Some(12));
        });

        // Live sim-time pill update while running
        inner.time_ms.store(45, Ordering::SeqCst);
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(150));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                ws.read(cx).command_state().unwrap().read(cx).sim_time_ms,
                Some(45)
            );
        });

        // Pause
        cx.simulate_click(pause_center, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                ws.read(cx).command_state().unwrap().read(cx).sim,
                UiSimState::Paused
            );
        });

        // Resume (via Run button while paused)
        cx.simulate_click(run_center, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                ws.read(cx).command_state().unwrap().read(cx).sim,
                UiSimState::Running
            );
        });

        // Stop
        cx.simulate_click(stop_center, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(inner.cancelled.load(Ordering::SeqCst));
        cx.update(|_, cx| {
            let state = *ws.read(cx).command_state().unwrap().read(cx);
            assert_eq!(state.sim, UiSimState::Idle);
            assert_eq!(state.sim_time_ms, None);
            assert_eq!(
                ws.read(cx).sim_controller().unwrap().read(cx).phase(),
                &SimPhase::Idle
            );
        });

        // UB3: 0 SheetView paints across the entire Run -> sim-time -> Pause -> Resume -> Stop sequence.
        assert_eq!(
            sheet_paints(cx),
            paints_before,
            "UB3: 0 SheetView paints on toolbar/sim-time updates"
        );
    }

    /// S3.5: mounting `ResultsPanel` in `dock-results`, plotting real `RIS-C` results,
    /// switching tabs, clicking an ERC diagnostic row to jump to the part, exporting CSV,
    /// and verifying `UB3` (`0` `SheetView` paints across all `ResultsPanel` updates).
    #[gpui::test]
    fn s3_5_results_dock_live_run_erc_jump_csv_and_ub3(cx: &mut TestAppContext) {
        use crate::sim::{PlotKind, ResultsTab};

        let (ws, cx) = open_with_workspace(cx, |cx| Workspace::new(None).with_sheet(cx));
        cx.run_until_parked();

        // Open Results dock via Ctrl+3 (or ToggleResults) and switch to mouse modality.
        keys(cx, "ctrl-3");
        cx.run_until_parked();
        assert!(cx.debug_bounds("dock-results").is_some());
        assert!(cx.debug_bounds("results-panel-root").is_some());

        // Wire a real RC circuit (V1 -> R1 -> C1 -> ground) and run real RIS-C Transient.
        cx.update(|_, cx| {
            let doc_entity = ws
                .read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone();
            doc_entity.update(cx, |doc, _| {
                use omnia_doc::{Command, Orient, Pt, Wire};
                let catalog = omnia_parts::Catalog::builtin();
                let place = |doc: &mut Doc,
                             source: &str,
                             at: Pt,
                             des: &str,
                             value: Option<&str>| {
                    let cmd = catalog
                        .place_command_with_value(source, at, Orient::IDENTITY, des.into(), value)
                        .expect("part places");
                    let change = doc.apply(cmd).expect("part applies");
                    let [omnia_doc::ItemId::Part(part)] = change.added.as_slice() else {
                        panic!("one part");
                    };
                    *part
                };
                let v = place(doc, "omnia:vsource-dc", Pt { x: 0, y: 0 }, "V1", Some("5"));
                let r = place(
                    doc,
                    "omnia:resistor",
                    Pt {
                        x: 20_320_000,
                        y: -10_160_000,
                    },
                    "R1",
                    Some("10k"),
                );
                let g = place(
                    doc,
                    "omnia:ground",
                    Pt {
                        x: 20_320_000,
                        y: 20_320_000,
                    },
                    "",
                    None,
                );
                let vp: Vec<Pt> = doc.pins(v).unwrap().to_vec();
                let rp: Vec<Pt> = doc.pins(r).unwrap().to_vec();
                let gp: Vec<Pt> = doc.pins(g).unwrap().to_vec();
                let mut add_path = |pts: &[Pt]| {
                    let segs: Vec<Wire> = pts
                        .windows(2)
                        .filter(|w| w[0] != w[1])
                        .map(|w| Wire { a: w[0], b: w[1] })
                        .collect();
                    doc.apply(Command::AddWires(segs)).unwrap();
                };
                add_path(&[
                    vp[0],
                    Pt {
                        x: vp[0].x,
                        y: rp[0].y,
                    },
                    rp[0],
                ]);
                let right_x = rp[1].x + 5_080_000;
                add_path(&[
                    rp[1],
                    Pt {
                        x: right_x,
                        y: rp[1].y,
                    },
                    Pt {
                        x: right_x,
                        y: gp[0].y,
                    },
                    gp[0],
                ]);
                add_path(&[
                    vp[1],
                    Pt {
                        x: vp[1].x,
                        y: gp[0].y,
                    },
                    gp[0],
                ]);
                doc.apply(Command::AddLabel(omnia_doc::Label {
                    at: vp[0],
                    text: "VIN".into(),
                }))
                .unwrap();
            });
            let ctrl = ws.read(cx).sim_controller().unwrap().clone();
            ctrl.update(cx, |c, cx| {
                c.select_engine(crate::actions::EngineChoice::RiscPreview, cx);
                c.select_analysis(crate::actions::AnalysisChoice::DcOp, cx);
            });
        });
        cx.run_until_parked();

        // Prime mouse modality by clicking the Run button, then measure SheetView paints
        // across result completion, tab switches, legend toggles, and CSV export.
        let overlay = cx.update(|_, cx| {
            ws.read(cx)
                .canvas()
                .unwrap()
                .read(cx)
                .overlay()
                .unwrap()
                .clone()
        });
        let sheet_paints =
            |cx: &mut VisualTestContext| cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));

        let run_center = cx.debug_bounds("toolbar-simulate.run").unwrap().center();
        cx.simulate_click(run_center, gpui::Modifiers::none());
        cx.run_until_parked();
        for _ in 0..40 {
            let done = cx.update(|_, cx| {
                let ctrl = ws.read(cx).sim_controller().unwrap().read(cx);
                assert!(
                    !matches!(ctrl.phase(), crate::sim::SimPhase::Failed(_)),
                    "simulation failed unexpectedly: {:?}",
                    ctrl.phase()
                );
                ctrl.last_result().is_some()
            });
            if done {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(100));
            cx.run_until_parked();
        }

        let paints_after_run = sheet_paints(cx);

        cx.update(|_, cx| {
            let panel = ws.read(cx).results_panel().unwrap().read(cx);
            assert_eq!(
                panel.plot_model().map(|m| m.kind),
                Some(PlotKind::OperatingPoint)
            );
            assert_eq!(panel.measurements().len(), 1);
            assert_eq!(panel.measurements()[0].signal, "V(VIN)");
            let csv = panel.export_csv().unwrap();
            assert_eq!(csv, "signal,value\nV(VIN),5\n");
        });

        // Switch to OP & Measures tab, then back to Plot, then Diagnostics: 0 SheetView paints.
        let op_tab = cx.debug_bounds("results-tab-op").unwrap().center();
        cx.simulate_click(op_tab, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                ws.read(cx).results_panel().unwrap().read(cx).active_tab(),
                ResultsTab::OperatingPoint
            );
        });
        assert!(cx.debug_bounds("results-measurements-table").is_some());

        // Export CSV via button -> cancels prompt cleanly.
        let csv_btn = cx.debug_bounds("results-export-csv").unwrap().center();
        cx.simulate_click(csv_btn, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(cx.did_prompt_for_new_path());
        cx.simulate_new_path_selection(|_| None);
        cx.run_until_parked();

        assert_eq!(
            sheet_paints(cx),
            paints_after_run,
            "UB3: ResultsPanel updates and tab clicks must trigger 0 SheetView paints"
        );

        // Add an unmodelled/duplicate-designator part to trigger ERC diagnostics + stale badge,
        // then click the diagnostic row in ResultsPanel to select it on the sheet.
        let bad_part = cx.update(|_, cx| {
            let doc_entity = ws
                .read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone();
            let part = doc_entity.update(cx, |doc, _| {
                let catalog = omnia_parts::Catalog::builtin();
                let cmd = catalog
                    .place_command_with_value(
                        "omnia:resistor",
                        omnia_doc::Pt {
                            x: -20_320_000,
                            y: 0,
                        },
                        omnia_doc::Orient::IDENTITY,
                        "R1".into(),
                        Some("1k"),
                    )
                    .unwrap();
                let change = doc.apply(cmd).unwrap();
                let [omnia_doc::ItemId::Part(p)] = change.added.as_slice() else {
                    panic!("one part");
                };
                *p
            });
            let ctrl = ws.read(cx).sim_controller().unwrap().clone();
            ctrl.update(cx, |c, cx| c.note_live_doc(&doc_entity, cx));
            part
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(200));
        cx.run_until_parked();

        let expected_part = cx.update(|_, cx| {
            let panel = ws.read(cx).results_panel().unwrap().read(cx);
            assert!(panel.is_stale(), "schematic edit marks results stale");
            assert!(!panel.diagnostics().is_empty());
            let _ = bad_part;
            panel.diagnostics()[0].parts[0]
        });

        let paints_before_diag_click = sheet_paints(cx);
        let diag_tab = cx.debug_bounds("results-tab-diagnostics").unwrap().center();
        cx.simulate_click(diag_tab, gpui::Modifiers::none());
        cx.run_until_parked();
        let diag_row = cx.debug_bounds("results-diag-row-0").unwrap().center();
        cx.simulate_click(diag_row, gpui::Modifiers::none());
        cx.run_until_parked();

        cx.update(|_, cx| {
            assert!(
                overlay
                    .read(cx)
                    .selection()
                    .contains(&omnia_doc::ItemId::Part(expected_part)),
                "clicking a diagnostic row in ResultsPanel selects the offending part"
            );
        });
        assert_eq!(
            sheet_paints(cx),
            paints_before_diag_click,
            "UB3: clicking a diagnostic row in ResultsPanel must not repaint SheetView"
        );
    }
}
