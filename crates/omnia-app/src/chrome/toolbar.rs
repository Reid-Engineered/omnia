//! The two stacked workspace toolbars (UK16, UD23, UD3, UD19, UINV5, UINV17).
//!
//! Row 1 holds file, edit, zoom and the panel toggles, then, right-aligned, the analysis
//! picker, the run controls and the simulation-time pill. Row 2 holds the place strip, "In use"
//! and Create component, then Select, Wire, Ground and Probe, then Rotate and Mirror.
//!
//! Every button except the place strip's is generated from the single action registry
//! ([`crate::actions::ACTIONS`]) through [`crate::actions::toolbar_actions`]; no label, icon or
//! shortcut is written here for a registered action. The place strip and the "In use" picker
//! are the [`PartPicker`] view (U4.2), embedded with `.cached(..)` so its popovers and its part
//! count never re-render the toolbar. The analysis picker, Run, Pause, Stop and the
//! simulation-time pill render the UD19 unavailable state while `CommandState::sim` is
//! [`SimState::Unavailable`].
//!
//! The toolbar is its own view, embedded with `.cached(..)` by its parent (U1.7). It observes
//! the per-window [`CommandState`] entity and notifies itself only when a value it shows
//! changes: the `enabled` / `checked` result of every registry toolbar action, the analysis
//! picker's enabled state, the simulation state behind the time pill and the active canvas tool
//! ([`Toolbar::set_tool`]). Flipping a `CommandState` field the toolbar does not show
//! (`tab_count`, `theme`, `canvas_edits.delete`, ...) never re-renders it.
//!
//! The analysis picker never moves GPUI focus (UQ14, U1.5): its trigger suppresses mouse-down
//! focus, its open popover becomes the window's key target (`KeyTarget::Popover`), so Esc
//! closes it wherever focus is, and a click outside it that lands outside the trigger is
//! consumed, so the sheet below never takes focus from that press.
//!
//! Nothing folds (UD23): both rows fit the smallest supported layout, 948 px wide, with every
//! control drawn (UINV17).

use super::tab_order;
use crate::actions::{
    AcSweepAnalysis, ActionSpec, AnalysisChoice, CommandState, CycleSimEngine, DcOpAnalysis,
    DcSweepAnalysis, SimState, ToolbarGroup, TransientAnalysis, action_spec, toolbar_actions,
};
use crate::key_target::{KeyTarget, KeyTargetRouter, Nav, PopoverId};
use crate::keymap;
use crate::parts::PartPicker;
use crate::parts::picker::{
    PART_PICKER_HEIGHT, PART_PICKER_WIDTH, PICKER_POPOVER_RADIUS, PICKER_ROW_HEIGHT,
};
use crate::theme::{self, ThemeObserver};
use crate::widgets::button::{self, ICON_BUTTON_SIZE, no_pointer_focus};
use crate::widgets::icon::DEFAULT_ICON_SIZE;
use crate::widgets::tooltip::TOOLTIP_DELAY;
use crate::widgets::{Icon, Popover, PopoverCloseEvent, PopoverCloseReason, TextButton, Tooltip};
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Div, ElementId, Entity, FocusHandle, FontWeight,
    IntoElement, KeyDownEvent, MouseButton, OperatingSystem, Pixels, Render, RenderOnce, Role,
    SharedString, Size, Stateful, StyleRefinement, Subscription, Toggled, WeakEntity, Window,
    canvas, div, point, prelude::*, px,
};
use omnia_symbols::SymbolLibrary;
use omnia_theme::Theme;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

/// Height of row 1 (UK16).
pub const TOOLBAR_ROW_1_HEIGHT: f32 = 36.0;
/// Height of row 2, with its 1 px `rule` on top (UK16).
pub const TOOLBAR_ROW_2_HEIGHT: f32 = 37.0;
/// Height of both rows (UK16: 73).
pub const TOOLBAR_HEIGHT: f32 = TOOLBAR_ROW_1_HEIGHT + TOOLBAR_ROW_2_HEIGHT;
/// Space around the pickers, the run controls and the time pill (UK16 mockup).
pub const TOOLBAR_GROUP_GAP: f32 = 8.0;
/// Size of the hairline between two groups (UK16: 1x20).
pub const DIVIDER_WIDTH: f32 = 1.0;
/// Height of the hairline between two groups (UK16: 1x20).
pub const DIVIDER_HEIGHT: f32 = 20.0;
/// Space on each side of a group hairline (UK16).
pub const DIVIDER_MARGIN: f32 = 7.0;
/// Opacity of a group hairline, drawn in `text/muted` (UK16).
pub const DIVIDER_OPACITY: f32 = 0.45;
/// Placement-strip icon size (UK16, U6.1 concept B); every other toolbar icon is 18.
pub const PLACE_ICON_SIZE: f32 = 22.0;
/// Width of a placement-strip button (UK16: 32x30).
pub const PLACE_BUTTON_WIDTH: f32 = 32.0;
/// How much narrower a button's drawn fill is than its click area (UK16: 26 of 30). Buttons of
/// a group touch, so neighbouring fills are this far apart (UINV20).
pub const BUTTON_FILL_INSET_X: f32 = 4.0;
/// How much shorter a button's drawn fill is than its click area (UK16: 28 of 30).
pub const BUTTON_FILL_INSET_Y: f32 = 2.0;
/// "In use" picker width (UK3, kept by UK16).
pub const IN_USE_PICKER_WIDTH: f32 = 116.0;
/// Space between "In use" and Create component (UK16 mockup).
pub const COMPONENT_GAP: f32 = 4.0;
/// Analysis picker width (UK3, kept by UK16).
pub const ANALYSIS_PICKER_WIDTH: f32 = 118.0;
/// Width of the analysis dropdown, wider than its trigger like the part dropdowns (concept E).
pub const ANALYSIS_POPOVER_WIDTH: f32 = 224.0;
/// Run button size (UK3, kept by UK16: 60x28).
pub const RUN_BUTTON_WIDTH: f32 = 60.0;
/// Run button height (UK3, kept by UK16: 60x28).
pub const RUN_BUTTON_HEIGHT: f32 = 28.0;
/// Space between Run and Pause (UK16 mockup).
pub const RUN_BUTTON_GAP: f32 = 4.0;
/// Run-controls width: Run, its gap, Pause and Stop.
pub const RUN_CONTROLS_WIDTH: f32 = RUN_BUTTON_WIDTH + RUN_BUTTON_GAP + 2.0 * ICON_BUTTON_SIZE;
/// Simulation-time pill size (UK3, kept by UK16: 74x24, radius 12).
pub const TIME_PILL_WIDTH: f32 = 74.0;
/// Simulation-time pill height (UK3: 74x24, radius 12).
pub const TIME_PILL_HEIGHT: f32 = 24.0;
/// Simulation-time pill corner radius (UK3: 74x24, radius 12).
pub const TIME_PILL_RADIUS: f32 = 12.0;
/// Height of the analysis and "In use" pickers (UK16).
pub const PICKER_HEIGHT: f32 = 28.0;
/// Corner radius of the pickers and of a button's fill (UK16 mockup).
pub const PICKER_RADIUS: f32 = 7.0;
/// Toolbar inset from the window's left and right edges (UK16).
pub const TOOLBAR_PADDING_X: f32 = 10.0;

/// Height and least width of the Agent toggle's badge (UK18).
pub const BADGE_HEIGHT: f32 = 14.0;
/// Width of the panel-coloured ring that lifts the badge off the icon (chosen: the mockup's).
const BADGE_RING: f32 = 1.5;
/// Counts above this show as "9+", so the badge stays over its own button (UINV17).
const BADGE_MAX: usize = 9;

/// The Agent toggle's label, which reads out what its badge shows (UD25).
fn agent_toggle_label(waiting: usize) -> SharedString {
    match waiting {
        0 => "Agent".into(),
        1 => "Agent, 1 request waiting".into(),
        n => format!("Agent, {n} requests waiting").into(),
    }
}

/// Tooltip for every simulation control while simulation is unavailable (UD19).
pub const SIM_UNAVAILABLE_TOOLTIP: &str = "Simulation is not available in this build";
/// Text of the simulation-time pill while no simulation time exists (UD19).
pub const SIM_TIME_PLACEHOLDER: &str = "—";

/// Formats the toolbar pill's sim time (S3.1): milliseconds below a second.
pub fn format_sim_time(sim_time_ms: Option<u64>) -> String {
    match sim_time_ms {
        None => SIM_TIME_PLACEHOLDER.to_owned(),
        Some(ms) if ms < 1_000 => format!("{ms} ms"),
        Some(ms) => format!("{:.2} s", ms as f64 / 1_000.0),
    }
}

/// One place-strip category button (mockup order, `design/build-omnia.mjs`).
///
/// The placement glyphs are concept B (U6.1, `docs/omnia-5-review.md` item 6), drawn at
/// [`PLACE_ICON_SIZE`]. Each button opens its category's popover in [`PartPicker`] (U4.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaceCategory {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
}

/// The twelve place-strip categories in mockup order (UK16, U4.2, Study A `Place parts`).
pub const PLACE_CATEGORIES: [PlaceCategory; 12] = [
    PlaceCategory {
        id: "sources",
        label: "Sources",
        icon: crate::assets::UI_PLACE_SOURCES,
    },
    PlaceCategory {
        id: "basic",
        label: "Basic",
        icon: crate::assets::UI_PLACE_BASIC,
    },
    PlaceCategory {
        id: "diodes",
        label: "Diodes",
        icon: crate::assets::UI_PLACE_DIODES,
    },
    PlaceCategory {
        id: "transistors",
        label: "Transistors",
        icon: crate::assets::UI_PLACE_TRANSISTORS,
    },
    PlaceCategory {
        id: "analog",
        label: "Analog",
        icon: crate::assets::UI_PLACE_ANALOG,
    },
    PlaceCategory {
        id: "logic",
        label: "Logic",
        icon: crate::assets::UI_PLACE_LOGIC,
    },
    PlaceCategory {
        id: "mcu",
        label: "Microcontrollers",
        icon: crate::assets::UI_PLACE_MCU,
    },
    PlaceCategory {
        id: "indicators",
        label: "Indicators",
        icon: crate::assets::UI_PLACE_INDICATORS,
    },
    PlaceCategory {
        id: "power",
        label: "Power",
        icon: crate::assets::UI_PLACE_POWER,
    },
    PlaceCategory {
        id: "misc",
        label: "Miscellaneous",
        icon: crate::assets::UI_PLACE_MISC,
    },
    PlaceCategory {
        id: "electromech",
        label: "Electromechanical",
        icon: crate::assets::UI_PLACE_ELECTROMECH,
    },
    PlaceCategory {
        id: "switches",
        label: "Switches",
        icon: crate::assets::UI_PLACE_SWITCHES,
    },
];

/// The analysis picker's key target while its popover is open (UQ14).
pub const ANALYSIS_POPOVER: PopoverId = PopoverId("analysis-picker");

/// Which popover the toolbar itself owns is open, if any (UD4). The part dropdowns belong to
/// [`PartPicker`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarPicker {
    Analysis,
}

impl ToolbarPicker {
    const fn popover_id(self) -> PopoverId {
        match self {
            Self::Analysis => ANALYSIS_POPOVER,
        }
    }
}

/// The canvas tool a row 2 button shows as active (UD23).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarTool {
    Select,
    Wire,
    NetLabel,
    GlobalLabel,
}

impl ToolbarTool {
    /// The tool the registry action `id` switches to, if its button shows one.
    fn of_action(id: &str) -> Option<Self> {
        match id {
            "place.select" => Some(Self::Select),
            "place.wire" => Some(Self::Wire),
            "place.net_label" => Some(Self::NetLabel),
            "place.global_label" => Some(Self::GlobalLabel),
            _ => None,
        }
    }
}

/// Fills its parent with an element built for the size it is laid out at, in the same frame.
/// Chrome that gives way as it narrows (UD12) decides from its own width, not the window's,
/// so it never draws one frame at the wrong step.
pub(crate) fn fit_to_size(
    build: impl FnOnce(Size<Pixels>, &mut Window, &mut App) -> AnyElement + 'static,
) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            let mut element = build(bounds.size, window, cx);
            element.layout_as_root(bounds.size.into(), window, cx);
            element.prepaint_at(bounds.origin, window, cx);
            element
        },
        |_, mut element, window, cx| element.paint(window, cx),
    )
    .size_full()
}

/// The values the toolbar actually shows, projected from [`CommandState`].
///
/// The toolbar re-renders exactly when this projection changes.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ShownState {
    /// `(enabled, checked)` per registry toolbar action, in registry order.
    buttons: Vec<(bool, bool)>,
    /// Whether the analysis picker entry (`simulate.transient`) is enabled.
    analysis_enabled: bool,
    /// Whether the engine switcher (`simulate.engine`) is enabled.
    engine_enabled: bool,
    /// Whether simulation is unavailable, greying the analysis picker (UD19).
    sim_unavailable: bool,
    /// Analysis label in the picker trigger (S3.1).
    analysis: AnalysisChoice,
    /// Engine label in the switcher (S3.1).
    engine: crate::actions::EngineChoice,
    /// Live sim time for the pill, in milliseconds (S3.1).
    sim_time_ms: Option<u64>,
    /// Requests waiting, on the Agent toggle's badge (UD25).
    agent_waiting: usize,
}

impl ShownState {
    fn from_state(state: &CommandState) -> Self {
        let buttons = ToolbarGroup::ALL
            .iter()
            .flat_map(|group| toolbar_actions(*group))
            .map(|spec| ((spec.enabled)(state), (spec.checked)(state)))
            .collect();
        Self {
            buttons,
            analysis_enabled: action_spec("simulate.transient")
                .is_some_and(|spec| (spec.enabled)(state)),
            engine_enabled: action_spec("simulate.engine")
                .is_some_and(|spec| (spec.enabled)(state)),
            sim_unavailable: state.sim == SimState::Unavailable,
            analysis: state.analysis,
            engine: state.engine,
            sim_time_ms: state.sim_time_ms,
            agent_waiting: state.agent_waiting,
        }
    }
}

/// The workspace toolbar view (UK16). Embed with `.cached(..)` (UD4).
pub struct Toolbar {
    state: Entity<CommandState>,
    shown: ShownState,
    /// The canvas tool drawn as active (UD23); `None` while another tool is on.
    tool: Option<ToolbarTool>,
    picker: Entity<PartPicker>,
    open_picker: Option<ToolbarPicker>,
    /// Set when a popover closed on this very press (click-outside fires on
    /// mouse-down before the trigger's own handler); the trigger press that
    /// closed it must not reopen it. Cleared on the next executor tick.
    suppress_press: Option<ToolbarPicker>,
    action_focus: HashMap<&'static str, FocusHandle>,
    analysis_focus: FocusHandle,
    /// The keyboard-highlighted row of the analysis popover: the [`AnalysisChoice::ALL`] rows
    /// first, then the two engine rows. `None` until an arrow key or Tab moves it, so a
    /// freshly opened list shows only hover and checks and Enter chooses nothing.
    analysis_highlight: Option<usize>,
    /// The analysis-popover row pressed with the mouse; it is chosen on release over the same
    /// row (UG16).
    pressed_analysis_row: Option<usize>,
    /// The window's key-target router while a popover is open.
    router: Option<WeakEntity<KeyTargetRouter>>,
    /// The analysis trigger's bounds, recorded at prepaint (click-outside on it is a press).
    analysis_bounds: Rc<Cell<Bounds<Pixels>>>,
    renders: u64,
    _state_subscription: Subscription,
    theme_observer: ThemeObserver,
}

impl Toolbar {
    /// Creates the toolbar observing `state`, the per-window command state.
    pub fn new(state: Entity<CommandState>, cx: &mut Context<Self>) -> Self {
        let shown = ShownState::from_state(state.read(cx));
        let subscription = cx.observe(&state, |this, entity, cx| {
            let next = ShownState::from_state(entity.read(cx));
            if next != this.shown {
                this.shown = next;
                cx.notify();
            }
        });
        let picker = cx.new(|cx| PartPicker::new(state.clone(), SymbolLibrary::builtin(), cx));
        let mut action_focus = HashMap::new();
        for group in ToolbarGroup::ALL {
            let base = group_tab_base(group);
            for (index, spec) in toolbar_actions(group).into_iter().enumerate() {
                action_focus.insert(
                    spec.id,
                    cx.focus_handle()
                        .tab_index(base + index as isize)
                        .tab_stop(true),
                );
            }
        }
        Self {
            theme_observer: ThemeObserver::default(),
            state,
            shown,
            tool: Some(ToolbarTool::Select),
            picker,
            open_picker: None,
            suppress_press: None,
            action_focus,
            analysis_focus: cx
                .focus_handle()
                .tab_index(tab_order::TOOLBAR_ANALYSIS)
                .tab_stop(true),
            analysis_highlight: None,
            pressed_analysis_row: None,
            router: None,
            analysis_bounds: Rc::new(Cell::new(Bounds::default())),
            renders: 0,
            _state_subscription: subscription,
        }
    }

    /// The tool drawn as active; notifies only on a change.
    pub fn set_tool(&mut self, tool: Option<ToolbarTool>, cx: &mut Context<Self>) {
        if self.tool != tool {
            self.tool = tool;
            cx.notify();
        }
    }

    /// The tool drawn as active.
    pub fn tool(&self) -> Option<ToolbarTool> {
        self.tool
    }

    /// Focus handle of the toolbar control for registry action `id`, if present (`UINV12`).
    pub fn action_focus(&self, id: &str) -> Option<&FocusHandle> {
        self.action_focus.get(id)
    }

    /// Focus handle of the analysis picker trigger (`UINV12`).
    pub fn analysis_focus(&self) -> &FocusHandle {
        &self.analysis_focus
    }

    /// The command-state entity this toolbar observes.
    pub fn command_state(&self) -> &Entity<CommandState> {
        &self.state
    }

    /// The place strip and "In use" picker view (U4.2).
    pub fn picker(&self) -> &Entity<PartPicker> {
        &self.picker
    }

    /// Which picker popover is open, if any.
    pub fn open_picker(&self) -> Option<ToolbarPicker> {
        self.open_picker
    }

    /// Opens `popover` (closing any other toolbar popover) or closes it if it is the open one
    /// (UD19, UD4). The open popover becomes the key target; GPUI focus does not move
    /// (UQ14).
    fn toggle(&mut self, popover: ToolbarPicker, window: &mut Window, cx: &mut Context<Self>) {
        let was_open = self.open_picker;
        if was_open.is_some() {
            self.dismiss_popover(cx);
        }
        if was_open == Some(popover) {
            return;
        }
        self.open_picker = Some(popover);
        if let Some(router) = KeyTargetRouter::for_window(window, cx) {
            let toolbar = cx.weak_entity();
            router.update(cx, |router, _| {
                router.open(
                    KeyTarget::Popover(popover.popover_id()),
                    toolbar.clone(),
                    Rc::new(move |nav, window, cx| {
                        let _ = toolbar.update(cx, |toolbar, cx| toolbar.nav(nav, window, cx));
                    }),
                )
            });
            self.router = Some(router.downgrade());
        }
        cx.notify();
    }

    /// Closes any open toolbar or part-picker popovers and restores the key target.
    pub fn close_popovers(&mut self, cx: &mut Context<Self>) {
        if self.open_picker.is_some() {
            self.dismiss_popover(cx);
        }
        self.picker
            .update(cx, |picker, cx| picker.close_popover(cx));
    }

    /// Closes the open popover and returns the key target to where it was.
    fn dismiss_popover(&mut self, cx: &mut Context<Self>) {
        let Some(popover) = self.open_picker.take() else {
            return;
        };
        self.analysis_highlight = None;
        self.pressed_analysis_row = None;
        if let Some(router) = self.router.take().and_then(|router| router.upgrade()) {
            router.update(cx, |router, _| {
                router.close(KeyTarget::Popover(popover.popover_id()))
            });
        }
        cx.notify();
    }

    /// A mouse press on a popover trigger: toggles, unless this press already closed it.
    fn press(&mut self, popover: ToolbarPicker, window: &mut Window, cx: &mut Context<Self>) {
        if self.suppress_press.take() == Some(popover) {
            // This press closed the popover through click-outside; it must not reopen it.
            return;
        }
        self.toggle(popover, window, cx);
    }

    /// A popover's own request to close (Esc, or a press outside it).
    fn popover_closed(
        &mut self,
        popover: ToolbarPicker,
        reason: PopoverCloseReason,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open_picker != Some(popover) {
            return;
        }
        self.dismiss_popover(cx);
        if reason != PopoverCloseReason::ClickOutside {
            return;
        }
        if self
            .analysis_bounds
            .get()
            .contains(&window.mouse_position())
        {
            // A press on the trigger: it must not reopen.
            self.suppress_press = Some(popover);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::ZERO).await;
                let _ = this.update(cx, |this, _| this.suppress_press = None);
            })
            .detach();
        } else {
            // Consumed: the sheet must not take focus (UQ14).
            cx.stop_propagation();
        }
    }

    /// A navigation key while a toolbar popover is the key target (UD3, UQ14).
    fn nav(&mut self, nav: Nav, window: &mut Window, cx: &mut Context<Self>) {
        match self.open_picker {
            Some(ToolbarPicker::Analysis) => self.nav_analysis(nav, window, cx),
            None => {}
        }
    }

    fn nav_analysis(&mut self, nav: Nav, window: &mut Window, cx: &mut Context<Self>) {
        // Four analysis rows, then the two engine rows.
        let count = AnalysisChoice::ALL.len() + 2;
        match nav {
            Nav::Cancel => self.dismiss_popover(cx),
            Nav::Up | Nav::Prev => {
                self.analysis_highlight = Some(match self.analysis_highlight {
                    Some(row) => (row + count - 1) % count,
                    None => count - 1,
                });
                cx.notify();
            }
            Nav::Down | Nav::Next => {
                self.analysis_highlight = Some(match self.analysis_highlight {
                    Some(row) => (row + 1) % count,
                    None => 0,
                });
                cx.notify();
            }
            Nav::Confirm => {
                // Re-check `enabled` (UINV5) before dispatching.
                let Some(row) = self.analysis_highlight else {
                    return;
                };
                let state = *self.state.read(cx);
                if row < AnalysisChoice::ALL.len() {
                    if action_spec("simulate.transient").is_some_and(|spec| (spec.enabled)(&state))
                    {
                        self.choose_analysis(AnalysisChoice::ALL[row], window, cx);
                    }
                } else if action_spec("simulate.engine").is_some_and(|spec| (spec.enabled)(&state))
                {
                    if row == AnalysisChoice::ALL.len() {
                        self.choose_engine(crate::actions::EngineChoice::Ngspice, window, cx);
                    } else {
                        self.choose_engine(crate::actions::EngineChoice::RiscPreview, window, cx);
                    }
                }
            }
            Nav::Left | Nav::Right => {}
        }
    }

    /// Dispatches the registry action for `choice` and closes the picker (S3.1).
    fn choose_analysis(
        &mut self,
        choice: AnalysisChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let action: Box<dyn gpui::Action> = match choice {
            AnalysisChoice::Transient => Box::new(TransientAnalysis),
            AnalysisChoice::AcSweep => Box::new(AcSweepAnalysis),
            AnalysisChoice::DcSweep => Box::new(DcSweepAnalysis),
            AnalysisChoice::DcOp => Box::new(DcOpAnalysis),
        };
        window.dispatch_action(action, cx);
        self.dismiss_popover(cx);
    }

    /// Selects an engine (the switcher toggles between the two, `SD1`).
    fn choose_engine(
        &mut self,
        engine: crate::actions::EngineChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.read(cx).engine != engine {
            window.dispatch_action(Box::new(CycleSimEngine), cx);
        }
        self.dismiss_popover(cx);
    }

    /// How many times this view has rendered (tests check the shown-value rule).
    pub fn render_count(&self) -> u64 {
        self.renders
    }
}

fn current_os() -> OperatingSystem {
    match std::env::consts::OS {
        "linux" => OperatingSystem::Linux,
        "macos" => OperatingSystem::Mac,
        _ => OperatingSystem::Windows,
    }
}

/// Shortcut hint for a registry action, from its last binding (UD2, UD3).
fn shortcut_for(spec: &ActionSpec) -> Option<String> {
    spec.bindings.last().map(|binding| {
        keymap::format_keybinding(
            &spec.key_binding(binding.keys, binding.context),
            current_os(),
        )
    })
}

fn group_tab_base(group: ToolbarGroup) -> isize {
    match group {
        ToolbarGroup::File => tab_order::TOOLBAR_FILE,
        ToolbarGroup::Edit => tab_order::TOOLBAR_EDIT,
        ToolbarGroup::Zoom => tab_order::TOOLBAR_ZOOM,
        ToolbarGroup::Panels => tab_order::TOOLBAR_PANELS,
        ToolbarGroup::Sim => tab_order::TOOLBAR_SIM,
        ToolbarGroup::Component => tab_order::TOOLBAR_COMPONENT,
        ToolbarGroup::Draw => tab_order::TOOLBAR_DRAW,
        ToolbarGroup::Orient => tab_order::TOOLBAR_ORIENT,
    }
}

/// A toolbar control's element id and debug selector for registry action `id`.
pub fn action_selector(id: &str) -> String {
    format!("toolbar-{id}")
}

/// One icon button of either row (UK16). Its click area is 30 high and touches its neighbours';
/// its hover and active fill is drawn 4 narrower and 2 shorter, so neighbouring fills never look
/// joined (UINV20). The fill's selector is `<id>-fill`.
#[derive(IntoElement)]
pub(crate) struct ToolbarButton {
    id: SharedString,
    icon: SharedString,
    icon_size: f32,
    width: f32,
    strong: bool,
    label: SharedString,
    tooltip: (SharedString, Option<SharedString>),
    toggled: Option<bool>,
    expanded: Option<bool>,
    disabled: bool,
    badge: usize,
    focus: FocusHandle,
    on_click: Option<button::ClickHandler>,
}

impl ToolbarButton {
    pub(crate) fn new(
        id: impl Into<SharedString>,
        icon: impl Into<SharedString>,
        label: impl Into<SharedString>,
        focus: &FocusHandle,
    ) -> Self {
        let label = label.into();
        Self {
            id: id.into(),
            icon: icon.into(),
            icon_size: DEFAULT_ICON_SIZE,
            width: ICON_BUTTON_SIZE,
            strong: false,
            tooltip: (label.clone(), None),
            label,
            toggled: None,
            expanded: None,
            disabled: false,
            badge: 0,
            focus: focus.clone(),
            on_click: None,
        }
    }

    /// A placement-strip button: 32 wide with a 22 px `text/primary` glyph (UK16).
    pub(crate) fn placement(mut self) -> Self {
        self.width = PLACE_BUTTON_WIDTH;
        self.icon_size = PLACE_ICON_SIZE;
        self.strong = true;
        self
    }

    pub(crate) fn tooltip(
        mut self,
        text: impl Into<SharedString>,
        shortcut: Option<SharedString>,
    ) -> Self {
        self.tooltip = (text.into(), shortcut);
        self
    }

    /// Exposes a pressed state, and draws the active fill while `toggled` (UD20).
    pub(crate) fn toggled(mut self, toggled: Option<bool>) -> Self {
        self.toggled = toggled;
        self
    }

    /// Draws a count over the button's top right corner, or nothing for 0 (UK18).
    pub(crate) fn badge(mut self, count: usize) -> Self {
        self.badge = count;
        self
    }

    /// Exposes a popover's state, and draws the active fill while it is open.
    pub(crate) fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = Some(expanded);
        self
    }

    pub(crate) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub(crate) fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for ToolbarButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let active = theme::theme(cx);
        let enabled = !self.disabled;
        let on = enabled && (self.toggled == Some(true) || self.expanded == Some(true));
        // UQ1/UD20: `text/muted` fails 3.0:1 in Gray, so disabled icons use `text/secondary`.
        let ink = if on || (self.strong && enabled) {
            active.text_primary
        } else {
            active.text_secondary
        };
        let id = ElementId::Name(self.id.clone());
        let group = self.id.clone();
        let selector = self.id.clone();
        let fill_selector = format!("{}-fill", self.id);
        let badge_selector = format!("{}-badge", self.id);
        // Absolute children are placed inside the 2 px focus-ring border.
        let fill = div()
            .debug_selector(move || fill_selector)
            .absolute()
            .left(px(BUTTON_FILL_INSET_X / 2.0 - button::FOCUS_RING_WIDTH))
            .top(px(BUTTON_FILL_INSET_Y / 2.0 - button::FOCUS_RING_WIDTH))
            .w(px(self.width - BUTTON_FILL_INSET_X))
            .h(px(ICON_BUTTON_SIZE - BUTTON_FILL_INSET_Y))
            .rounded(px(PICKER_RADIUS))
            .when(on, |fill| {
                fill.bg(theme::color(active.bg_raised))
                    .border_1()
                    .border_color(theme::color(active.rule))
            })
            .when(enabled && !on, |fill| {
                fill.group_hover(group.clone(), |style| {
                    style.bg(theme::color(active.bg_inset))
                })
            });
        let (tooltip, shortcut) = self.tooltip;
        let base = div()
            .id(id.clone())
            .debug_selector(move || selector.to_string())
            .group(group)
            .role(Role::Button)
            .aria_label(self.label)
            .when_some(shortcut.clone(), |this, keys| this.aria_keyshortcuts(keys))
            .when_some(self.expanded, |this, open| this.aria_expanded(open))
            .when_some(self.toggled, |this, on| {
                this.aria_toggled(if on { Toggled::True } else { Toggled::False })
            })
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(self.width))
            .h(px(ICON_BUTTON_SIZE))
            .rounded(px(8.0))
            .border_2()
            .track_focus(&self.focus.tab_stop(enabled))
            .tooltip_show_delay(TOOLTIP_DELAY)
            .tooltip(Tooltip::builder(tooltip, shortcut));
        let base = if enabled {
            base.cursor_pointer()
                .focus_visible(|style| style.border_color(theme::color(active.focus_ring)))
        } else {
            base.cursor_default().aria_description("unavailable")
        };
        let handler = self.on_click.filter(|_| enabled);
        button::activation(base, &id, handler, window, cx)
            .child(fill)
            .child(Icon::new(self.icon).size(px(self.icon_size)).color(ink))
            .when(self.badge > 0, |this| {
                this.child(count_badge(badge_selector, self.badge, active))
            })
    }
}

/// A count over a button's top right corner (UK18), ringed in the toolbar's own colour.
fn count_badge(selector: String, count: usize, active: &'static Theme) -> Div {
    let text = if count > BADGE_MAX {
        format!("{BADGE_MAX}+")
    } else {
        count.to_string()
    };
    let edge = button::FOCUS_RING_WIDTH + BADGE_RING;
    div()
        .absolute()
        .top(px(-edge))
        .right(px(-5.0 - edge))
        .p(px(BADGE_RING))
        .rounded(px(BADGE_HEIGHT))
        .bg(theme::color(active.bg_panel))
        .child(
            div()
                .debug_selector(move || selector)
                .h(px(BADGE_HEIGHT))
                .min_w(px(BADGE_HEIGHT))
                .px(px(3.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(BADGE_HEIGHT / 2.0))
                .bg(theme::color(active.button_primary))
                .font_family("Inter")
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(9.5))
                .line_height(px(BADGE_HEIGHT))
                .text_color(theme::color(active.button_on_primary))
                .child(text),
        )
}

/// The hairline between two groups (UK16).
pub(crate) fn group_divider(id: &'static str, cx: &App) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .flex_none()
        .mx(px(DIVIDER_MARGIN))
        .w(px(DIVIDER_WIDTH))
        .h(px(DIVIDER_HEIGHT))
        .opacity(DIVIDER_OPACITY)
        .bg(theme::color(theme::theme(cx).text_muted))
}

/// An unfilled group whose buttons touch (UK16).
fn button_group(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .role(Role::Group)
        .aria_label(label)
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
}

impl Toolbar {
    /// The button of registry action `spec` (UD3).
    fn registry_button(&self, spec: &'static ActionSpec, state: &CommandState) -> ToolbarButton {
        let checked = (spec.checked)(state);
        let toggled = if let Some(tool) = ToolbarTool::of_action(spec.id) {
            Some(self.tool == Some(tool))
        } else if matches!(
            spec.toolbar,
            crate::actions::ToolbarPlace::At {
                group: ToolbarGroup::Panels,
                ..
            }
        ) {
            Some(checked)
        } else {
            // Full Screen and Pause expose their pressed state while on (UD20).
            checked.then_some(true)
        };
        let simulation = matches!(
            spec.toolbar,
            crate::actions::ToolbarPlace::At {
                group: ToolbarGroup::Sim,
                ..
            }
        );
        let (tooltip, shortcut) = if simulation && state.sim == SimState::Unavailable {
            (SIM_UNAVAILABLE_TOOLTIP, None)
        } else if spec.id == "tools.create_component" {
            ("Create component", None)
        } else {
            (spec.label, shortcut_for(spec).map(SharedString::from))
        };
        let (badge, label) = if spec.id == "view.agent" {
            let waiting = state.agent_waiting;
            (waiting, agent_toggle_label(waiting))
        } else {
            (0, spec.label.into())
        };
        ToolbarButton::new(
            action_selector(spec.id),
            spec.icon.unwrap_or_default(),
            label,
            &self.action_focus[spec.id],
        )
        .badge(badge)
        .tooltip(tooltip, shortcut)
        .toggled(toggled)
        .disabled(!(spec.enabled)(state))
        .on_click(move |_, window, cx| window.dispatch_action((spec.build)(), cx))
    }

    /// A group of registry icon buttons (`toolbar_actions` order).
    fn registry_group(
        &self,
        id: &'static str,
        label: &'static str,
        group: ToolbarGroup,
        state: &CommandState,
    ) -> Stateful<Div> {
        button_group(id, label).children(
            toolbar_actions(group)
                .into_iter()
                .map(|spec| self.registry_button(spec, state)),
        )
    }

    /// Run as the primary text button, then Pause and Stop (UK16).
    fn run_controls(&self, state: &CommandState) -> Stateful<Div> {
        let mut group =
            button_group("toolbar-run-controls", "Simulation controls").w(px(RUN_CONTROLS_WIDTH));
        for spec in toolbar_actions(ToolbarGroup::Sim) {
            if spec.id != "simulate.run" {
                group = group.child(self.registry_button(spec, state));
                continue;
            }
            let tooltip = if state.sim == SimState::Unavailable {
                SIM_UNAVAILABLE_TOOLTIP
            } else {
                spec.label
            };
            group = group
                .child(
                    TextButton::new(action_selector(spec.id), spec.label)
                        .primary()
                        .icon(spec.icon.unwrap_or_default())
                        .width(px(RUN_BUTTON_WIDTH))
                        .height(px(RUN_BUTTON_HEIGHT))
                        .radius(px(PICKER_RADIUS))
                        .aria_label(spec.label)
                        .focus_handle(&self.action_focus[spec.id])
                        .tab_index(tab_order::TOOLBAR_SIM)
                        .active((spec.checked)(state))
                        .disabled(!(spec.enabled)(state))
                        .tooltip(tooltip)
                        .on_click(move |_, window, cx| {
                            window.dispatch_action((spec.build)(), cx);
                        }),
                )
                .child(div().flex_none().w(px(RUN_BUTTON_GAP)));
        }
        group
    }
}

/// Records a popover trigger's bounds at prepaint.
fn record_bounds(cell: Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    canvas(move |area, _, _| cell.set(area), |_, _, _, _| {})
        .absolute()
        .size_full()
}

impl Toolbar {
    /// The analysis and engine dropdown, drawn like the part and ERC dropdowns (concept E):
    /// left-aligned rows under inline "Analysis" and "Engine" section headings, with a check
    /// on the current analysis and engine.
    fn analysis_popover(
        &self,
        state: &CommandState,
        analysis_enabled: bool,
        engine_enabled: bool,
        cx: &mut Context<Self>,
    ) -> Popover {
        use crate::actions::EngineChoice;
        let t = theme::theme(cx);
        let heading = |label: &'static str| {
            div()
                .flex_none()
                .px(px(16.0))
                .pt(px(4.0))
                .pb(px(4.0))
                .font_family("Inter")
                .text_size(px(11.0))
                .text_color(theme::color(t.text_secondary))
                .child(label)
        };
        let mut rows = div()
            .flex()
            .flex_col()
            .py(px(6.0))
            .child(heading("Analysis"));
        for (index, choice) in AnalysisChoice::ALL.iter().copied().enumerate() {
            let id = match choice {
                AnalysisChoice::Transient => "toolbar-analysis-transient",
                AnalysisChoice::AcSweep => "toolbar-analysis-ac-sweep",
                AnalysisChoice::DcSweep => "toolbar-analysis-dc-sweep",
                AnalysisChoice::DcOp => "toolbar-analysis-dc-op",
            };
            rows = rows.child(self.analysis_row(
                AnalysisRow {
                    index,
                    id,
                    label: choice.label(),
                    description: analysis_description(choice),
                    aria: choice.label().into(),
                    checked: state.analysis == choice,
                    enabled: analysis_enabled,
                    choose: AnalysisPick::Analysis(choice),
                },
                cx,
            ));
        }
        rows = rows
            .child(
                div()
                    .flex_none()
                    .mx(px(15.0))
                    .my(px(4.0))
                    .h(px(1.0))
                    .bg(theme::color(t.rule)),
            )
            .child(heading("Engine"));
        for (offset, engine) in [EngineChoice::Ngspice, EngineChoice::RiscPreview]
            .into_iter()
            .enumerate()
        {
            let id = match engine {
                EngineChoice::Ngspice => "toolbar-engine-ngspice",
                EngineChoice::RiscPreview => "toolbar-engine-risc",
            };
            rows = rows.child(self.analysis_row(
                AnalysisRow {
                    index: AnalysisChoice::ALL.len() + offset,
                    id,
                    label: engine.label(),
                    description: engine_description(engine),
                    aria: format!("Engine: {}", engine.label()).into(),
                    checked: state.engine == engine,
                    enabled: engine_enabled,
                    choose: AnalysisPick::Engine(engine),
                },
                cx,
            ));
        }
        Popover::new("toolbar-analysis-popover")
            .aria_label("Analysis")
            .role(Role::Menu)
            .width(px(ANALYSIS_POPOVER_WIDTH))
            .radius(px(PICKER_POPOVER_RADIUS))
            .padding(px(0.0))
            .offset(point(px(0.0), px(4.0)))
            .on_close(cx.listener(|this, event: &PopoverCloseEvent, window, cx| {
                this.popover_closed(ToolbarPicker::Analysis, event.reason, window, cx);
            }))
            .child(rows)
    }

    /// One row of the analysis dropdown, styled as a two-line part-dropdown row (concept E).
    /// Rows take no focus and activate on mouse-down/up, not `on_click` (UQ14, UG16).
    fn analysis_row(&self, row: AnalysisRow, cx: &mut Context<Self>) -> AnyElement {
        let t = theme::theme(cx);
        let AnalysisRow {
            index,
            id,
            label,
            description,
            aria,
            checked,
            enabled,
            choose,
        } = row;
        // A disabled row never shows the highlight.
        let highlighted = enabled && self.analysis_highlight == Some(index);
        no_pointer_focus(div().id(id))
            .debug_selector(move || id.to_owned())
            .role(Role::MenuItem)
            .aria_label(aria)
            .aria_toggled(checked.into())
            .aria_description(if enabled { description } else { "unavailable" })
            .flex_none()
            .mx(px(6.0))
            .h(px(PICKER_ROW_HEIGHT))
            .pl(px(10.0))
            .pr(px(10.0))
            .rounded(px(7.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            // The border is always drawn so a keyboard highlight never shifts the row.
            .border_1()
            .border_color(theme::color(if highlighted {
                t.focus_ring
            } else {
                t.bg_card
            }))
            .when(highlighted, |row| row.bg(theme::color(t.bg_raised)))
            .when(enabled, |el| {
                el.cursor_pointer()
                    .hover(|style| style.bg(theme::color(t.bg_raised)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.pressed_analysis_row = Some(index);
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            if this.pressed_analysis_row.take() != Some(index) {
                                return;
                            }
                            match choose {
                                AnalysisPick::Analysis(choice) => {
                                    this.choose_analysis(choice, window, cx)
                                }
                                AnalysisPick::Engine(engine) => {
                                    this.choose_engine(engine, window, cx)
                                }
                            }
                        }),
                    )
                    // A release anywhere else abandons the press, so a later release over
                    // this row cannot complete it.
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, _| {
                            if this.pressed_analysis_row == Some(index) {
                                this.pressed_analysis_row = None;
                            }
                        }),
                    )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        div()
                            .truncate()
                            .font_family("Inter")
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(13.0))
                            .text_color(theme::color(if enabled {
                                t.text_primary
                            } else {
                                t.text_secondary
                            }))
                            .child(label),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_family("Inter")
                            .text_size(px(11.5))
                            .text_color(theme::color(t.text_secondary))
                            .child(description),
                    ),
            )
            .when(checked, |row| {
                row.child(Icon::new("check").size(px(14.0)).color(if enabled {
                    t.text_primary
                } else {
                    t.text_secondary
                }))
            })
            .into_any_element()
    }
}

impl Render for Toolbar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        let state = *self.state.read(cx);
        let row_1 = self.row_1(&state, window, cx);
        let row_2 = self.row_2(&state, cx);
        div()
            .id("toolbar")
            .debug_selector(|| "toolbar".to_owned())
            .role(Role::Group)
            .aria_label("Toolbars")
            .w_full()
            .h(px(TOOLBAR_HEIGHT))
            .flex()
            .flex_col()
            .flex_none()
            .bg(theme::color(active.bg_panel))
            .child(row_1)
            .child(row_2)
    }
}

/// One toolbar row without its height.
fn toolbar_row(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .role(Role::Toolbar)
        .aria_label(label)
        .w_full()
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .px(px(TOOLBAR_PADDING_X))
}

impl Toolbar {
    /// Row 1: file, edit, zoom, panel toggles, then the right-aligned simulation controls.
    fn row_1(
        &self,
        state: &CommandState,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active = theme::theme(cx);
        let enabled = |id| action_spec(id).is_some_and(|spec| (spec.enabled)(state));
        let analysis_enabled = enabled("simulate.transient");
        let engine_enabled = enabled("simulate.engine");
        let analysis_focus_visible =
            self.analysis_focus.is_focused(window) && window.last_input_was_keyboard();
        let analysis_open = self.open_picker == Some(ToolbarPicker::Analysis);
        toolbar_row("toolbar-row-1", "Standard")
            .h(px(TOOLBAR_ROW_1_HEIGHT))
            .child(self.registry_group("toolbar-group-file", "File", ToolbarGroup::File, state))
            .child(group_divider("toolbar-divider", cx))
            .child(self.registry_group("toolbar-group-edit", "Edit", ToolbarGroup::Edit, state))
            .child(group_divider("toolbar-divider-zoom", cx))
            .child(self.registry_group("toolbar-group-zoom", "View", ToolbarGroup::Zoom, state))
            .child(group_divider("toolbar-divider-panels", cx))
            .child(self.registry_group(
                "toolbar-group-panels",
                "Panels",
                ToolbarGroup::Panels,
                state,
            ))
            .child(div().flex_1().min_w_0())
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(
                        no_pointer_focus(div().id("toolbar-analysis"))
                            .debug_selector(|| "toolbar-analysis".to_owned())
                            .role(Role::Button)
                            .aria_label(format!("Analysis: {}", state.analysis.label()))
                            .aria_expanded(analysis_open)
                            .flex()
                            .flex_row()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .w(px(ANALYSIS_PICKER_WIDTH))
                            .h(px(PICKER_HEIGHT))
                            .pl(px(11.0))
                            .pr(px(9.0))
                            .rounded(px(PICKER_RADIUS))
                            .bg(theme::color(active.bg_inset))
                            .border_1()
                            .border_color(theme::color(active.rule))
                            .relative()
                            .child(record_bounds(self.analysis_bounds.clone()))
                            .track_focus(&self.analysis_focus)
                            .cursor_pointer()
                            // Toggle on mouse-down, not click: the open popover's
                            // click-outside close fires on mouse-down, so a click
                            // toggle would see the closed state and reopen it.
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.press(ToolbarPicker::Analysis, window, cx);
                                }),
                            )
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                let key = event.keystroke.key.as_str();
                                if (key == "enter" || key == "space")
                                    && !event.is_held
                                    && !event.keystroke.modifiers.modified()
                                {
                                    cx.stop_propagation();
                                    this.toggle(ToolbarPicker::Analysis, window, cx);
                                }
                            }))
                            .child(
                                div()
                                    .id("toolbar-analysis-label")
                                    .debug_selector(|| "toolbar-analysis-label".to_owned())
                                    .font_family("Inter")
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_size(px(12.0))
                                    // UQ1/UD20: the analysis pill sits on `bg/inset`, where
                                    // `text/muted` and Gray `text/secondary` (4.43:1) fail 4.5:1;
                                    // step up to `text/primary` (flagged in U1.9.md item 8).
                                    .text_color(theme::color(active.text_primary))
                                    .child(state.analysis.label()),
                            )
                            .child(
                                Icon::new("chevron-down")
                                    .size(px(16.0))
                                    .color(active.text_secondary),
                            )
                            .when(analysis_focus_visible, |this| {
                                this.child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .size_full()
                                        .rounded(px(PICKER_RADIUS))
                                        .border_2()
                                        .border_color(theme::color(active.focus_ring)),
                                )
                            }),
                    )
                    .when(analysis_open, |this| {
                        this.child(self.analysis_popover(
                            state,
                            analysis_enabled,
                            engine_enabled,
                            cx,
                        ))
                    }),
            )
            .child(div().w(px(TOOLBAR_GROUP_GAP)).flex_none())
            .child(self.run_controls(state))
            .child(div().w(px(TOOLBAR_GROUP_GAP)).flex_none())
            // Simulation-time pill: "—" with no dot while unavailable (UD19).
            .child(
                div()
                    .id("toolbar-time-pill")
                    .debug_selector(|| "toolbar-time-pill".to_owned())
                    .role(Role::Status)
                    .aria_label(format!(
                        "Simulation time {}",
                        format_sim_time(state.sim_time_ms)
                    ))
                    .flex()
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .w(px(TIME_PILL_WIDTH))
                    .h(px(TIME_PILL_HEIGHT))
                    .rounded(px(TIME_PILL_RADIUS))
                    .border_1()
                    .border_color(theme::color(active.rule))
                    .child(
                        div()
                            .font_family("Source Code Pro")
                            .text_size(px(10.5))
                            .text_color(theme::color(active.text_secondary))
                            .child(format_sim_time(state.sim_time_ms)),
                    ),
            )
    }

    /// Row 2: parts, "In use" and Create component, drawing tools, then rotate and mirror.
    fn row_2(&self, state: &CommandState, cx: &mut Context<Self>) -> Stateful<Div> {
        toolbar_row("toolbar-row-2", "Components and drawing")
            .h(px(TOOLBAR_ROW_2_HEIGHT))
            .border_t_1()
            .border_color(theme::color(theme::theme(cx).rule))
            .child(
                self.picker.clone().cached(
                    StyleRefinement::default()
                        .flex_none()
                        .w(px(PART_PICKER_WIDTH))
                        .h(px(PART_PICKER_HEIGHT)),
                ),
            )
            .child(div().w(px(COMPONENT_GAP)).flex_none())
            .child(self.registry_group(
                "toolbar-component",
                "Create component",
                ToolbarGroup::Component,
                state,
            ))
            .child(group_divider("toolbar-divider-draw", cx))
            .child(self.registry_group("toolbar-group-draw", "Draw", ToolbarGroup::Draw, state))
            .child(group_divider("toolbar-divider-orient", cx))
            .child(self.registry_group(
                "toolbar-group-orient",
                "Rotate and mirror",
                ToolbarGroup::Orient,
                state,
            ))
    }
}

/// What an analysis-dropdown row picks.
#[derive(Clone, Copy)]
enum AnalysisPick {
    Analysis(AnalysisChoice),
    Engine(crate::actions::EngineChoice),
}

/// The one-line hint under an analysis in the dropdown.
const fn analysis_description(choice: AnalysisChoice) -> &'static str {
    match choice {
        AnalysisChoice::Transient => "Signals over time",
        AnalysisChoice::AcSweep => "Response across frequency",
        AnalysisChoice::DcSweep => "Steps one DC source",
        AnalysisChoice::DcOp => "Bias point voltages and currents",
    }
}

/// The one-line hint under an engine in the dropdown (`SD1`).
const fn engine_description(engine: crate::actions::EngineChoice) -> &'static str {
    match engine {
        crate::actions::EngineChoice::Ngspice => "Bundled SPICE engine",
        crate::actions::EngineChoice::RiscPreview => "Built-in Rust engine, in preview",
    }
}

/// One row of the analysis dropdown ([`Toolbar::analysis_row`]).
struct AnalysisRow {
    index: usize,
    id: &'static str,
    label: &'static str,
    description: &'static str,
    aria: SharedString,
    checked: bool,
    enabled: bool,
    choose: AnalysisPick,
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::actions::{CanvasEdits, ScreenKind};
    use crate::theme::ActiveTheme;
    use crate::theme::ThemeChoice;
    use gpui::{
        AppContext, Context, Entity, Modifiers, Render, StyleRefinement, TestAppContext,
        VisualTestContext, size,
    };
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    /// UK16: the drawn fill is 26x28 of a 30x30 button and 28x28 of a 32x30 placement
    /// button, so neighbouring fills are 4 apart (UINV20).
    #[test]
    fn uk16_sizes_follow_the_plan() {
        assert_eq!(TOOLBAR_HEIGHT, 73.0);
        assert_eq!((ICON_BUTTON_SIZE, PLACE_BUTTON_WIDTH), (30.0, 32.0));
        assert_eq!(ICON_BUTTON_SIZE - BUTTON_FILL_INSET_X, 26.0);
        assert_eq!(PLACE_BUTTON_WIDTH - BUTTON_FILL_INSET_X, 28.0);
        assert_eq!(ICON_BUTTON_SIZE - BUTTON_FILL_INSET_Y, 28.0);
        assert_eq!((DEFAULT_ICON_SIZE, PLACE_ICON_SIZE), (18.0, 22.0));
    }

    fn ready_state() -> CommandState {
        CommandState {
            screen: ScreenKind::Workspace,
            has_document: true,
            tab_count: 1,
            modified: true,
            can_undo: true,
            can_redo: true,
            has_selection: true,
            has_clip: true,
            canvas_edits: CanvasEdits {
                undo: true,
                delete: true,
                clipboard: true,
                place: false,
            },
            sim: SimState::Unavailable,
            ..CommandState::default()
        }
    }

    struct SiblingView {
        renders: u64,
    }

    impl Render for SiblingView {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.renders += 1;
            let active = theme::theme(cx);
            div().size_full().bg(theme::color(active.stage_paper))
        }
    }

    /// Stands in for the `Shell` root: the key-target router (UQ14) and a focused sheet
    /// stand-in, from which actions dispatch as they do from the real sheet.
    struct RootView {
        router: Entity<KeyTargetRouter>,
        toolbar: Entity<Toolbar>,
        sibling: Entity<SiblingView>,
        sheet_focus: FocusHandle,
        saves: Rc<Cell<u32>>,
        /// Analysis and engine actions that reached the root, in order.
        picks: Rc<RefCell<Vec<&'static str>>>,
    }

    impl Render for RootView {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let active = theme::theme(cx);
            let saves = self.saves.clone();
            let [transient, ac, dc, op, engine] = std::array::from_fn(|_| self.picks.clone());
            KeyTargetRouter::attach(&self.router, div().key_context("Shell"))
                .size_full()
                .flex()
                .flex_col()
                .bg(theme::color(active.bg_backdrop))
                .on_action(move |_: &crate::actions::Save, _, _| {
                    saves.set(saves.get() + 1);
                })
                .on_action(move |_: &TransientAnalysis, _, _| {
                    transient.borrow_mut().push("transient");
                })
                .on_action(move |_: &AcSweepAnalysis, _, _| ac.borrow_mut().push("ac-sweep"))
                .on_action(move |_: &DcSweepAnalysis, _, _| dc.borrow_mut().push("dc-sweep"))
                .on_action(move |_: &DcOpAnalysis, _, _| op.borrow_mut().push("dc-op"))
                .on_action(move |_: &CycleSimEngine, _, _| engine.borrow_mut().push("engine"))
                .child(
                    self.toolbar
                        .clone()
                        .cached(StyleRefinement::default().w_full().h(px(TOOLBAR_HEIGHT))),
                )
                .child(
                    div()
                        .key_context("Sheet")
                        .track_focus(&self.sheet_focus)
                        .flex_1()
                        .w_full()
                        .child(
                            self.sibling
                                .clone()
                                .cached(StyleRefinement::default().size_full()),
                        ),
                )
        }
    }

    struct Harness {
        root: Entity<RootView>,
        toolbar: Entity<Toolbar>,
        state: Entity<CommandState>,
        sibling: Entity<SiblingView>,
        saves: Rc<Cell<u32>>,
        picks: Rc<RefCell<Vec<&'static str>>>,
    }

    fn harness(
        cx: &mut TestAppContext,
        initial: CommandState,
    ) -> (Harness, &mut VisualTestContext) {
        cx.update(ActiveTheme::install);
        let saves = Rc::new(Cell::new(0));
        let saves_in_view = saves.clone();
        let picks = Rc::new(RefCell::new(Vec::new()));
        let picks_in_view = picks.clone();
        cx.update(|cx| cx.bind_keys(keymap::default_bindings()));
        let (root, cx) = cx.add_window_view(|window, cx| {
            let state = cx.new(|_| initial);
            let toolbar = cx.new(|cx| Toolbar::new(state.clone(), cx));
            let sibling = cx.new(|_| SiblingView { renders: 0 });
            RootView {
                router: KeyTargetRouter::install(window, cx),
                toolbar: toolbar.clone(),
                sibling: sibling.clone(),
                sheet_focus: cx.focus_handle(),
                saves: saves_in_view,
                picks: picks_in_view,
            }
        });
        let sheet = cx.update(|_, cx| root.read(cx).sheet_focus.clone());
        cx.update(|window, cx| window.focus(&sheet, cx));
        cx.run_until_parked();
        let (toolbar, sibling, state) = cx.update(|_, cx| {
            let view = root.read(cx);
            let toolbar = view.toolbar.clone();
            let sibling = view.sibling.clone();
            let state = toolbar.read(cx).command_state().clone();
            (toolbar, sibling, state)
        });
        (
            Harness {
                root,
                toolbar,
                state,
                sibling,
                saves,
                picks,
            },
            cx,
        )
    }

    fn toolbar_renders(cx: &mut VisualTestContext, toolbar: &Entity<Toolbar>) -> u64 {
        cx.update(|_, cx| toolbar.read(cx).render_count())
    }

    fn set_state(
        cx: &mut VisualTestContext,
        state: &Entity<CommandState>,
        change: impl FnOnce(&mut CommandState),
    ) {
        cx.update(|_, cx| {
            state.update(cx, |current, cx| {
                change(current);
                cx.notify();
            });
        });
        cx.run_until_parked();
    }

    #[test]
    fn shown_state_projection_covers_every_command_state_field() {
        // Fields the toolbar shows must move the projection; fields it does
        // not show must not (U1.6 done-when, UD3, UD19).
        let base = ready_state();
        let shown = |change: &dyn Fn(&mut CommandState)| {
            let mut next = base;
            change(&mut next);
            ShownState::from_state(&next) != ShownState::from_state(&base)
        };
        // Shown: each of these flips a toolbar enabled/checked value.
        assert!(shown(&|s| s.screen = ScreenKind::Home), "screen");
        assert!(shown(&|s| s.has_document = false), "has_document");
        assert!(shown(&|s| s.loading = true), "loading");
        assert!(shown(&|s| s.can_undo = false), "can_undo");
        assert!(shown(&|s| s.can_redo = false), "can_redo");
        assert!(shown(&|s| s.has_selection = false), "has_selection");
        assert!(shown(&|s| s.has_clip = false), "has_clip");
        assert!(shown(&|s| s.full_screen = true), "full_screen");
        assert!(shown(&|s| s.sim = SimState::Idle), "sim");
        assert!(shown(&|s| s.analysis = AnalysisChoice::AcSweep), "analysis");
        assert!(
            shown(&|s| s.engine = crate::actions::EngineChoice::RiscPreview),
            "engine"
        );
        assert!(shown(&|s| s.sim_time_ms = Some(42)), "sim_time_ms");
        assert!(shown(&|s| s.canvas_edits.undo = false), "canvas_edits.undo");
        assert!(
            shown(&|s| s.canvas_edits.clipboard = false),
            "canvas_edits.clipboard"
        );
        // Save is on through `modified` in the baseline; turning it off shows.
        assert!(shown(&|s| s.modified = false), "modified");
        // Not shown on the toolbar.
        assert!(!shown(&|s| s.tab_count = 4), "tab_count must not render");
        // The panel toggles are in row 1 (UD23).
        assert!(shown(&|s| s.toolbox = true), "toolbox");
        assert!(shown(&|s| s.spreadsheet = true), "spreadsheet");
        assert!(shown(&|s| s.results = true), "results");
        assert!(
            !shown(&|s| s.theme = ThemeChoice::Gray),
            "theme must not render"
        );
        assert!(
            !shown(&|s| s.canvas_edits.delete = false),
            "canvas_edits.delete is not a toolbar value"
        );
        assert!(
            shown(&|s| s.canvas_edits.place = true),
            "the place flag enables Ground"
        );
        // `untitled` alone shows only when it is the reason Save is enabled.
        let mut untitled_only = base;
        untitled_only.modified = false;
        let mut untitled_on = untitled_only;
        untitled_on.untitled = true;
        assert_ne!(
            ShownState::from_state(&untitled_only),
            ShownState::from_state(&untitled_on),
            "untitled enables Save when unmodified"
        );
        assert_eq!(PLACE_CATEGORIES.len(), 12);
    }

    #[test]
    fn format_sim_time_formats_none_ms_and_seconds() {
        assert_eq!(format_sim_time(None), SIM_TIME_PLACEHOLDER);
        assert_eq!(format_sim_time(Some(0)), "0 ms");
        assert_eq!(format_sim_time(Some(12)), "12 ms");
        assert_eq!(format_sim_time(Some(999)), "999 ms");
        assert_eq!(format_sim_time(Some(1_000)), "1.00 s");
        assert_eq!(format_sim_time(Some(1_250)), "1.25 s");
    }

    #[gpui::test]
    fn toolbar_renders_exactly_when_a_shown_value_changes(cx: &mut TestAppContext) {
        let (h, cx) = harness(cx, ready_state());
        cx.simulate_resize(size(px(1440.0), px(900.0)));
        cx.run_until_parked();

        // (description, change, expected render delta)
        type Step = (&'static str, Box<dyn Fn(&mut CommandState)>, u64);
        let steps: Vec<Step> = vec![
            ("tab_count", Box::new(|s| s.tab_count = 4), 0),
            ("toolbox", Box::new(|s| s.toolbox = true), 1),
            ("spreadsheet", Box::new(|s| s.spreadsheet = true), 1),
            ("results", Box::new(|s| s.results = true), 1),
            ("theme", Box::new(|s| s.theme = ThemeChoice::Gray), 0),
            (
                "canvas_edits.delete",
                Box::new(|s| s.canvas_edits.delete = false),
                0,
            ),
            (
                "canvas_edits.place",
                Box::new(|s| s.canvas_edits.place = true),
                1,
            ),
            ("notify without change", Box::new(|_| {}), 0),
            ("full_screen on", Box::new(|s| s.full_screen = true), 1),
            ("full_screen off", Box::new(|s| s.full_screen = false), 1),
            ("can_undo off", Box::new(|s| s.can_undo = false), 1),
            ("can_undo on", Box::new(|s| s.can_undo = true), 1),
            ("can_redo off", Box::new(|s| s.can_redo = false), 1),
            ("can_redo on", Box::new(|s| s.can_redo = true), 1),
            (
                "has_selection off",
                Box::new(|s| s.has_selection = false),
                1,
            ),
            ("has_selection on", Box::new(|s| s.has_selection = true), 1),
            ("has_clip off", Box::new(|s| s.has_clip = false), 1),
            ("has_clip on", Box::new(|s| s.has_clip = true), 1),
            ("modified off", Box::new(|s| s.modified = false), 1),
            ("untitled on", Box::new(|s| s.untitled = true), 1),
            ("untitled off", Box::new(|s| s.untitled = false), 1),
            ("modified on", Box::new(|s| s.modified = true), 1),
            ("loading on", Box::new(|s| s.loading = true), 1),
            ("loading off", Box::new(|s| s.loading = false), 1),
            ("has_document off", Box::new(|s| s.has_document = false), 1),
            ("has_document on", Box::new(|s| s.has_document = true), 1),
            ("screen home", Box::new(|s| s.screen = ScreenKind::Home), 1),
            (
                "screen workspace",
                Box::new(|s| s.screen = ScreenKind::Workspace),
                1,
            ),
            (
                "canvas_edits.undo off",
                Box::new(|s| s.canvas_edits.undo = false),
                1,
            ),
            (
                "canvas_edits.undo on",
                Box::new(|s| s.canvas_edits.undo = true),
                1,
            ),
            (
                "canvas_edits.clipboard off",
                Box::new(|s| s.canvas_edits.clipboard = false),
                1,
            ),
            (
                "canvas_edits.clipboard on",
                Box::new(|s| s.canvas_edits.clipboard = true),
                1,
            ),
            ("sim idle", Box::new(|s| s.sim = SimState::Idle), 1),
            ("sim running", Box::new(|s| s.sim = SimState::Running), 1),
            ("sim paused", Box::new(|s| s.sim = SimState::Paused), 1),
            ("sim failed", Box::new(|s| s.sim = SimState::Failed), 1),
            // Nothing shown changes between Failed and Idle (UD3).
            (
                "sim failed to idle",
                Box::new(|s| s.sim = SimState::Idle),
                0,
            ),
            (
                "sim idle to failed",
                Box::new(|s| s.sim = SimState::Failed),
                0,
            ),
            (
                "sim unavailable",
                Box::new(|s| s.sim = SimState::Unavailable),
                1,
            ),
        ];

        let sibling_before = cx.update(|_, cx| h.sibling.read(cx).renders);
        for (name, change, expected) in steps {
            let before = toolbar_renders(cx, &h.toolbar);
            set_state(cx, &h.state, change);
            let after = toolbar_renders(cx, &h.toolbar);
            assert_eq!(
                after - before,
                expected,
                "flipping {name} should render the toolbar exactly {expected} time(s)"
            );
        }
        assert_eq!(
            cx.update(|_, cx| h.sibling.read(cx).renders),
            sibling_before,
            "toolbar state flips must not re-render the cached sibling"
        );
        let _ = h.root;
    }

    /// UK16: both rows, their groups and their controls are where the plan puts them; row 1's
    /// left controls are 515 wide with the Agent toggle (U8.5) and row 2 is 779 wide.
    #[gpui::test]
    fn uk16_toolbar_debug_bounds_match_plan(cx: &mut TestAppContext) {
        let (_h, cx) = harness(cx, ready_state());
        cx.simulate_resize(size(px(1440.0), px(900.0)));
        cx.run_until_parked();
        let mut at = |selector: &str| {
            let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
            let b = cx.debug_bounds(selector).expect(selector);
            (
                f32::from(b.left()),
                f32::from(b.top()),
                f32::from(b.size.width),
                f32::from(b.size.height),
            )
        };
        for (selector, expected) in [
            ("toolbar", (0.0, 0.0, 1440.0, 73.0)),
            ("toolbar-row-1", (0.0, 0.0, 1440.0, 36.0)),
            ("toolbar-row-2", (0.0, 36.0, 1440.0, 37.0)),
            // Row 1.
            ("toolbar-group-file", (10.0, 3.0, 120.0, 30.0)),
            ("toolbar-divider", (137.0, 8.0, 1.0, 20.0)),
            ("toolbar-group-edit", (145.0, 3.0, 150.0, 30.0)),
            ("toolbar-group-zoom", (310.0, 3.0, 150.0, 30.0)),
            ("toolbar-group-panels", (475.0, 3.0, 120.0, 30.0)),
            ("toolbar-analysis", (1098.0, 4.0, 118.0, 28.0)),
            ("toolbar-simulate.run", (1224.0, 4.0, 60.0, 28.0)),
            ("toolbar-simulate.pause", (1288.0, 3.0, 30.0, 30.0)),
            ("toolbar-simulate.stop", (1318.0, 3.0, 30.0, 30.0)),
            ("toolbar-time-pill", (1356.0, 6.0, 74.0, 24.0)),
            // Row 2, under its 1 px rule.
            ("toolbar-place-strip", (10.0, 40.0, 384.0, 30.0)),
            ("toolbar-in-use", (409.0, 41.0, 116.0, 28.0)),
            ("toolbar-component", (529.0, 40.0, 60.0, 30.0)),
            ("toolbar-group-draw", (604.0, 40.0, 180.0, 30.0)),
            ("toolbar-group-orient", (799.0, 40.0, 60.0, 30.0)),
        ] {
            assert_eq!(at(selector), expected, "{selector}");
        }
    }

    #[gpui::test]
    fn toolbar_clicks_dispatch_registry_actions_and_disabled_clicks_do_nothing(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = harness(cx, ready_state());
        cx.simulate_resize(size(px(1440.0), px(900.0)));
        cx.run_until_parked();

        // Enabled Save (modified document) dispatches the registry action.
        let save_center = cx.debug_bounds("toolbar-file.save").unwrap().center();
        cx.simulate_click(save_center, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(h.saves.get(), 1, "clicking Save should dispatch Save once");

        // Disabled Save (unmodified, titled) changes nothing (UINV5).
        set_state(cx, &h.state, |s| {
            s.modified = false;
            s.untitled = false;
        });
        cx.simulate_click(save_center, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(h.saves.get(), 1, "disabled Save must not dispatch");

        // The disabled place-strip button of a category with no symbol, and the disabled "In use"
        // picker of an empty sheet, open nothing (UINV5).
        for selector in ["toolbar-place-mcu", "toolbar-in-use"] {
            let center = cx.debug_bounds(selector).unwrap().center();
            cx.simulate_click(center, Modifiers::none());
        }
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| h.toolbar.read(cx).picker().read(cx).open_popover()),
            None
        );
        assert_eq!(h.saves.get(), 1);

        // Disabled run controls dispatch nothing (UINV5).
        let run_center = cx.debug_bounds("toolbar-simulate.run").unwrap().center();
        cx.simulate_click(run_center, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(h.saves.get(), 1);

        // Analysis picker opens its UD19 list and Escape closes it.
        let analysis_center = cx.debug_bounds("toolbar-analysis").unwrap().center();
        cx.simulate_click(analysis_center, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| h.toolbar.read(cx).open_picker()),
            Some(ToolbarPicker::Analysis)
        );
        let popover = cx
            .debug_bounds("toolbar-analysis-popover")
            .expect("analysis popover should be visible");
        let analysis = cx.debug_bounds("toolbar-analysis").unwrap();
        assert_eq!(popover.origin.x, analysis.origin.x, "popover under picker");
        assert!(
            popover.origin.y >= analysis.origin.y + analysis.size.height,
            "popover below picker: popover y {} vs picker bottom {}",
            popover.origin.y,
            analysis.origin.y + analysis.size.height
        );
        // Clicking the trigger again closes it (no reopen from click-outside).
        cx.simulate_click(analysis_center, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| h.toolbar.read(cx).open_picker()),
            None,
            "second trigger click should close the analysis popover"
        );
        assert!(cx.debug_bounds("toolbar-analysis-popover").is_none());
        // Reopen for the Escape check below.
        cx.simulate_click(analysis_center, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| h.toolbar.read(cx).open_picker()),
            Some(ToolbarPicker::Analysis)
        );
        let keystroke = gpui::Keystroke::parse("escape").unwrap();
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke,
            is_held: false,
            prefer_character_input: false,
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| h.toolbar.read(cx).open_picker()),
            None,
            "Escape should close the analysis popover"
        );

        // The in-use count belongs to the cached picker: changing it renders
        // the picker once. GPUI re-runs its ancestors (this toolbar, the root)
        // and replays the cached sibling, which never re-renders (U4.2, UD4).
        let picker = cx.update(|_, cx| h.toolbar.read(cx).picker().clone());
        let library = SymbolLibrary::builtin();
        let mut doc = omnia_doc::Doc::new();
        doc.apply(library.place_command(
            omnia_symbols::SymbolId(5),
            omnia_doc::Pt::ZERO,
            omnia_doc::Orient::IDENTITY,
            "R1".into(),
            "1k".into(),
        ))
        .expect("place R1");
        let sibling_before = cx.update(|_, cx| h.sibling.read(cx).renders);
        let picker_before = cx.update(|_, cx| picker.read(cx).render_count());
        cx.update(|_, cx| {
            picker.update(cx, |picker, cx| picker.follow_document(&doc, &library, cx));
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| h.sibling.read(cx).renders),
            sibling_before
        );
        assert_eq!(
            cx.update(|_, cx| picker.read(cx).render_count()) - picker_before,
            1
        );
        assert_eq!(cx.update(|_, cx| picker.read(cx).in_use_total()), 1);
    }

    #[gpui::test]
    fn analysis_picker_never_moves_focus_or_renders_the_sheet(cx: &mut TestAppContext) {
        // U1.5 done-when: opening, driving and closing the analysis picker by pointer (second
        // press, click-outside) and by keys (Esc), with focus on another chrome control, leave
        // that focus unchanged and the sheet stand-in's shell-caused renders at 0. GPUI's
        // modality refresh (UG17) is triggered explicitly and counted apart (UQ15).
        let (h, cx) = harness(cx, ready_state());
        cx.simulate_resize(size(px(1440.0), px(900.0)));
        cx.run_until_parked();
        let other = cx.update(|_, cx| {
            let picker = h.toolbar.read(cx).picker().clone();
            picker
                .read(cx)
                .trigger_focus(crate::parts::picker::PickerPopover::Category(0))
                .clone()
        });
        cx.update(|window, cx| window.focus(&other, cx));
        cx.run_until_parked();
        let sheet = |cx: &mut VisualTestContext| cx.update(|_, cx| h.sibling.read(cx).renders);
        let open = |cx: &mut VisualTestContext| cx.update(|_, cx| h.toolbar.read(cx).open_picker());
        let neutral = gpui::point(px(700.0), px(600.0));
        let trigger = cx.debug_bounds("toolbar-analysis").unwrap().center();

        let keyboard =
            |cx: &mut VisualTestContext| cx.update(|window, _| window.last_input_was_keyboard());
        // Already in mouse modality: this move is no switch and must paint nothing (UQ15).
        assert!(!keyboard(cx));
        let before_move = sheet(cx);
        cx.simulate_mouse_move(neutral, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            sheet(cx) - before_move,
            0,
            "same-modality move paints nothing"
        );
        let mut modality_paints = 0;
        let mut modality_switches = 0;

        let before = sheet(cx);
        cx.simulate_click(trigger, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open(cx), Some(ToolbarPicker::Analysis), "pointer open");
        let row = cx
            .debug_bounds("toolbar-analysis-transient")
            .unwrap()
            .center();
        cx.simulate_mouse_move(row, None, Modifiers::none());
        cx.simulate_click(trigger, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open(cx), None, "second press closes");
        cx.simulate_click(trigger, Modifiers::none());
        cx.simulate_click(neutral, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open(cx), None, "click-outside on the sheet closes");
        cx.update(|window, _| assert!(other.is_focused(window), "focus unchanged"));
        assert_eq!(
            sheet(cx) - before,
            0,
            "shell-caused sheet renders (pointer)"
        );

        cx.simulate_click(trigger, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(sheet(cx) - before, 0, "pointer open: 0 shell renders");
        assert!(!keyboard(cx));
        let before_switch = sheet(cx);
        cx.simulate_keystrokes("f19");
        cx.run_until_parked();
        assert!(keyboard(cx), "f19 switched to keyboard");
        let switch_paints = sheet(cx) - before_switch;
        assert!(switch_paints <= 1, "one switch: at most one modality paint");
        modality_paints += switch_paints;
        modality_switches += 1;
        let before = sheet(cx);
        cx.simulate_keystrokes("down enter escape");
        cx.run_until_parked();
        assert_eq!(open(cx), None, "Esc closes");
        cx.update(|window, _| assert!(other.is_focused(window), "focus unchanged by keys"));
        assert_eq!(sheet(cx) - before, 0, "shell-caused sheet renders (keys)");
        assert!(modality_paints <= modality_switches);
    }

    /// A harness whose analysis and engine rows are all enabled, with GPUI focus on the sheet.
    fn analysis_harness(cx: &mut TestAppContext) -> (Harness, &mut VisualTestContext) {
        let state = CommandState {
            sim: SimState::Idle,
            ..ready_state()
        };
        assert!((action_spec("simulate.transient").unwrap().enabled)(&state));
        assert!((action_spec("simulate.engine").unwrap().enabled)(&state));
        let (h, cx) = harness(cx, state);
        cx.simulate_resize(size(px(1440.0), px(900.0)));
        cx.run_until_parked();
        (h, cx)
    }

    fn click_analysis_trigger(cx: &mut VisualTestContext) {
        let trigger = cx.debug_bounds("toolbar-analysis").unwrap().center();
        cx.simulate_click(trigger, Modifiers::none());
        cx.run_until_parked();
    }

    fn keys(cx: &mut VisualTestContext, keystrokes: &str) {
        cx.simulate_keystrokes(keystrokes);
        cx.run_until_parked();
    }

    fn analysis_highlight(h: &Harness, cx: &mut VisualTestContext) -> Option<usize> {
        cx.update(|_, cx| h.toolbar.read(cx).analysis_highlight)
    }

    fn analysis_open(h: &Harness, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| h.toolbar.read(cx).open_picker()) == Some(ToolbarPicker::Analysis)
    }

    #[gpui::test]
    fn analysis_pointer_open_has_no_highlight_and_enter_does_nothing(cx: &mut TestAppContext) {
        // UQ14: Enter chooses the highlighted row, and a fresh popover has none.
        let (h, cx) = analysis_harness(cx);
        click_analysis_trigger(cx);
        assert!(analysis_open(&h, cx));
        assert_eq!(analysis_highlight(&h, cx), None);
        keys(cx, "enter");
        assert!(
            analysis_open(&h, cx),
            "Enter with no highlight must not close"
        );
        assert_eq!(analysis_highlight(&h, cx), None);
        assert!(h.picks.borrow().is_empty());
    }

    #[gpui::test]
    fn analysis_first_down_highlights_transient_and_enter_chooses_it(cx: &mut TestAppContext) {
        let (h, cx) = analysis_harness(cx);
        click_analysis_trigger(cx);
        keys(cx, "down");
        assert_eq!(analysis_highlight(&h, cx), Some(0));
        keys(cx, "enter");
        assert!(!analysis_open(&h, cx));
        assert_eq!(*h.picks.borrow(), ["transient"]);

        click_analysis_trigger(cx);
        assert_eq!(
            analysis_highlight(&h, cx),
            None,
            "dismiss resets the highlight"
        );
        keys(cx, "down down enter");
        assert_eq!(*h.picks.borrow(), ["transient", "ac-sweep"]);
    }

    #[gpui::test]
    fn analysis_highlight_wraps_from_either_end(cx: &mut TestAppContext) {
        let (h, cx) = analysis_harness(cx);
        click_analysis_trigger(cx);
        let last = AnalysisChoice::ALL.len() + 1;
        keys(cx, "up");
        assert_eq!(analysis_highlight(&h, cx), Some(last), "last engine row");
        keys(cx, "up");
        assert_eq!(analysis_highlight(&h, cx), Some(last - 1));
        keys(cx, "down down");
        assert_eq!(analysis_highlight(&h, cx), Some(0));
        keys(cx, "escape");
        assert!(!analysis_open(&h, cx));

        click_analysis_trigger(cx);
        keys(cx, "tab");
        assert_eq!(analysis_highlight(&h, cx), Some(0), "first Next");
        keys(cx, "escape");
        click_analysis_trigger(cx);
        keys(cx, "shift-tab");
        assert_eq!(analysis_highlight(&h, cx), Some(last), "first Prev");
        assert!(h.picks.borrow().is_empty());
    }

    #[gpui::test]
    fn ug16_analysis_rows_choose_only_on_press_and_release_over_the_same_row(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = analysis_harness(cx);
        click_analysis_trigger(cx);
        let center = |cx: &mut VisualTestContext, selector: &'static str| {
            cx.debug_bounds(selector).expect(selector).center()
        };
        let transient = center(cx, "toolbar-analysis-transient");
        let ac = center(cx, "toolbar-analysis-ac-sweep");
        let ngspice = center(cx, "toolbar-engine-ngspice");
        let risc = center(cx, "toolbar-engine-risc");
        let popover = cx.debug_bounds("toolbar-analysis-popover").unwrap();
        // Inside the popover, on its top padding: no row is under it.
        let padding = point(popover.center().x, popover.top() + px(3.0));
        let press = |cx: &mut VisualTestContext, at: gpui::Point<Pixels>| {
            cx.simulate_mouse_move(at, None, Modifiers::none());
            cx.run_until_parked();
            cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
        };
        let release = |cx: &mut VisualTestContext, at: gpui::Point<Pixels>| {
            cx.simulate_mouse_move(at, Some(MouseButton::Left), Modifiers::none());
            cx.run_until_parked();
            cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
        };

        for (down, up, case) in [
            (transient, ac, "press one analysis, release on another"),
            (ngspice, risc, "press one engine, release on the other"),
            (risc, transient, "press an engine, release on an analysis"),
            (padding, ac, "release without a press on the row"),
        ] {
            press(cx, down);
            release(cx, up);
            assert!(analysis_open(&h, cx), "{case}: stays open");
            assert!(h.picks.borrow().is_empty(), "{case}: dispatches nothing");
        }

        // A press abandoned off the row is not completed by a later release over it.
        press(cx, ac);
        release(cx, padding);
        press(cx, padding);
        release(cx, ac);
        assert!(analysis_open(&h, cx), "abandoned press: stays open");
        assert!(
            h.picks.borrow().is_empty(),
            "abandoned press: dispatches nothing"
        );

        let focused = cx.update(|window, cx| window.focused(cx));
        assert!(focused.is_some());
        let sheet_renders = cx.update(|_, cx| h.sibling.read(cx).renders);
        press(cx, ac);
        assert!(h.picks.borrow().is_empty(), "nothing on mouse-down");
        release(cx, ac);
        assert!(!analysis_open(&h, cx), "same-row release closes");
        assert_eq!(*h.picks.borrow(), ["ac-sweep"]);
        assert_eq!(
            cx.update(|window, cx| window.focused(cx)),
            focused,
            "GPUI focus unchanged (UQ14)"
        );
        assert_eq!(
            cx.update(|_, cx| h.sibling.read(cx).renders),
            sheet_renders,
            "the sheet is not rendered (UINV2)"
        );

        click_analysis_trigger(cx);
        press(cx, risc);
        release(cx, risc);
        assert!(!analysis_open(&h, cx));
        assert_eq!(*h.picks.borrow(), ["ac-sweep", "engine"]);
    }

    #[gpui::test]
    fn uinv5_disabled_analysis_and_engine_rows_ignore_presses(cx: &mut TestAppContext) {
        let (h, cx) = harness(cx, ready_state());
        cx.simulate_resize(size(px(1440.0), px(900.0)));
        cx.run_until_parked();
        click_analysis_trigger(cx);
        assert!(analysis_open(&h, cx));
        for selector in [
            "toolbar-analysis-transient",
            "toolbar-analysis-ac-sweep",
            "toolbar-analysis-dc-sweep",
            "toolbar-analysis-dc-op",
            "toolbar-engine-ngspice",
            "toolbar-engine-risc",
        ] {
            let at = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_mouse_move(at, None, Modifiers::none());
            cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
            assert_eq!(
                cx.update(|_, cx| h.toolbar.read(cx).pressed_analysis_row),
                None,
                "{selector}: mouse-down records nothing"
            );
            cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
            assert!(analysis_open(&h, cx), "{selector}: mouse-up does not close");
            assert!(
                h.picks.borrow().is_empty(),
                "{selector}: dispatches nothing"
            );
        }
    }
}

/// UTC-small (UD12, UK1, UK11): the real `Shell` at and below the mockup's width.
#[cfg(test)]
mod utc_small {
    use super::*;
    use crate::{
        chrome::{
            tab_strip::{chevron_selector, tab_selector},
            title_bar::{MIN_WINDOW_SIZE, WindowControl, window_options},
        },
        instruments::strip::item_selector,
        panels::{Panel, SHEET_MIN_HEIGHT, SHEET_MIN_WIDTH},
        readout::READOUTS_WIDTH,
        shell::test_support::*,
        status_bar::STATUS_BAR_HEIGHT,
        workspace::SHEET_INSTRUMENTS,
    };
    use gpui::{Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, size};
    use omnia_canvas::tool::Tool;

    const SCALES: [f32; 2] = [1.0, 1.5];

    fn resize(cx: &mut VisualTestContext, width: f32, height: f32) {
        cx.simulate_resize(size(px(width), px(height)));
        cx.run_until_parked();
    }

    fn drawn(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
        let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
        cx.debug_bounds(selector)
    }

    /// The part of `inner` seen through a scroll viewport, `None` when scrolled out of it.
    fn visible(inner: Bounds<Pixels>, viewport: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
        let seen = inner.intersect(&viewport);
        (seen.size.width > px(0.01) && seen.size.height > px(0.01)).then_some(seen)
    }

    fn assert_disjoint(boxes: &[(String, Bounds<Pixels>)], window: (f32, f32), context: &str) {
        for (name, area) in boxes {
            assert!(
                area.size.width > px(0.0) && area.size.height > px(0.0),
                "{context}: {name} is empty: {area:?}"
            );
            assert!(
                area.left() >= px(0.0)
                    && area.top() >= px(0.0)
                    && area.right() <= px(window.0 + 0.01)
                    && area.bottom() <= px(window.1 + 0.01),
                "{context}: {name} leaves the window: {area:?}"
            );
        }
        for (index, (name, area)) in boxes.iter().enumerate() {
            for (other_name, other) in &boxes[index + 1..] {
                assert!(
                    visible(*area, *other).is_none(),
                    "{context}: {name} {area:?} overlaps {other_name} {other:?}"
                );
            }
        }
    }

    /// Every control of both rows (UK16, UINV17).
    fn toolbar_controls() -> Vec<String> {
        let mut controls: Vec<String> = ToolbarGroup::ALL
            .into_iter()
            .flat_map(toolbar_actions)
            .map(|spec| action_selector(spec.id))
            .collect();
        controls.extend(PLACE_CATEGORIES.map(|c| format!("toolbar-place-{}", c.id)));
        controls
            .extend(["toolbar-in-use", "toolbar-analysis", "toolbar-time-pill"].map(str::to_owned));
        controls
    }

    fn tool(h: &H, cx: &mut VisualTestContext) -> Tool {
        cx.update(|_, cx| h.canvas.read(cx).tool(cx))
    }

    fn toolbar_tool(h: &H, cx: &mut VisualTestContext) -> Option<ToolbarTool> {
        cx.update(|_, cx| h.workspace.read(cx).toolbar().unwrap().read(cx).tool())
    }

    /// Every drawn leaf of the workspace chrome. A required selector that is missing fails;
    /// what a scroll viewport clips is measured as seen through it.
    fn chrome_boxes(
        h: &H,
        cx: &mut VisualTestContext,
        window: (f32, f32),
    ) -> Vec<(String, Bounds<Pixels>)> {
        let mut required: Vec<String> = [
            "title-logo",
            "menu-bar-labels",
            "window-title",
            "sheet-area",
            "instruments-strip",
            "tab-new",
            "status-message",
            "status-erc",
        ]
        .map(str::to_owned)
        .to_vec();
        // UINV17: every toolbar control, at every size.
        required.extend(toolbar_controls());
        let mut boxes: Vec<(String, Bounds<Pixels>)> = required
            .into_iter()
            .map(|selector| {
                let area = bounds(cx, &selector);
                (selector, area)
            })
            .collect();

        let optional = [
            "dock-toolbox",
            "dock-spreadsheet",
            "dock-results",
            "dock-agent",
            "splitter-toolbox",
            "splitter-bottom",
            chevron_selector(false),
            chevron_selector(true),
        ];
        let controls = WindowControl::ALL.map(|control| control.selector());
        for selector in optional.into_iter().chain(controls) {
            if let Some(area) = drawn(cx, selector) {
                boxes.push((selector.to_owned(), area));
            }
        }

        let strip = bounds(cx, "instruments-strip");
        let mut items: Vec<(String, Bounds<Pixels>)> = SHEET_INSTRUMENTS
            .into_iter()
            .filter_map(|(kind, _, _)| {
                let selector = item_selector(kind);
                visible(bounds(cx, &selector), strip).map(|seen| (selector, seen))
            })
            .collect();
        assert!(!items.is_empty(), "the strip shows instruments");
        // The items lie inside the strip, so they are checked against each other and the
        // rest of the chrome, not against their own container.
        let others: Vec<_> = boxes
            .iter()
            .filter(|(name, _)| name != "instruments-strip")
            .cloned()
            .collect();
        for item in &items {
            let mut with_others = others.clone();
            with_others.push(item.clone());
            assert_disjoint(&with_others, window, "instrument item");
        }
        assert_disjoint(&items, window, "instrument items");
        items.clear();

        let scroller = bounds(cx, "tab-scroll");
        let tabs = cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .tab_strip()
                .unwrap()
                .read(cx)
                .tabs()
                .len()
        });
        for index in 0..tabs {
            let selector = tab_selector(index);
            if let Some(seen) = visible(bounds(cx, &selector), scroller) {
                boxes.push((selector, seen));
            }
        }

        // The readouts have no selector: they are the fixed width right of the status bar.
        // Layout rounds to device pixels, so at 1.5 its edge may sit a fraction off.
        let status = bounds(cx, "status-bar");
        assert!(
            (f32::from(status.size.width) - (window.0 - READOUTS_WIDTH)).abs() < 1.0,
            "{status:?}"
        );
        boxes.push((
            "readouts".to_owned(),
            Bounds::new(
                point(status.right(), px(window.1 - STATUS_BAR_HEIGHT)),
                size(px(READOUTS_WIDTH), px(STATUS_BAR_HEIGHT)),
            ),
        ));
        boxes
    }

    #[test]
    fn uk1_the_window_cannot_go_below_960x600() {
        assert_eq!(MIN_WINDOW_SIZE, size(px(960.0), px(600.0)));
        let options = window_options(Bounds::new(point(px(0.0), px(0.0)), MIN_WINDOW_SIZE));
        assert_eq!(options.window_min_size, Some(MIN_WINDOW_SIZE));
    }

    /// UTC-small: at 960x600, at 1.0 and 1.5, with every dock open and the tabs overflowing,
    /// both toolbar rows are whole, the tabs scroll and nothing overlaps. The Toolbox and the
    /// Agent dock take turns (UD25), so both turns are checked.
    #[gpui::test]
    fn utc_small_960x600_nothing_overlaps(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        for _ in 0..11 {
            keys(cx, "ctrl-n");
        }
        keys(cx, "ctrl-1 ctrl-2 ctrl-3 ctrl-4");
        for scale in SCALES {
            // From the mockup's size, so each pass really resizes at this scale.
            resize(cx, 1440.0, 900.0);
            cx.simulate_scale_factor_change(scale);
            resize(cx, 960.0, 600.0);
            assert_eq!(cx.update(|window, _| window.scale_factor()), scale);
            // Tabs scroll: chevrons, and the active (last) tab whole inside the viewport.
            let scroller = bounds(cx, "tab-scroll");
            let active = bounds(cx, &tab_selector(11));
            assert!(
                active.left() >= scroller.left() - px(1.0)
                    && active.right() <= scroller.right() + px(1.0),
                "{scale}: active tab {active:?} in {scroller:?}"
            );
            assert!(bounds(cx, &tab_selector(0)).right() <= scroller.left());
            assert!(drawn(cx, chevron_selector(false)).is_some());
            assert!(drawn(cx, chevron_selector(true)).is_some());
            // The status bar has dropped the context hint first.
            assert!(drawn(cx, "status-hint").is_none(), "{scale}: hint dropped");
            // Docks give way before the sheet goes below 320x240.
            let sheet = bounds(cx, "sheet-area");
            assert!(
                sheet.size.width >= px(SHEET_MIN_WIDTH)
                    && sheet.size.height >= px(SHEET_MIN_HEIGHT),
                "{scale}: sheet {sheet:?}"
            );
            for (key, hidden) in [("ctrl-4", Panel::Toolbox), ("ctrl-1", Panel::Agent)] {
                if drawn(cx, hidden.selector()).is_some() {
                    keys(cx, key);
                }
                for panel in Panel::ALL {
                    assert_eq!(
                        drawn(cx, panel.selector()).is_some(),
                        panel != hidden,
                        "{scale}: {panel:?} with {hidden:?} giving way"
                    );
                }
                let boxes = chrome_boxes(&h, cx, (960.0, 600.0));
                assert_disjoint(&boxes, (960.0, 600.0), &format!("scale {scale}"));
            }
        }
    }

    /// UTC-bars-fit, UINV17, UD23: from 1440x900 to 960x600 and at a laid-out width of 948
    /// (960 less a client-decoration inset), at 1.0 and 1.5, both rows draw every control, no
    /// overflow button exists, nothing overlaps and row 1 keeps its group gap after the Agent
    /// toggle, badge included.
    #[gpui::test]
    fn utc_bars_fit_every_control_at_every_size(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        for scale in SCALES {
            cx.simulate_scale_factor_change(scale);
            for (width, height) in [
                (1440.0, 900.0),
                (1100.0, 700.0),
                (960.0, 600.0),
                (948.0, 600.0),
            ] {
                resize(cx, width, height);
                let context = format!("{scale} {width}x{height}");
                for gone in ["toolbar-place", "toolbar-zoom-overflow", "drafting-dock"] {
                    assert!(drawn(cx, gone).is_none(), "{context}: {gone}");
                }
                let row_1 = bounds(cx, "toolbar-row-1");
                let row_2 = bounds(cx, "toolbar-row-2");
                for control in toolbar_controls() {
                    let area = bounds(cx, &control);
                    assert!(
                        [row_1, row_2].iter().any(|row| {
                            area.left() >= row.left()
                                && area.right() <= row.right()
                                && area.top() >= row.top()
                                && area.bottom() <= row.bottom()
                        }),
                        "{context}: {control} {area:?} leaves its row"
                    );
                }
                let free = bounds(cx, "toolbar-analysis").left()
                    - bounds(cx, "toolbar-group-panels").right();
                assert!(
                    free >= px(TOOLBAR_GROUP_GAP),
                    "{context}: {free:?} left after the Agent toggle"
                );
                let boxes = chrome_boxes(&h, cx, (width, height));
                assert_disjoint(&boxes, (width, height), &context);
            }
        }
    }

    /// UTC-ground, UD23, UINV5: Ground arms the catalog's ground, one click places it as one
    /// undo step, and the button is disabled with no document.
    #[gpui::test]
    fn utc_ground_places_one_ground_as_one_undo_step(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let ground = SymbolLibrary::builtin()
            .by_name("Ground-COM-General")
            .expect("builtin ground");
        let parts = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let document = h.workspace.read(cx).active_document().unwrap().read(cx);
                document
                    .doc()
                    .read(cx)
                    .parts()
                    .map(|(_, part)| part.symbol)
                    .collect::<Vec<_>>()
            })
        };
        click_on(cx, "toolbar-place.ground");
        assert_eq!(tool(&h, cx), Tool::Place(ground));
        assert_eq!(toolbar_tool(&h, cx), None, "placing shows no tool");
        cx.simulate_mouse_move(SHEET_POINT, None, Modifiers::none());
        cx.simulate_click(SHEET_POINT, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(parts(cx), [ground]);
        keys(cx, "escape ctrl-z");
        assert!(parts(cx).is_empty(), "one undo step");

        // No document: the button is disabled and a press changes nothing.
        cx.update(|_, cx| {
            let state = h.workspace.read(cx).command_state().unwrap().clone();
            state.update(cx, |state, cx| {
                state.has_document = false;
                cx.notify();
            });
        });
        cx.run_until_parked();
        click_on(cx, "toolbar-place.ground");
        assert_eq!(tool(&h, cx), Tool::Select);
    }

    /// UD23, UD3, UINV14: Select and Wire switch the canvas tool and show it, following the V,
    /// W and Esc keys; Probe opens its frame; hover and tool changes move no focus and paint
    /// the sheet 0 times (UB3, UINV2, UG15).
    #[gpui::test]
    fn ud23_tools_follow_clicks_and_keys_without_sheet_paints(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        // A tool change redraws the overlay, whose parent `SheetCanvas` then renders too; the
        // static sheet is what must not paint (INV11).
        let static_paints = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let overlay = h.canvas.read(cx).overlay().expect("overlay").read(cx);
                overlay.sheet_paint_count(cx)
            })
        };
        to_mouse(&h, cx);
        move_to(cx, "toolbar-place.select");
        let paints = static_paints(cx);
        click_on(cx, "toolbar-place.wire");
        assert_eq!(tool(&h, cx), Tool::Wire);
        assert_eq!(toolbar_tool(&h, cx), Some(ToolbarTool::Wire));
        click_on(cx, "toolbar-place.select");
        assert_eq!(tool(&h, cx), Tool::Select);
        assert_eq!(toolbar_tool(&h, cx), Some(ToolbarTool::Select));
        for control in toolbar_controls() {
            move_to(cx, &control);
        }
        assert_eq!(static_paints(cx), paints, "UB3");
        assert!(h.sheet_focused(cx), "UG15: presses move no focus");

        for (key, expected) in [
            ("w", ToolbarTool::Wire),
            ("v", ToolbarTool::Select),
            ("w", ToolbarTool::Wire),
            ("escape", ToolbarTool::Select),
        ] {
            keys(cx, key);
            assert_eq!(toolbar_tool(&h, cx), Some(expected), "{key}");
            // The frame the key itself caused, with no further draw, shows the tool as active.
            for (id, tool) in [
                ("toolbar-place.select", ToolbarTool::Select),
                ("toolbar-place.wire", ToolbarTool::Wire),
            ] {
                let area = bounds(cx, &format!("{id}-fill"));
                let raised = cx.update(|window, cx| {
                    let raised = gpui::Background::from(theme::color(theme::theme(cx).bg_raised));
                    let scale = window.scale_factor();
                    window.rendered_scene().quads.iter().any(|quad| {
                        quad.background == raised
                            && (quad.bounds.origin.x.0 - f32::from(area.left()) * scale).abs() < 0.5
                            && (quad.bounds.origin.y.0 - f32::from(area.top()) * scale).abs() < 0.5
                    })
                });
                assert_eq!(raised, tool == expected, "{key}: {id} drawn active");
            }
        }

        // The tool shown is the active tab's own (UINV8).
        keys(cx, "w ctrl-n");
        assert_eq!(toolbar_tool(&h, cx), Some(ToolbarTool::Select), "new tab");
        keys(cx, "ctrl-shift-tab");
        assert_eq!(toolbar_tool(&h, cx), Some(ToolbarTool::Wire), "first tab");
        keys(cx, "v");
        assert_eq!(toolbar_tool(&h, cx), Some(ToolbarTool::Select));

        click_on(cx, "toolbar-window.instrument.probe");
        let layer = cx.update(|_, cx| h.workspace.read(cx).instrument_layer().unwrap().clone());
        assert!(cx.update(|_, cx| {
            layer
                .read(cx)
                .is_open(crate::actions::InstrumentKind::Probe)
        }));
    }

    /// UINV20: buttons of a group touch, so no point between them is dead, and their fills are
    /// at least 2 px apart. The hover fill is really drawn beside each kind of active button.
    #[gpui::test]
    fn uinv20_neighbouring_fills_never_touch(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let strip: Vec<String> = PLACE_CATEGORIES
            .map(|c| format!("toolbar-place-{}", c.id))
            .to_vec();
        let groups = ToolbarGroup::ALL.map(|group| {
            toolbar_actions(group)
                .into_iter()
                .filter(|spec| spec.id != "simulate.run")
                .map(|spec| action_selector(spec.id))
                .collect::<Vec<_>>()
        });
        for scale in [1.0, 1.25, 1.5] {
            cx.simulate_scale_factor_change(scale);
            cx.run_until_parked();
            for group in groups.iter().chain([&strip]) {
                for pair in group.windows(2) {
                    let gap = bounds(cx, &pair[1]).left() - bounds(cx, &pair[0]).right();
                    assert!(
                        gap.abs() <= px(0.01),
                        "{scale} {pair:?}: dead space {gap:?}"
                    );
                    let fills = bounds(cx, &format!("{}-fill", pair[1])).left()
                        - bounds(cx, &format!("{}-fill", pair[0])).right();
                    assert!(fills >= px(2.0), "{scale} {pair:?}: fills {fills:?} apart");
                }
            }
        }

        // Quads of the frame that fill exactly a button's drawn area with `token`.
        cx.simulate_scale_factor_change(1.0);
        cx.run_until_parked();
        let filled = |cx: &mut VisualTestContext, id: &str, token: omnia_theme::Rgba| {
            let area = bounds(cx, &format!("{id}-fill"));
            let color = gpui::Background::from(theme::color(token));
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.rendered_scene().quads.iter().any(|quad| {
                    quad.background == color
                        && (quad.bounds.origin.x.0 - f32::from(area.left())).abs() < 0.5
                        && (quad.bounds.origin.y.0 - f32::from(area.top())).abs() < 0.5
                        && (quad.bounds.size.width.0 - f32::from(area.size.width)).abs() < 0.5
                })
            })
        };
        let (raised, inset) = cx.update(|_, cx| {
            let active = theme::theme(cx);
            (active.bg_raised, active.bg_inset)
        });
        to_mouse(&h, cx);
        click_on(cx, "toolbar-view.spreadsheet");
        for (on, neighbours) in [
            ("toolbar-place.select", &["toolbar-place.wire"][..]),
            (
                "toolbar-view.spreadsheet",
                &["toolbar-view.toolbox", "toolbar-view.results"][..],
            ),
        ] {
            for neighbour in neighbours {
                move_to(cx, neighbour);
                assert!(filled(cx, on, raised), "{on} is active");
                assert!(filled(cx, neighbour, inset), "{neighbour} is hovered");
            }
        }
    }

    /// UB3, UINV2: scrolling the overflowing tabs, by chevron or wheel, never paints the
    /// sheet.
    #[gpui::test]
    fn utc_small_tab_scrolling_never_paints_the_sheet(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        for _ in 0..11 {
            keys(cx, "ctrl-n");
        }
        resize(cx, 960.0, 600.0);
        to_mouse(&h, cx);
        move_to(cx, chevron_selector(false));
        let strip = cx.update(|_, cx| h.workspace.read(cx).tab_strip().unwrap().clone());
        let offset = |cx: &mut VisualTestContext| cx.update(|_, cx| strip.read(cx).scroll_offset());
        let start = offset(cx);
        assert!(
            start > 0.0,
            "the last tab is active, so the tabs start scrolled"
        );
        let paints = h.sheet_paints(cx);
        click_on(cx, chevron_selector(false));
        assert!(offset(cx) < start);
        click_on(cx, chevron_selector(true));
        let over_tabs = bounds(cx, "tab-scroll").center();
        cx.simulate_event(ScrollEvent {
            position: over_tabs,
            delta: ScrollDelta::Pixels(point(px(300.0), px(0.0))),
            ..Default::default()
        });
        cx.run_until_parked();
        assert_eq!(h.sheet_paints(cx) - paints, 0);
    }

    /// UK4, UD12: all three sheet instruments fit at minimum height without scrolling.
    #[gpui::test]
    fn utc_small_instruments_strip_fits_all_sheet_instruments(cx: &mut TestAppContext) {
        let (_h, cx) = open(cx);
        resize(cx, 960.0, 600.0);
        let strip = bounds(cx, "instruments-strip");
        for (kind, _, _) in SHEET_INSTRUMENTS {
            let item = bounds(cx, &item_selector(kind));
            assert!(
                item.top() >= strip.top() && item.bottom() <= strip.bottom(),
                "{kind:?} {item:?} inside {strip:?}"
            );
        }
    }
}
