//! Workspace toolbar (UK3, UD3, UD19, UINV5).
//!
//! The file, edit and zoom groups and the run controls are generated from the
//! single action registry ([`crate::actions::ACTIONS`]) through
//! [`crate::actions::toolbar_actions`]; no label, icon or shortcut is written
//! here for a registered action. The place strip and the "In use" picker are
//! the [`PartPicker`] view (U4.2), embedded with `.cached(..)` so its popovers
//! and its part count never re-render the toolbar. The analysis picker, Run, Pause, Stop and the simulation-time pill
//! render the UD19 unavailable state while `CommandState::sim` is
//! [`SimState::Unavailable`].
//!
//! The toolbar is its own view, embedded with `.cached(..)` by its parent
//! (U1.7). It observes the per-window [`CommandState`] entity and notifies
//! itself only when a value it actually shows changes: the `enabled` /
//! `checked` result of every registry toolbar action, the analysis picker's
//! enabled state, and the simulation state behind the time pill. Flipping a
//! `CommandState` field the toolbar does not show (`tab_count`, the dock
//! toggles, `theme`, `canvas_edits.delete`, `canvas_edits.place`, ...) never
//! re-renders it; `canvas_edits.place` is the picker's to show.
//!
//! The analysis picker never moves GPUI focus (UQ14, U1.5): its trigger suppresses mouse-down
//! focus, its open popover becomes the window's key target (`KeyTarget::Popover`), so Esc
//! closes it wherever focus is, and a click outside it that lands outside the trigger is
//! consumed, so the sheet below never takes focus from that press.
//!
//! Below the width that holds everything, the toolbar gives way right to left in UD12's order
//! ([`ToolbarOverflow`]): the place strip collapses into one "Place" popover button, then the
//! "In use" picker moves into it, then the zoom group moves into a "Zoom" popover button. The
//! analysis picker, the run controls and the time pill stay. The popover buttons follow the
//! analysis picker's rules above. The step is chosen from the width the toolbar is laid out at,
//! in that same frame (`fit_to_size`); a popover whose trigger a resize removes is closed, and
//! GPUI focus held by a removed control moves to the control that replaced it, just after that
//! frame.

use super::tab_order;
use crate::actions::{
    AcSweepAnalysis, ActionSpec, AnalysisChoice, CommandState, CycleSimEngine, DcOpAnalysis,
    DcSweepAnalysis, PlacePart, SimState, ToolbarGroup, TransientAnalysis, action_spec,
    place_part_enabled, toolbar_actions,
};
use crate::key_target::{KeyTarget, KeyTargetRouter, Nav, PopoverId};
use crate::keymap;
use crate::parts::PartPicker;
use crate::parts::picker::{
    PART_PICKER_WIDTH, PICKER_HEADER_HEIGHT, PICKER_POPOVER_RADIUS, PICKER_ROW_HEIGHT,
    PICKER_ROW_HEIGHT_COMPACT, PICKER_SYMBOL_SIZE, PickerPopover,
};
use crate::theme::{self, ThemeObserver};
use crate::widgets::button::{
    BUTTON_GROUP_GAP, BUTTON_GROUP_PADDING, ICON_BUTTON_SIZE, no_pointer_focus,
};
use crate::widgets::{
    ButtonGroup, Icon, IconButton, Popover, PopoverCloseEvent, PopoverCloseReason, TextButton,
};
use gpui::{
    AnyElement, App, Bounds, Context, Div, Entity, FocusHandle, FontWeight, IntoElement,
    KeyDownEvent, MouseButton, OperatingSystem, Pixels, Render, Role, ScrollHandle, SharedString,
    Size, Stateful, StyleRefinement, Subscription, WeakEntity, Window, canvas, div, point,
    prelude::*, px, svg,
};
use omnia_doc::SymbolId;
use omnia_symbols::SymbolLibrary;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

/// Toolbar height (UK3).
pub const TOOLBAR_HEIGHT: f32 = 50.0;
/// Horizontal gap between toolbar groups (UK3).
pub const TOOLBAR_GROUP_GAP: f32 = 8.0;
/// Space before the place strip, holding the divider (UK3).
pub const PLACE_STRIP_LEADING: f32 = 14.0;
/// Place-strip divider size (UK3: 1x22).
pub const DIVIDER_WIDTH: f32 = 1.0;
/// Place-strip divider height (UK3: 1x22).
pub const DIVIDER_HEIGHT: f32 = 22.0;
/// Placement-strip icon size (UK3, U6.1 concept B): 22 px inside the
/// unchanged `ICON_BUTTON_SIZE` buttons; every other toolbar icon stays 18.
pub const PLACE_ICON_SIZE: f32 = 22.0;
/// "In use" picker width (UK3).
pub const IN_USE_PICKER_WIDTH: f32 = 116.0;
/// Analysis picker width (UK3).
pub const ANALYSIS_PICKER_WIDTH: f32 = 118.0;
/// Width of the analysis dropdown, wider than its trigger like the part dropdowns (concept E).
pub const ANALYSIS_POPOVER_WIDTH: f32 = 224.0;
/// Run-controls group width (UK3).
pub const RUN_CONTROLS_WIDTH: f32 = 136.0;
/// Run button size inside the run-controls group (UK3: 60x28).
pub const RUN_BUTTON_WIDTH: f32 = 60.0;
/// Run button height inside the run-controls group (UK3: 60x28).
pub const RUN_BUTTON_HEIGHT: f32 = 28.0;
/// Simulation-time pill size (UK3: 74x24, radius 12).
pub const TIME_PILL_WIDTH: f32 = 74.0;
/// Simulation-time pill height (UK3: 74x24, radius 12).
pub const TIME_PILL_HEIGHT: f32 = 24.0;
/// Simulation-time pill corner radius (UK3: 74x24, radius 12).
pub const TIME_PILL_RADIUS: f32 = 12.0;
/// Picker and group height (UK3 groups are 34 high).
pub const PICKER_HEIGHT: f32 = 34.0;
/// Toolbar inset from the window's left and right edges (mockup).
pub const TOOLBAR_PADDING_X: f32 = 10.0;
/// Width of the "Place" button the place strip collapses into (UD12; chosen).
pub const PLACE_BUTTON_WIDTH: f32 = 80.0;
/// Width of the "Zoom" button the zoom group collapses into (UD12; chosen).
pub const ZOOM_BUTTON_WIDTH: f32 = 80.0;
/// Width of the "Place" and "Zoom" overflow popovers (chosen).
pub const OVERFLOW_POPOVER_WIDTH: f32 = 220.0;
/// Tallest an overflow popover's row list grows before it scrolls: with its title it stays
/// below the toolbar and inside the UK1 960x600 window (chosen).
pub const OVERFLOW_LIST_MAX_HEIGHT: f32 = 440.0;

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

/// The twelve place-strip categories in mockup order (UK3, U4.2, Study A `Place parts`).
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
/// The "Place" overflow popover's key target while open (UD12, UQ14).
pub const PLACE_OVERFLOW_POPOVER: PopoverId = PopoverId("toolbar-place-overflow");
/// The key target of the "In use" popover the toolbar draws once the place strip has collapsed.
pub const IN_USE_OVERFLOW_POPOVER: PopoverId = PopoverId("toolbar-in-use-overflow");
/// The "Zoom" overflow popover's key target while open (UD12, UQ14).
pub const ZOOM_OVERFLOW_POPOVER: PopoverId = PopoverId("toolbar-zoom-overflow");

/// Which toolbar picker popover is open, if any (UD4: the toolbar owns it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarPicker {
    Analysis,
    /// The "Place" button's list of categories (UD12).
    Place,
    /// The "In use" list while the place strip is collapsed and the picker is not (UD12).
    InUse,
    /// The "Zoom" button's list of zoom actions (UD12).
    Zoom,
}

impl ToolbarPicker {
    const COUNT: usize = 4;

    const fn popover_id(self) -> PopoverId {
        match self {
            Self::Analysis => ANALYSIS_POPOVER,
            Self::Place => PLACE_OVERFLOW_POPOVER,
            Self::InUse => IN_USE_OVERFLOW_POPOVER,
            Self::Zoom => ZOOM_OVERFLOW_POPOVER,
        }
    }
}

/// How far the toolbar has given way, in UD12's order. Each step includes the ones before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ToolbarOverflow {
    /// Everything is shown.
    None,
    /// The place strip is one "Place" popover button.
    PlaceStrip,
    /// The "In use" picker is inside the "Place" popover.
    InUsePicker,
    /// The zoom group is a "Zoom" popover button.
    ZoomGroup,
}

impl ToolbarOverflow {
    /// Every step, in the order the toolbar takes them.
    pub const ALL: [Self; 4] = [
        Self::None,
        Self::PlaceStrip,
        Self::InUsePicker,
        Self::ZoomGroup,
    ];

    /// The narrowest toolbar that holds this step with at least [`TOOLBAR_GROUP_GAP`] between
    /// the left controls and the analysis picker.
    pub fn min_width(self) -> f32 {
        let file_and_edit = registry_group_width(ToolbarGroup::File)
            + TOOLBAR_GROUP_GAP
            + registry_group_width(ToolbarGroup::Edit);
        let zoom = if self >= Self::ZoomGroup {
            ZOOM_BUTTON_WIDTH
        } else {
            registry_group_width(ToolbarGroup::Zoom)
        };
        let place = match self {
            Self::None => PART_PICKER_WIDTH,
            Self::PlaceStrip => PLACE_BUTTON_WIDTH + TOOLBAR_GROUP_GAP + IN_USE_PICKER_WIDTH,
            Self::InUsePicker | Self::ZoomGroup => PLACE_BUTTON_WIDTH,
        };
        let place = if self < Self::InUsePicker {
            place + TOOLBAR_GROUP_GAP + registry_group_width(ToolbarGroup::Component)
        } else {
            place
        };
        let simulation = ANALYSIS_PICKER_WIDTH
            + TOOLBAR_GROUP_GAP
            + RUN_CONTROLS_WIDTH
            + TOOLBAR_GROUP_GAP
            + TIME_PILL_WIDTH;
        2.0 * TOOLBAR_PADDING_X
            + file_and_edit
            + TOOLBAR_GROUP_GAP
            + zoom
            + PLACE_STRIP_LEADING
            + place
            + TOOLBAR_GROUP_GAP
            + simulation
    }

    /// The first step, in UD12's order, that fits a toolbar `width` wide; the last step when
    /// none does (below the UK1 minimum window, which is not supported).
    pub fn for_width(width: f32) -> Self {
        Self::ALL
            .into_iter()
            .find(|step| step.min_width() <= width)
            .unwrap_or(Self::ZoomGroup)
    }
}

/// The width of a UK3 button group holding `group`'s registry actions.
fn registry_group_width(group: ToolbarGroup) -> f32 {
    let buttons = toolbar_actions(group).len() as f32;
    buttons * ICON_BUTTON_SIZE
        + (buttons - 1.0).max(0.0) * BUTTON_GROUP_GAP
        + 2.0 * BUTTON_GROUP_PADDING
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

/// The page the "Place" popover shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlacePage {
    Categories,
    /// The symbols of `PLACE_CATEGORIES[index]`.
    Category(usize),
    InUse,
}

/// What choosing an overflow popover row does.
#[derive(Clone, Copy)]
enum RowAction {
    Category(usize),
    InUseList,
    Back,
    Place(SymbolId),
    Registry(&'static ActionSpec),
}

/// The glyph at the start of an overflow row (concept E rows).
#[derive(Clone, Copy)]
enum RowGlyph {
    /// A named UI icon, such as a place-category or zoom glyph.
    Icon(&'static str),
    /// A part's own library symbol thumbnail.
    Symbol(&'static str),
    /// The "Back" arrow.
    Back,
}

/// One row of an overflow popover.
struct OverflowRow {
    id: String,
    label: String,
    enabled: bool,
    action: RowAction,
    glyph: Option<RowGlyph>,
    /// Quiet text after the label, such as an "In use" count.
    trailing: Option<String>,
}

/// Moves a row highlight one step through the enabled rows, wrapping; `None` when no row is
/// enabled (UD2: a disabled row is skipped).
fn step_row(rows: &[OverflowRow], current: Option<usize>, forward: bool) -> Option<usize> {
    let count = rows.len();
    let start = match (current, forward) {
        (Some(row), true) => row + 1,
        (Some(row), false) => row + count.saturating_sub(1),
        (None, true) => 0,
        (None, false) => count.saturating_sub(1),
    };
    (0..count)
        .map(|step| {
            if forward {
                (start + step) % count
            } else {
                (start + count - step) % count
            }
        })
        .find(|&row| rows[row].enabled)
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
}

impl ShownState {
    fn from_state(state: &CommandState) -> Self {
        let buttons = [
            ToolbarGroup::File,
            ToolbarGroup::Edit,
            ToolbarGroup::Zoom,
            ToolbarGroup::Component,
            ToolbarGroup::Sim,
        ]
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
        }
    }
}

/// The workspace toolbar view (UK3). Embed with `.cached(..)` (UD4).
pub struct Toolbar {
    state: Entity<CommandState>,
    shown: ShownState,
    picker: Entity<PartPicker>,
    open_picker: Option<ToolbarPicker>,
    /// Set when a popover closed on this very press (click-outside fires on
    /// mouse-down before the trigger's own handler); the trigger press that
    /// closed it must not reopen it. Cleared on the next executor tick.
    suppress_press: Option<ToolbarPicker>,
    action_focus: HashMap<&'static str, FocusHandle>,
    analysis_focus: FocusHandle,
    /// The "Place" and "Zoom" overflow buttons (UD12). The "In use" button the toolbar draws
    /// while collapsed tracks the part picker's own "In use" handle.
    place_focus: FocusHandle,
    zoom_focus: FocusHandle,
    /// The keyboard-highlighted row of the analysis popover: the [`AnalysisChoice::ALL`] rows
    /// first, then the two engine rows. `None` until an arrow key or Tab moves it, so a
    /// freshly opened list shows only hover and checks and Enter chooses nothing.
    analysis_highlight: Option<usize>,
    /// The analysis-popover row pressed with the mouse; it is chosen on release over the same
    /// row (UG16).
    pressed_analysis_row: Option<usize>,
    /// The id of the overflow-popover row pressed with the mouse; it is chosen on release over
    /// the same row (UG16). Held by id, not position, and cleared when the page changes, so a
    /// press can never complete on a different row that took its place.
    pressed_overflow_row: Option<String>,
    /// How far the toolbar had given way at its last render (UD12).
    overflow: ToolbarOverflow,
    place_page: PlacePage,
    /// The keyboard-highlighted row of the open overflow popover (UQ14: rows take no focus).
    row_highlight: Option<usize>,
    row_scroll: ScrollHandle,
    /// [`place_part_enabled`], which the "Place" and "In use" popover rows show.
    place_enabled: bool,
    /// The window's key-target router while a popover is open.
    router: Option<WeakEntity<KeyTargetRouter>>,
    /// Each popover trigger's bounds, recorded at prepaint (click-outside on it is a press).
    trigger_bounds: [Rc<Cell<Bounds<Pixels>>>; ToolbarPicker::COUNT],
    renders: u64,
    _state_subscription: Subscription,
    _picker_subscription: Subscription,
    theme_observer: ThemeObserver,
}

impl Toolbar {
    /// Creates the toolbar observing `state`, the per-window command state.
    pub fn new(state: Entity<CommandState>, cx: &mut Context<Self>) -> Self {
        let shown = ShownState::from_state(state.read(cx));
        let place_enabled = place_part_enabled(state.read(cx));
        let subscription = cx.observe(&state, |this, entity, cx| {
            let next = ShownState::from_state(entity.read(cx));
            let place_enabled = place_part_enabled(entity.read(cx));
            // The place flag is drawn here only on the rows of an open overflow popover.
            let rows_changed = place_enabled != this.place_enabled
                && matches!(
                    this.open_picker,
                    Some(ToolbarPicker::Place | ToolbarPicker::InUse)
                );
            this.place_enabled = place_enabled;
            if next != this.shown || rows_changed {
                this.shown = next;
                cx.notify();
            }
        });
        let picker = cx.new(|cx| PartPicker::new(state.clone(), SymbolLibrary::builtin(), cx));
        // While the part picker is not mounted, the toolbar draws its "In use" data.
        let picker_subscription = cx.observe(&picker, |this, picker, cx| {
            if this.overflow == ToolbarOverflow::None {
                return;
            }
            let lists_in_use = this.open_picker == Some(ToolbarPicker::InUse)
                || (this.open_picker == Some(ToolbarPicker::Place)
                    && this.place_page == PlacePage::InUse);
            if lists_in_use {
                this.row_highlight = None;
            }
            if this.open_picker == Some(ToolbarPicker::InUse) && picker.read(cx).in_use_total() == 0
            {
                this.dismiss_popover(cx);
            }
            cx.notify();
        });
        let mut action_focus = HashMap::new();
        for group in [
            ToolbarGroup::File,
            ToolbarGroup::Edit,
            ToolbarGroup::Zoom,
            ToolbarGroup::Component,
            ToolbarGroup::Sim,
        ] {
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
            picker,
            open_picker: None,
            suppress_press: None,
            action_focus,
            analysis_focus: cx
                .focus_handle()
                .tab_index(tab_order::TOOLBAR_ANALYSIS)
                .tab_stop(true),
            place_focus: cx
                .focus_handle()
                .tab_index(tab_order::TOOLBAR_PLACE_STRIP)
                .tab_stop(true),
            zoom_focus: cx
                .focus_handle()
                .tab_index(tab_order::TOOLBAR_ZOOM)
                .tab_stop(true),
            analysis_highlight: None,
            pressed_analysis_row: None,
            pressed_overflow_row: None,
            overflow: ToolbarOverflow::None,
            place_page: PlacePage::Categories,
            row_highlight: None,
            row_scroll: ScrollHandle::new(),
            place_enabled,
            router: None,
            trigger_bounds: std::array::from_fn(|_| Rc::new(Cell::new(Bounds::default()))),
            renders: 0,
            _state_subscription: subscription,
            _picker_subscription: picker_subscription,
        }
    }

    /// Focus handle of the toolbar control for registry action `id`, if present (`UINV12`).
    pub fn action_focus(&self, id: &str) -> Option<&FocusHandle> {
        self.action_focus.get(id)
    }

    /// Focus handle of the analysis picker trigger (`UINV12`).
    pub fn analysis_focus(&self) -> &FocusHandle {
        &self.analysis_focus
    }

    /// Focus handle of the "Place" overflow button (UD12, `UINV12`).
    pub fn place_focus(&self) -> &FocusHandle {
        &self.place_focus
    }

    /// Focus handle of the "Zoom" overflow button (UD12, `UINV12`).
    pub fn zoom_focus(&self) -> &FocusHandle {
        &self.zoom_focus
    }

    /// How far the toolbar had given way when it last rendered (UD12).
    pub fn overflow(&self) -> ToolbarOverflow {
        self.overflow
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
    /// (UD19, UD4, UD12). The open popover becomes the key target; GPUI focus does not move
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
        self.place_page = PlacePage::Categories;
        self.row_highlight = None;
        self.row_scroll.set_offset(point(px(0.0), px(0.0)));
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
        self.pressed_overflow_row = None;
        self.row_highlight = None;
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
        if self.trigger_bounds[popover as usize]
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
            Some(_) => self.nav_rows(nav, window, cx),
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

    /// Keys in an overflow popover: arrows and Tab move over the enabled rows, Enter chooses,
    /// Right enters a list, Left goes back, and Esc closes one level (UD2).
    fn nav_rows(&mut self, nav: Nav, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.overflow_rows(cx);
        let nested = self.open_picker == Some(ToolbarPicker::Place)
            && self.place_page != PlacePage::Categories;
        let highlighted = self
            .row_highlight
            .and_then(|row| rows.get(row))
            .filter(|row| row.enabled)
            .map(|row| row.action);
        match nav {
            Nav::Cancel if nested => self.back(true, cx),
            Nav::Cancel => self.dismiss_popover(cx),
            Nav::Down | Nav::Next | Nav::Up | Nav::Prev => {
                let forward = matches!(nav, Nav::Down | Nav::Next);
                let next = step_row(&rows, self.row_highlight, forward);
                if next != self.row_highlight {
                    self.row_highlight = next;
                    if let Some(row) = next {
                        self.row_scroll.scroll_to_item(row);
                    }
                    cx.notify();
                }
            }
            Nav::Confirm => {
                if let Some(action) = highlighted {
                    self.activate_row(action, true, window, cx);
                }
            }
            Nav::Right => {
                if let Some(action @ (RowAction::Category(_) | RowAction::InUseList)) = highlighted
                {
                    self.activate_row(action, true, window, cx);
                }
            }
            Nav::Left => {
                if nested {
                    self.back(true, cx);
                }
            }
        }
    }

    /// The rows of the open overflow popover, in display order.
    fn overflow_rows(&self, cx: &Context<Self>) -> Vec<OverflowRow> {
        let state = self.state.read(cx);
        let picker = self.picker.read(cx);
        let place_enabled = place_part_enabled(state);
        let back = || OverflowRow {
            id: "toolbar-place-row-back".to_owned(),
            label: "Back".to_owned(),
            enabled: true,
            action: RowAction::Back,
            glyph: Some(RowGlyph::Back),
            trailing: None,
        };
        let in_use_rows = || {
            picker.in_use().iter().map(move |entry| OverflowRow {
                id: format!("toolbar-in-use-symbol-{}", entry.symbol.0),
                label: entry.label.to_owned(),
                enabled: place_enabled,
                action: RowAction::Place(entry.symbol),
                glyph: Some(RowGlyph::Symbol(entry.name)),
                trailing: Some(format!("× {}", entry.count)),
            })
        };
        match (self.open_picker, self.place_page) {
            (Some(ToolbarPicker::Place), PlacePage::Categories) => {
                let mut rows: Vec<OverflowRow> = PLACE_CATEGORIES
                    .iter()
                    .enumerate()
                    .map(|(index, category)| OverflowRow {
                        id: format!("toolbar-place-row-{}", category.id),
                        label: category.label.to_owned(),
                        enabled: !picker.category(index).is_empty(),
                        action: RowAction::Category(index),
                        glyph: Some(RowGlyph::Icon(category.icon)),
                        trailing: None,
                    })
                    .collect();
                if self.overflow >= ToolbarOverflow::InUsePicker {
                    rows.push(OverflowRow {
                        id: "toolbar-place-row-in-use".to_owned(),
                        label: "In use".to_owned(),
                        enabled: picker.in_use_total() > 0,
                        action: RowAction::InUseList,
                        glyph: Some(RowGlyph::Icon("stack-2")),
                        trailing: Some(picker.in_use_total().to_string()),
                    });
                }
                rows
            }
            (Some(ToolbarPicker::Place), PlacePage::Category(index)) => std::iter::once(back())
                .chain(picker.category(index).iter().map(|entry| OverflowRow {
                    id: format!("toolbar-place-symbol-{}", entry.symbol.0),
                    label: entry.label.to_owned(),
                    enabled: place_enabled,
                    action: RowAction::Place(entry.symbol),
                    glyph: Some(RowGlyph::Symbol(entry.name)),
                    trailing: None,
                }))
                .collect(),
            (Some(ToolbarPicker::Place), PlacePage::InUse) => {
                std::iter::once(back()).chain(in_use_rows()).collect()
            }
            (Some(ToolbarPicker::InUse), _) => in_use_rows().collect(),
            (Some(ToolbarPicker::Zoom), _) => toolbar_actions(ToolbarGroup::Zoom)
                .into_iter()
                .map(|spec| OverflowRow {
                    id: format!("toolbar-zoom-row-{}", spec.id),
                    label: spec.label.to_owned(),
                    enabled: (spec.enabled)(state),
                    action: RowAction::Registry(spec),
                    glyph: spec.icon.map(RowGlyph::Icon),
                    trailing: None,
                })
                .collect(),
            (Some(ToolbarPicker::Analysis) | None, _) => Vec::new(),
        }
    }

    /// Chooses an overflow row: opens its list, or closes the popover and dispatches.
    fn activate_row(
        &mut self,
        action: RowAction,
        keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = *self.state.read(cx);
        match action {
            RowAction::Category(index) => {
                self.show_page(PlacePage::Category(index), keyboard, cx);
            }
            RowAction::InUseList => self.show_page(PlacePage::InUse, keyboard, cx),
            RowAction::Back => self.back(keyboard, cx),
            RowAction::Place(symbol) => {
                // Re-check `enabled` first (UINV5): the flag may have flipped since the draw.
                if place_part_enabled(&state) {
                    self.dismiss_popover(cx);
                    window.dispatch_action(Box::new(PlacePart { symbol }), cx);
                }
            }
            RowAction::Registry(spec) => {
                if (spec.enabled)(&state) {
                    self.dismiss_popover(cx);
                    window.dispatch_action((spec.build)(), cx);
                }
            }
        }
    }

    /// Shows a page of the "Place" popover; by keyboard its first enabled row is highlighted.
    fn show_page(&mut self, page: PlacePage, keyboard: bool, cx: &mut Context<Self>) {
        self.place_page = page;
        self.pressed_overflow_row = None;
        self.row_highlight = None;
        self.row_scroll.set_offset(point(px(0.0), px(0.0)));
        if keyboard {
            let rows = self.overflow_rows(cx);
            // Skip "Back" on a list page unless it is the only enabled row.
            self.row_highlight = step_row(&rows, Some(0), true);
        }
        cx.notify();
    }

    /// Returns from a list to the categories; by keyboard the list's own row is highlighted.
    fn back(&mut self, keyboard: bool, cx: &mut Context<Self>) {
        let from = match self.place_page {
            PlacePage::Categories => return,
            PlacePage::Category(index) => index,
            PlacePage::InUse => PLACE_CATEGORIES.len(),
        };
        self.place_page = PlacePage::Categories;
        self.pressed_overflow_row = None;
        self.row_highlight = keyboard.then_some(from);
        self.row_scroll.set_offset(point(px(0.0), px(0.0)));
        if keyboard {
            self.row_scroll.scroll_to_item(from);
        }
        cx.notify();
    }

    /// Adopts the step the current width calls for (UD12). The cleanup runs after this frame:
    /// moving focus and closing popovers are not render-time work.
    fn set_overflow(
        &mut self,
        overflow: ToolbarOverflow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overflow != overflow {
            self.overflow = overflow;
            cx.defer_in(window, Self::settle_overflow);
        }
    }

    /// Closes popovers whose trigger a resize removed or changed, and moves GPUI focus from a
    /// removed control to the one that replaced it, so no key is lost (UINV12, UG18).
    fn settle_overflow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .open_picker
            .is_some_and(|popover| popover != ToolbarPicker::Analysis)
        {
            self.dismiss_popover(cx);
        }
        let step = self.overflow;
        if step != ToolbarOverflow::None {
            self.picker
                .update(cx, |picker, cx| picker.close_popover(cx));
        }
        let picker = self.picker.read(cx);
        let category_focused = (0..PLACE_CATEGORIES.len()).any(|index| {
            picker
                .trigger_focus(PickerPopover::Category(index))
                .is_focused(window)
        });
        let in_use_focused = picker
            .trigger_focus(PickerPopover::InUse)
            .is_focused(window);
        let zoom_actions = toolbar_actions(ToolbarGroup::Zoom);
        let zoom_action_focused = zoom_actions
            .iter()
            .any(|spec| self.action_focus[spec.id].is_focused(window));
        let place_hidden = (category_focused && step >= ToolbarOverflow::PlaceStrip)
            || ((in_use_focused || self.action_focus["tools.create_component"].is_focused(window))
                && step >= ToolbarOverflow::InUsePicker);
        let replacement = if place_hidden {
            Some(self.place_focus.clone())
        } else if step == ToolbarOverflow::None && self.place_focus.is_focused(window) {
            Some(picker.trigger_focus(PickerPopover::Category(0)).clone())
        } else if zoom_action_focused && step >= ToolbarOverflow::ZoomGroup {
            Some(self.zoom_focus.clone())
        } else if step < ToolbarOverflow::ZoomGroup && self.zoom_focus.is_focused(window) {
            zoom_actions
                .first()
                .map(|spec| self.action_focus[spec.id].clone())
        } else {
            None
        };
        if let Some(handle) = replacement {
            window.focus(&handle, cx);
        }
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
        ToolbarGroup::Component => tab_order::TOOLBAR_IN_USE + 1,
        ToolbarGroup::Sim => tab_order::TOOLBAR_SIM,
    }
}

/// One registry icon button in a file/edit/zoom group (UK3).
fn registry_icon_button(
    spec: &'static ActionSpec,
    state: &CommandState,
    focus: &FocusHandle,
    tab_index: isize,
) -> IconButton {
    let enabled = (spec.enabled)(state);
    let button = IconButton::new(
        format!("toolbar-{}", spec.id),
        spec.icon.unwrap_or_default(),
    )
    .aria_label(spec.label)
    .focus_handle(focus)
    .tab_index(tab_index)
    .disabled(!enabled);
    // A checked toggle (Full Screen) exposes its pressed state (UD20).
    let button = if (spec.checked)(state) {
        button.toggled(true)
    } else {
        button
    };
    let tooltip = if spec.id == "tools.create_component" {
        "Create component"
    } else {
        spec.label
    };
    let button = match shortcut_for(spec) {
        Some(shortcut) => button.tooltip_with_shortcut(tooltip, Some(shortcut)),
        None => button.tooltip(tooltip),
    };
    button.on_click(move |_, window, cx| {
        window.dispatch_action((spec.build)(), cx);
    })
}

impl Toolbar {
    /// A UK3 group of registry icon buttons (`toolbar_actions` order).
    fn registry_group(
        &self,
        id: &'static str,
        label: &'static str,
        group: ToolbarGroup,
        state: &CommandState,
    ) -> ButtonGroup {
        let base = group_tab_base(group);
        let mut element = ButtonGroup::new(id).aria_label(label);
        for (index, spec) in toolbar_actions(group).into_iter().enumerate() {
            element = element.child(registry_icon_button(
                spec,
                state,
                &self.action_focus[spec.id],
                base + index as isize,
            ));
        }
        element
    }
}

/// A labelled popover button of an overflow step.
struct Dropdown<'a> {
    popover: ToolbarPicker,
    id: &'static str,
    label: SharedString,
    width: f32,
    focus: &'a FocusHandle,
    enabled: bool,
}

/// Records a popover trigger's bounds at prepaint.
fn record_bounds(cell: Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    canvas(move |area, _, _| cell.set(area), |_, _, _, _| {})
        .absolute()
        .size_full()
}

impl Toolbar {
    /// A labelled popover button of an overflow step (UD12), drawn and driven like the "In use"
    /// picker: it opens on mouse-down or Enter/Space and never takes focus from a pointer.
    fn dropdown_trigger(
        &self,
        button: Dropdown<'_>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let Dropdown {
            popover,
            id,
            label,
            width,
            focus,
            enabled,
        } = button;
        let active = theme::theme(cx);
        let open = self.open_picker == Some(popover);
        let focus_visible = enabled && focus.is_focused(window) && window.last_input_was_keyboard();
        let label_id: SharedString = format!("{id}-label").into();
        let label_selector = label_id.clone();
        let trigger = div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_expanded(open)
            .relative()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .justify_between()
            .w(px(width))
            .h(px(PICKER_HEIGHT))
            .px(px(12.0))
            .rounded(px(9.0))
            .bg(theme::color(active.bg_inset))
            .border_1()
            .border_color(theme::color(active.rule))
            .child(record_bounds(self.trigger_bounds[popover as usize].clone()))
            .child(
                div()
                    .id(label_id)
                    .debug_selector(move || label_selector.to_string())
                    .font_family("Inter")
                    .text_size(px(12.0))
                    // UQ1/UD20: `text/muted` and Gray `text/secondary` (4.43:1) both fail 4.5:1
                    // on `bg/inset`; use `text/primary`.
                    .text_color(theme::color(active.text_primary))
                    .child(label),
            )
            .child(Icon::new("chevron-down").size(px(16.0)).color(
                // UQ1/UD20: `text/muted` on `bg/inset` fails 3.0:1 in Gray; step up to
                // `text/secondary` (4.43:1).
                active.text_secondary,
            ))
            .when(focus_visible, |this| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .rounded(px(9.0))
                        .border_2()
                        .border_color(theme::color(active.focus_ring)),
                )
            });
        let trigger = no_pointer_focus(trigger).track_focus(&focus.clone().tab_stop(enabled));
        if !enabled {
            return trigger.cursor_default().aria_description("unavailable");
        }
        trigger
            .cursor_pointer()
            // Toggle on mouse-down, not click: the open popover's click-outside close fires
            // on mouse-down, so a click toggle would see the closed state and reopen it.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.press(popover, window, cx);
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if (key == "enter" || key == "space")
                    && !event.is_held
                    && !event.keystroke.modifiers.modified()
                {
                    cx.stop_propagation();
                    this.toggle(popover, window, cx);
                }
            }))
    }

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

    /// The popover of an overflow button, styled as a part dropdown (concept E): a header with
    /// the title over a list that scrolls when it is taller than [`OVERFLOW_LIST_MAX_HEIGHT`].
    fn overflow_popover(
        &self,
        popover: ToolbarPicker,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> Popover {
        let t = theme::theme(cx);
        let title: SharedString = match (popover, self.place_page) {
            (ToolbarPicker::Place, PlacePage::Category(index)) => PLACE_CATEGORIES[index].label,
            (ToolbarPicker::Place, PlacePage::InUse) | (ToolbarPicker::InUse, _) => "In use",
            (ToolbarPicker::Place, PlacePage::Categories) => "Place",
            (ToolbarPicker::Zoom, _) => "Zoom",
            (ToolbarPicker::Analysis, _) => "Analysis",
        }
        .into();
        let rows = self.overflow_rows(cx);
        // Part lists show their part count beside the title, as the part dropdowns do.
        // "In use" counts parts, not kinds, like the "In use" dropdown.
        let count = match (popover, self.place_page) {
            (ToolbarPicker::Place, PlacePage::InUse) | (ToolbarPicker::InUse, _) => {
                self.picker.read(cx).in_use_total()
            }
            _ => rows
                .iter()
                .filter(|row| matches!(row.action, RowAction::Place(_)))
                .count(),
        };
        let count_label = match count {
            0 => None,
            1 => Some("1 part".to_owned()),
            n => Some(format!("{n} parts")),
        };
        let mut list = div()
            .id("toolbar-overflow-rows")
            .debug_selector(|| "toolbar-overflow-rows".to_owned())
            .flex()
            .flex_col()
            .py(px(6.0))
            .max_h(px(OVERFLOW_LIST_MAX_HEIGHT))
            .overflow_y_scroll()
            .track_scroll(&self.row_scroll);
        for (index, row) in rows.into_iter().enumerate() {
            list = list.child(self.overflow_row(index, row, cx));
        }
        Popover::new(id)
            .aria_label(title.clone())
            .role(Role::Menu)
            .width(px(OVERFLOW_POPOVER_WIDTH))
            .radius(px(PICKER_POPOVER_RADIUS))
            .padding(px(0.0))
            .offset(point(px(0.0), px(4.0)))
            .on_close(
                cx.listener(move |this, event: &PopoverCloseEvent, window, cx| {
                    this.popover_closed(popover, event.reason, window, cx);
                }),
            )
            .child(
                div()
                    .flex_none()
                    .h(px(PICKER_HEADER_HEIGHT))
                    .px(px(16.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme::color(t.rule))
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.0))
                            .text_color(theme::color(t.text_primary))
                            .child(title),
                    )
                    .when_some(count_label, |header, count| {
                        header.child(
                            div()
                                .font_family("Inter")
                                .text_size(px(11.0))
                                .text_color(theme::color(t.text_secondary))
                                .child(count),
                        )
                    }),
            )
            .child(list)
    }

    /// One row of an overflow popover, styled as a one-line part-dropdown row (concept E):
    /// glyph, label, quiet trailing text and, for a row that opens a list, a chevron. Rows take
    /// no focus and activate on mouse-down/up, not `on_click` (UQ14, UG16).
    fn overflow_row(&self, index: usize, row: OverflowRow, cx: &mut Context<Self>) -> AnyElement {
        let t = theme::theme(cx);
        let OverflowRow {
            id,
            label,
            enabled,
            action,
            glyph,
            trailing,
        } = row;
        // A disabled row never shows the highlight.
        let highlighted = enabled && self.row_highlight == Some(index);
        let opens_list = matches!(action, RowAction::Category(_) | RowAction::InUseList);
        let ink = if enabled {
            t.text_primary
        } else {
            t.text_secondary
        };
        let selector = id.clone();
        let (pressed_id, released_id, abandoned_id) = (id.clone(), id.clone(), id.clone());
        let aria: SharedString = match &trailing {
            Some(trailing) => format!("{label} · {trailing}").into(),
            None => label.clone().into(),
        };
        let glyph_el = glyph.map(|glyph| match glyph {
            RowGlyph::Icon(name) => Icon::new(name)
                .size(px(PICKER_SYMBOL_SIZE))
                .color(ink)
                .into_any_element(),
            RowGlyph::Back => Icon::new("chevron-left")
                .size(px(16.0))
                .color(t.text_secondary)
                .into_any_element(),
            RowGlyph::Symbol(name) => svg()
                .path(crate::assets::symbol_thumb_path(name))
                .size(px(PICKER_SYMBOL_SIZE))
                .text_color(theme::color(ink))
                .into_any_element(),
        });
        no_pointer_focus(div().id(SharedString::from(id)))
            .debug_selector(move || selector)
            .role(Role::MenuItem)
            .aria_label(aria)
            .when(!enabled, |row| row.aria_description("unavailable"))
            .flex_none()
            .mx(px(6.0))
            .h(px(PICKER_ROW_HEIGHT_COMPACT))
            .pl(px(11.0))
            .pr(px(10.0))
            .rounded(px(7.0))
            .flex()
            .items_center()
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
                            this.pressed_overflow_row = Some(pressed_id.clone());
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            if this.pressed_overflow_row.take().as_ref() == Some(&released_id) {
                                this.activate_row(action, false, window, cx);
                            }
                        }),
                    )
                    // A release anywhere else abandons the press.
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, _| {
                            if this.pressed_overflow_row.as_ref() == Some(&abandoned_id) {
                                this.pressed_overflow_row = None;
                            }
                        }),
                    )
            })
            .child(
                div()
                    .size(px(PICKER_SYMBOL_SIZE))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(glyph_el),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family("Inter")
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(13.0))
                    .text_color(theme::color(ink))
                    .child(label),
            )
            .when_some(trailing, |row, trailing| {
                row.child(
                    div()
                        .flex_none()
                        .font_family("Inter")
                        .text_size(px(11.5))
                        .text_color(theme::color(t.text_secondary))
                        .child(trailing),
                )
            })
            .when(opens_list, |row| {
                row.child(
                    Icon::new("chevron-right")
                        .size(px(14.0))
                        .color(t.text_secondary),
                )
            })
            .into_any_element()
    }

    /// An overflow button with its popover while open.
    fn overflow_button(
        &self,
        popover: ToolbarPicker,
        trigger: Stateful<Div>,
        popover_id: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .relative()
            .flex_none()
            .child(trigger)
            .when(self.open_picker == Some(popover), |this| {
                this.child(self.overflow_popover(popover, popover_id, cx))
            })
    }

    /// The zoom group, or the "Zoom" button once it has collapsed (UD12).
    fn zoom_area(
        &self,
        state: &CommandState,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.overflow < ToolbarOverflow::ZoomGroup {
            return self
                .registry_group("toolbar-group-zoom", "View", ToolbarGroup::Zoom, state)
                .into_any_element();
        }
        let trigger = self.dropdown_trigger(
            Dropdown {
                popover: ToolbarPicker::Zoom,
                id: "toolbar-zoom-overflow",
                label: "Zoom".into(),
                width: ZOOM_BUTTON_WIDTH,
                focus: &self.zoom_focus,
                enabled: true,
            },
            window,
            cx,
        );
        self.overflow_button(
            ToolbarPicker::Zoom,
            trigger,
            "toolbar-zoom-overflow-popover",
            cx,
        )
        .into_any_element()
    }

    /// The place strip and "In use" picker (the cached part-picker view, U4.2, UD4), or what
    /// they have collapsed into (UD12).
    fn place_area(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if self.overflow == ToolbarOverflow::None {
            return self
                .picker
                .clone()
                .cached(
                    StyleRefinement::default()
                        .flex_none()
                        .w(px(PART_PICKER_WIDTH))
                        .h(px(PICKER_HEIGHT)),
                )
                .into_any_element();
        }
        let trigger = self.dropdown_trigger(
            Dropdown {
                popover: ToolbarPicker::Place,
                id: "toolbar-place",
                label: "Place".into(),
                width: PLACE_BUTTON_WIDTH,
                focus: &self.place_focus,
                enabled: true,
            },
            window,
            cx,
        );
        let area = div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .child(self.overflow_button(
                ToolbarPicker::Place,
                trigger,
                "toolbar-place-popover",
                cx,
            ));
        if self.overflow >= ToolbarOverflow::InUsePicker {
            return area.into_any_element();
        }
        let picker = self.picker.read(cx);
        let total = picker.in_use_total();
        let focus = picker.trigger_focus(PickerPopover::InUse).clone();
        let trigger = self.dropdown_trigger(
            Dropdown {
                popover: ToolbarPicker::InUse,
                id: "toolbar-in-use",
                label: format!("In use · {total}").into(),
                width: IN_USE_PICKER_WIDTH,
                focus: &focus,
                enabled: total > 0,
            },
            window,
            cx,
        );
        area.child(div().w(px(TOOLBAR_GROUP_GAP)).flex_none())
            .child(self.overflow_button(
                ToolbarPicker::InUse,
                trigger,
                "toolbar-in-use-popover",
                cx,
            ))
            .into_any_element()
    }
}

impl Render for Toolbar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        let toolbar = cx.entity();
        div()
            .id("toolbar")
            .debug_selector(|| "toolbar".to_owned())
            .role(Role::Toolbar)
            .aria_label("Toolbar")
            .w_full()
            .h(px(TOOLBAR_HEIGHT))
            .flex_none()
            .bg(theme::color(active.bg_panel))
            .child(fit_to_size(move |size, window, cx| {
                toolbar.update(cx, |toolbar, cx| toolbar.row(size, window, cx))
            }))
    }
}

impl Toolbar {
    /// The toolbar's controls, for the step a row of `size` calls for (UK3, UD12).
    fn row(
        &mut self,
        size: Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = theme::theme(cx);
        let overflow = ToolbarOverflow::for_width(f32::from(size.width));
        self.set_overflow(overflow, window, cx);
        let state = *self.state.read(cx);
        let sim_unavailable = state.sim == SimState::Unavailable;
        let analysis_spec = action_spec("simulate.transient");
        let analysis_enabled = analysis_spec.is_some_and(|spec| (spec.enabled)(&state));
        let engine_enabled =
            action_spec("simulate.engine").is_some_and(|spec| (spec.enabled)(&state));
        let analysis_focus_visible =
            self.analysis_focus.is_focused(window) && window.last_input_was_keyboard();

        // Run controls from the Sim registry group: Run is the primary text
        // button, Pause and Stop are icon buttons (UK3).
        let sim_specs = toolbar_actions(ToolbarGroup::Sim);
        let run_controls = {
            let mut group = div()
                .id("toolbar-run-controls")
                .debug_selector(|| "toolbar-run-controls".to_owned())
                .role(Role::Group)
                .aria_label("Simulation controls")
                .flex()
                .flex_row()
                .flex_none()
                .items_center()
                .w(px(RUN_CONTROLS_WIDTH))
                .h(px(PICKER_HEIGHT))
                .px(px(6.0))
                .gap(px(2.0))
                .rounded(px(9.0))
                .bg(theme::color(active.bg_inset));
            for (index, spec) in sim_specs.into_iter().enumerate() {
                let enabled = (spec.enabled)(&state);
                let focus = &self.action_focus[spec.id];
                let tab_index = tab_order::TOOLBAR_SIM + index as isize;
                if spec.id == "simulate.run" {
                    let button = TextButton::new(format!("toolbar-{}", spec.id), spec.label)
                        .primary()
                        .icon(spec.icon.unwrap_or_default())
                        .width(px(RUN_BUTTON_WIDTH))
                        .height(px(RUN_BUTTON_HEIGHT))
                        .aria_label(spec.label)
                        .focus_handle(focus)
                        .tab_index(tab_index)
                        .active((spec.checked)(&state))
                        .disabled(!enabled);
                    let button = if sim_unavailable {
                        button.tooltip(SIM_UNAVAILABLE_TOOLTIP)
                    } else {
                        button.tooltip(spec.label)
                    };
                    group = group.child(button.on_click(move |_, window, cx| {
                        window.dispatch_action((spec.build)(), cx);
                    }));
                } else {
                    let button = IconButton::new(
                        format!("toolbar-{}", spec.id),
                        spec.icon.unwrap_or_default(),
                    )
                    .aria_label(spec.label)
                    .focus_handle(focus)
                    .tab_index(tab_index)
                    .disabled(!enabled);
                    // Pause exposes its pressed state while paused (UD20).
                    let button = if (spec.checked)(&state) {
                        button.toggled(true)
                    } else {
                        button
                    };
                    let button = if sim_unavailable {
                        button.tooltip(SIM_UNAVAILABLE_TOOLTIP)
                    } else {
                        button.tooltip(spec.label)
                    };
                    group = group.child(button.on_click(move |_, window, cx| {
                        window.dispatch_action((spec.build)(), cx);
                    }));
                }
            }
            group
        };

        let analysis_open = self.open_picker == Some(ToolbarPicker::Analysis);
        let analysis_bounds = self.trigger_bounds[ToolbarPicker::Analysis as usize].clone();
        let zoom_area = self.zoom_area(&state, window, cx);
        let place_area = self.place_area(window, cx);

        div()
            .w(size.width)
            .h(size.height)
            .flex()
            .flex_row()
            .items_center()
            .px(px(TOOLBAR_PADDING_X))
            .gap(px(0.0))
            .child(self.registry_group("toolbar-group-file", "File", ToolbarGroup::File, &state))
            .child(div().w(px(TOOLBAR_GROUP_GAP)).flex_none())
            .child(self.registry_group("toolbar-group-edit", "Edit", ToolbarGroup::Edit, &state))
            .child(div().w(px(TOOLBAR_GROUP_GAP)).flex_none())
            .child(zoom_area)
            // 14 px before the place strip, with the 1x22 divider centred (UK3).
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .w(px(PLACE_STRIP_LEADING))
                    .h(px(PICKER_HEIGHT))
                    .child(
                        div()
                            .id("toolbar-divider")
                            .debug_selector(|| "toolbar-divider".to_owned())
                            .w(px(DIVIDER_WIDTH))
                            .h(px(DIVIDER_HEIGHT))
                            .bg(theme::color(active.rule)),
                    ),
            )
            // Place strip, compact In use trigger and component wizard (UK3, UD12).
            .child(place_area)
            .when(overflow < ToolbarOverflow::InUsePicker, |row| {
                row.child(div().w(px(TOOLBAR_GROUP_GAP)).flex_none())
                    .child(self.registry_group(
                        "toolbar-component",
                        "Create component",
                        ToolbarGroup::Component,
                        &state,
                    ))
            })
            // Right-aligned simulation cluster (UK3).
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
                            .px(px(12.0))
                            .rounded(px(9.0))
                            .bg(theme::color(active.bg_inset))
                            .border_1()
                            .border_color(theme::color(active.rule))
                            .relative()
                            .child(record_bounds(analysis_bounds))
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
                                        .rounded(px(9.0))
                                        .border_2()
                                        .border_color(theme::color(active.focus_ring)),
                                )
                            }),
                    )
                    .when(analysis_open, |this| {
                        this.child(self.analysis_popover(
                            &state,
                            analysis_enabled,
                            engine_enabled,
                            cx,
                        ))
                    }),
            )
            .child(div().w(px(TOOLBAR_GROUP_GAP)).flex_none())
            .child(run_controls)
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
            .into_any_element()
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

    /// UK3, U6.1: concept B enlarges only the placement glyphs; the buttons,
    /// group and toolbar keep their sizes and the glyph keeps a 4 px inset.
    #[test]
    fn uk3_place_icons_fit_unchanged_buttons() {
        use crate::widgets::button::{BUTTON_GROUP_HEIGHT, ICON_BUTTON_SIZE};
        use crate::widgets::icon::DEFAULT_ICON_SIZE;
        assert_eq!(PLACE_ICON_SIZE, 22.0);
        assert_eq!(ICON_BUTTON_SIZE, 30.0);
        assert_eq!(BUTTON_GROUP_HEIGHT, 34.0);
        assert_eq!(TOOLBAR_HEIGHT, 50.0);
        assert_eq!(DEFAULT_ICON_SIZE, 18.0);
        assert_eq!((ICON_BUTTON_SIZE - PLACE_ICON_SIZE) / 2.0, 4.0);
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
        assert!(!shown(&|s| s.toolbox = true), "toolbox must not render");
        assert!(
            !shown(&|s| s.spreadsheet = true),
            "spreadsheet must not render"
        );
        assert!(!shown(&|s| s.results = true), "results must not render");
        assert!(
            !shown(&|s| s.theme = ThemeChoice::Gray),
            "theme must not render"
        );
        assert!(
            !shown(&|s| s.canvas_edits.delete = false),
            "canvas_edits.delete is not a toolbar value"
        );
        assert!(
            !shown(&|s| s.canvas_edits.place = true),
            "the place flag is shown by the cached PartPicker, never the toolbar"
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
            ("toolbox", Box::new(|s| s.toolbox = true), 0),
            ("spreadsheet", Box::new(|s| s.spreadsheet = true), 0),
            ("results", Box::new(|s| s.results = true), 0),
            ("theme", Box::new(|s| s.theme = ThemeChoice::Gray), 0),
            (
                "canvas_edits.delete",
                Box::new(|s| s.canvas_edits.delete = false),
                0,
            ),
            (
                "canvas_edits.place",
                Box::new(|s| s.canvas_edits.place = true),
                0,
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

    #[gpui::test]
    fn uk3_toolbar_debug_bounds_match_plan(cx: &mut TestAppContext) {
        let (h, cx) = harness(cx, ready_state());
        cx.simulate_resize(size(px(1440.0), px(900.0)));
        cx.run_until_parked();
        let _ = &h;

        let toolbar = cx.debug_bounds("toolbar").expect("toolbar bounds");
        assert_eq!(toolbar.size.width, px(1440.0));
        assert_eq!(toolbar.size.height, px(TOOLBAR_HEIGHT));

        for (selector, width) in [
            ("toolbar-group-file", 130.0),
            ("toolbar-group-edit", 162.0),
            ("toolbar-group-zoom", 162.0),
        ] {
            let bounds = cx.debug_bounds(selector).expect(selector);
            assert_eq!(bounds.size.height, px(PICKER_HEIGHT), "{selector} height");
            assert_eq!(bounds.size.width, px(width), "{selector} width");
        }

        let save = cx.debug_bounds("toolbar-file.save").expect("save bounds");
        assert_eq!(save.size.width, px(30.0));
        assert_eq!(save.size.height, px(30.0));

        let divider = cx.debug_bounds("toolbar-divider").expect("divider bounds");
        assert_eq!(divider.size.width, px(DIVIDER_WIDTH));
        assert_eq!(divider.size.height, px(DIVIDER_HEIGHT));

        let place = cx.debug_bounds("toolbar-place-strip").expect("place strip");
        assert_eq!(place.size.height, px(PICKER_HEIGHT));
        assert_eq!(
            place.size.width,
            px(crate::parts::picker::PLACE_STRIP_WIDTH)
        );
        let picker = cx.debug_bounds("part-picker").expect("part picker");
        assert_eq!(picker.size.width, px(PART_PICKER_WIDTH));
        assert_eq!(picker.origin.x, place.origin.x);
        for selector in [
            "toolbar-place-sources",
            "toolbar-place-basic",
            "toolbar-place-diodes",
            "toolbar-place-transistors",
            "toolbar-place-analog",
            "toolbar-place-logic",
            "toolbar-place-mcu",
            "toolbar-place-indicators",
            "toolbar-place-power",
            "toolbar-place-misc",
            "toolbar-place-electromech",
            "toolbar-place-switches",
        ] {
            let bounds = cx.debug_bounds(selector).expect(selector);
            assert_eq!(bounds.size.width, px(30.0), "{selector} width");
            assert_eq!(bounds.size.height, px(30.0), "{selector} height");
        }

        let in_use = cx.debug_bounds("toolbar-in-use").expect("in-use bounds");
        assert_eq!(in_use.size.width, px(IN_USE_PICKER_WIDTH));
        assert_eq!(in_use.size.height, px(PICKER_HEIGHT));

        let analysis = cx
            .debug_bounds("toolbar-analysis")
            .expect("analysis bounds");
        assert_eq!(analysis.size.width, px(ANALYSIS_PICKER_WIDTH));
        assert_eq!(analysis.size.height, px(PICKER_HEIGHT));

        let run_controls = cx
            .debug_bounds("toolbar-run-controls")
            .expect("run controls bounds");
        assert_eq!(run_controls.size.width, px(RUN_CONTROLS_WIDTH));
        assert_eq!(run_controls.size.height, px(PICKER_HEIGHT));

        let run = cx
            .debug_bounds("toolbar-simulate.run")
            .expect("run button bounds");
        assert_eq!(run.size.width, px(RUN_BUTTON_WIDTH));
        assert_eq!(run.size.height, px(RUN_BUTTON_HEIGHT));

        let pill = cx
            .debug_bounds("toolbar-time-pill")
            .expect("time pill bounds");
        assert_eq!(pill.size.width, px(TIME_PILL_WIDTH));
        assert_eq!(pill.size.height, px(TIME_PILL_HEIGHT));

        // UK3 order and gaps, left to right.
        let file = cx.debug_bounds("toolbar-group-file").unwrap();
        let edit = cx.debug_bounds("toolbar-group-edit").unwrap();
        let zoom = cx.debug_bounds("toolbar-group-zoom").unwrap();
        assert_eq!(
            edit.origin.x - (file.origin.x + file.size.width),
            px(TOOLBAR_GROUP_GAP)
        );
        assert_eq!(
            zoom.origin.x - (edit.origin.x + edit.size.width),
            px(TOOLBAR_GROUP_GAP)
        );
        assert_eq!(
            place.origin.x - (zoom.origin.x + zoom.size.width),
            px(PLACE_STRIP_LEADING)
        );
        assert_eq!(
            in_use.origin.x - (place.origin.x + place.size.width),
            px(TOOLBAR_GROUP_GAP)
        );
        // Right-aligned cluster ends 10 px from the window edge.
        assert_eq!(
            (pill.origin.x + pill.size.width) + px(10.0),
            toolbar.origin.x + toolbar.size.width
        );
        assert!(analysis.origin.x > in_use.origin.x + in_use.size.width);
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

        // Disabled place-strip buttons and run controls dispatch nothing.
        let place_center = cx.debug_bounds("toolbar-place-logic").unwrap().center();
        cx.simulate_click(place_center, Modifiers::none());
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
            tab_strip::{chevron_selector, tab_selector, toggle_selector},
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

    fn toolbar_of(h: &H, cx: &mut VisualTestContext) -> Entity<Toolbar> {
        cx.update(|_, cx| h.workspace.read(cx).toolbar().unwrap().clone())
    }

    fn step_of(h: &H, cx: &mut VisualTestContext) -> ToolbarOverflow {
        let toolbar = toolbar_of(h, cx);
        cx.update(|_, cx| toolbar.read(cx).overflow())
    }

    fn open_popover(h: &H, cx: &mut VisualTestContext) -> Option<ToolbarPicker> {
        let toolbar = toolbar_of(h, cx);
        cx.update(|_, cx| toolbar.read(cx).open_picker())
    }

    fn target(h: &H, cx: &mut VisualTestContext) -> KeyTarget {
        cx.update(|_, cx| h.shell.read(cx).router().read(cx).target())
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

    /// Every drawn leaf of the workspace chrome. A required selector that is missing fails;
    /// what a scroll viewport clips is measured as seen through it.
    fn chrome_boxes(
        h: &H,
        cx: &mut VisualTestContext,
        window: (f32, f32),
    ) -> Vec<(String, Bounds<Pixels>)> {
        let step = step_of(h, cx);
        let mut required: Vec<String> = [
            "title-logo",
            "menu-bar-labels",
            "window-title",
            "toolbar-group-file",
            "toolbar-group-edit",
            "toolbar-divider",
            "toolbar-analysis",
            "toolbar-run-controls",
            "toolbar-time-pill",
            "sheet-area",
            "instruments-strip",
            "tab-new",
            "status-message",
            "status-erc",
        ]
        .map(str::to_owned)
        .to_vec();
        required.push(
            if step < ToolbarOverflow::ZoomGroup {
                "toolbar-group-zoom"
            } else {
                "toolbar-zoom-overflow"
            }
            .to_owned(),
        );
        match step {
            ToolbarOverflow::None => {
                required.extend(["toolbar-place-strip", "toolbar-in-use"].map(str::to_owned));
            }
            ToolbarOverflow::PlaceStrip => {
                required.extend(["toolbar-place", "toolbar-in-use"].map(str::to_owned));
            }
            ToolbarOverflow::InUsePicker | ToolbarOverflow::ZoomGroup => {
                required.push("toolbar-place".to_owned());
            }
        }
        required.extend(Panel::ALL.map(|panel| toggle_selector(panel).to_owned()));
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

    /// UD12: the widths at which each step is taken, from the UK3 group widths.
    #[test]
    fn ud12_toolbar_steps_follow_from_uk3_widths() {
        assert_eq!(
            ToolbarOverflow::ALL.map(ToolbarOverflow::min_width),
            [1408.0, 1102.0, 936.0, 854.0]
        );
        for (width, step) in [
            (1920.0, ToolbarOverflow::None),
            (1440.0, ToolbarOverflow::None),
            (1408.0, ToolbarOverflow::None),
            (1407.0, ToolbarOverflow::PlaceStrip),
            (1102.0, ToolbarOverflow::PlaceStrip),
            (1101.0, ToolbarOverflow::InUsePicker),
            (960.0, ToolbarOverflow::InUsePicker),
            // The minimum window less a 6 px client-decoration inset on each side.
            (948.0, ToolbarOverflow::InUsePicker),
            (936.0, ToolbarOverflow::InUsePicker),
            (935.0, ToolbarOverflow::ZoomGroup),
            (854.0, ToolbarOverflow::ZoomGroup),
            (600.0, ToolbarOverflow::ZoomGroup),
        ] {
            assert_eq!(ToolbarOverflow::for_width(width), step, "{width}");
        }
    }

    /// UTC-small: at 960x600, at 1.0 and 1.5, with every dock open and the tabs overflowing,
    /// the toolbar has given way in UD12's order, the tabs scroll and nothing overlaps.
    #[gpui::test]
    fn utc_small_960x600_gives_way_and_nothing_overlaps(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        for _ in 0..11 {
            keys(cx, "ctrl-n");
        }
        keys(cx, "ctrl-1 ctrl-2 ctrl-3");
        for scale in SCALES {
            // From the mockup's size, so each pass really resizes at this scale.
            resize(cx, 1440.0, 900.0);
            cx.simulate_scale_factor_change(scale);
            resize(cx, 960.0, 600.0);
            assert_eq!(cx.update(|window, _| window.scale_factor()), scale);
            assert_eq!(step_of(&h, cx), ToolbarOverflow::InUsePicker, "{scale}");
            for gone in ["part-picker", "toolbar-place-strip", "toolbar-in-use"] {
                assert!(drawn(cx, gone).is_none(), "{scale}: {gone} collapsed");
            }
            // The analysis and run controls stay, at their UK3 widths.
            for (selector, width) in [
                ("toolbar-analysis", ANALYSIS_PICKER_WIDTH),
                ("toolbar-run-controls", RUN_CONTROLS_WIDTH),
                ("toolbar-time-pill", TIME_PILL_WIDTH),
                ("toolbar-group-zoom", 162.0),
                ("toolbar-place", PLACE_BUTTON_WIDTH),
            ] {
                assert_eq!(
                    bounds(cx, selector).size.width,
                    px(width),
                    "{scale}: {selector} is not squeezed"
                );
            }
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
            for panel in Panel::ALL {
                assert!(drawn(cx, panel.selector()).is_some(), "{scale}: {panel:?}");
            }
            let boxes = chrome_boxes(&h, cx, (960.0, 600.0));
            assert_disjoint(&boxes, (960.0, 600.0), &format!("scale {scale}"));
        }
    }

    /// UD12's order, right to left, as the window narrows on the real shell: nothing
    /// overlaps at either side of any step.
    #[gpui::test]
    fn utc_small_toolbar_gives_way_in_ud12_order(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        for scale in SCALES {
            cx.simulate_scale_factor_change(scale);
            for width in [
                1440.0, 1408.0, 1407.0, 1102.0, 1101.0, 960.0, 936.0, 935.0, 960.0, 1440.0,
            ] {
                resize(cx, width, 600.0);
                assert_eq!(
                    step_of(&h, cx),
                    ToolbarOverflow::for_width(width),
                    "{width}"
                );
                let analysis = bounds(cx, "toolbar-analysis");
                let before_analysis = match step_of(&h, cx) {
                    ToolbarOverflow::None => "part-picker",
                    ToolbarOverflow::PlaceStrip => "toolbar-in-use",
                    ToolbarOverflow::InUsePicker | ToolbarOverflow::ZoomGroup => "toolbar-place",
                };
                assert!(
                    analysis.left() - bounds(cx, before_analysis).right()
                        >= px(TOOLBAR_GROUP_GAP - 0.01),
                    "{scale} {width}: the left controls keep their distance"
                );
                let pill = bounds(cx, "toolbar-time-pill");
                assert!(
                    (f32::from(pill.right()) - (width - TOOLBAR_PADDING_X)).abs() < 1.0 / scale,
                    "{scale} {width}: nothing is pushed off the right, to a device pixel: {pill:?}"
                );
                let boxes = chrome_boxes(&h, cx, (width, 600.0));
                assert_disjoint(&boxes, (width, 600.0), &format!("{scale} {width}"));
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

    /// The collapsed "Place" popover reaches every part and "In use" row, stays inside the
    /// minimum window, and opening and closing it by pointer never paints the sheet (UINV2).
    #[gpui::test]
    fn utc_small_place_popover_places_a_part_by_pointer(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        resize(cx, 960.0, 600.0);
        let resistor = SymbolLibrary::builtin()
            .by_name("Resistor-IEEE-Standard")
            .expect("builtin resistor");
        let inside = |cx: &mut VisualTestContext, name: &str| {
            let popover = bounds(cx, name);
            assert!(
                popover.right() <= px(960.0) && popover.bottom() <= px(600.0),
                "{name} {popover:?} inside 960x600"
            );
            assert!(popover.top() >= bounds(cx, "toolbar").bottom() - px(4.0));
        };
        let focus_before = cx.update(|window, cx| window.focused(cx));

        let paints = h.sheet_paints(cx);
        click_on(cx, "toolbar-place");
        assert_eq!(open_popover(&h, cx), Some(ToolbarPicker::Place));
        assert_eq!(target(&h, cx), KeyTarget::Popover(PLACE_OVERFLOW_POPOVER));
        inside(cx, "toolbar-place-popover");
        for category in PLACE_CATEGORIES {
            bounds(cx, &format!("toolbar-place-row-{}", category.id));
        }
        // An empty "In use" row and an empty category open nothing.
        click_on(cx, "toolbar-place-row-in-use");
        click_on(cx, "toolbar-place-row-logic");
        assert!(drawn(cx, "toolbar-place-row-back").is_none());
        // A second press on the trigger closes and does not reopen.
        click_on(cx, "toolbar-place");
        assert_eq!(open_popover(&h, cx), None);
        assert_eq!(target(&h, cx), KeyTarget::Sheet);
        assert_eq!(h.sheet_paints(cx) - paints, 0, "UINV2: open and close");
        assert_eq!(cx.update(|window, cx| window.focused(cx)), focus_before);

        // A press outside only dismisses (UQ14).
        click_on(cx, "toolbar-place");
        let beside = point(px(200.0), px(300.0));
        assert!(!bounds(cx, "toolbar-place-popover").contains(&beside));
        cx.simulate_click(beside, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open_popover(&h, cx), None);
        assert_eq!(cx.update(|_, cx| h.canvas.read(cx).tool(cx)), Tool::Select);

        // Choose the resistor through its category and place it.
        click_on(cx, "toolbar-place");
        click_on(cx, "toolbar-place-row-basic");
        inside(cx, "toolbar-place-popover");
        click_on(cx, &format!("toolbar-place-symbol-{}", resistor.0));
        assert_eq!(open_popover(&h, cx), None);
        assert_eq!(target(&h, cx), KeyTarget::Sheet);
        assert_eq!(
            cx.update(|_, cx| h.canvas.read(cx).tool(cx)),
            Tool::Place(resistor)
        );
        cx.simulate_mouse_move(SHEET_POINT, None, Modifiers::none());
        cx.simulate_click(SHEET_POINT, Modifiers::none());
        cx.run_until_parked();
        let parts = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let workspace = h.workspace.read(cx);
                workspace.active_document().unwrap().read(cx).part_count(cx)
            })
        };
        assert_eq!(parts(cx), 1);
        keys(cx, "escape");

        // "In use" is inside "Place" now, and lists the placed part.
        to_mouse(&h, cx);
        click_on(cx, "toolbar-place");
        click_on(cx, "toolbar-place-row-in-use");
        inside(cx, "toolbar-place-popover");
        click_on(cx, &format!("toolbar-in-use-symbol-{}", resistor.0));
        assert_eq!(
            cx.update(|_, cx| h.canvas.read(cx).tool(cx)),
            Tool::Place(resistor)
        );
        keys(cx, "escape");
        assert_eq!(parts(cx), 1);
    }

    /// UG16: a press on an overflow row completes only on release over that same row. A
    /// keyboard page change while the button is held must not let the row that takes the
    /// pressed row's place on the new page complete it (review of PR 381).
    #[gpui::test]
    fn utc_small_overflow_press_does_not_survive_a_page_change(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        resize(cx, 960.0, 600.0);
        to_mouse(&h, cx);
        let resistor = SymbolLibrary::builtin()
            .by_name("Resistor-IEEE-Standard")
            .expect("builtin resistor");
        click_on(cx, "toolbar-place");
        assert_eq!(open_popover(&h, cx), Some(ToolbarPicker::Place));

        // Hold the mouse on "Basic" (row 1 of the categories).
        let basic = bounds(cx, "toolbar-place-row-basic").center();
        cx.simulate_mouse_move(basic, None, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_mouse_down(basic, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();

        // Open "Basic" by keyboard: row 1 of its page is now the resistor.
        keys(cx, "down");
        keys(cx, "down");
        keys(cx, "right");
        let symbol = format!("toolbar-place-symbol-{}", resistor.0);
        let over = bounds(cx, &symbol).center();

        // Releasing over the resistor completes nothing: it was never pressed.
        cx.simulate_mouse_move(over, Some(MouseButton::Left), Modifiers::none());
        cx.run_until_parked();
        cx.simulate_mouse_up(over, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open_popover(&h, cx), Some(ToolbarPicker::Place));
        assert!(drawn(cx, "toolbar-place-row-back").is_some());
        assert_eq!(cx.update(|_, cx| h.canvas.read(cx).tool(cx)), Tool::Select);

        // A real press and release on the resistor still places it.
        click_on(cx, &symbol);
        assert_eq!(open_popover(&h, cx), None);
        assert_eq!(
            cx.update(|_, cx| h.canvas.read(cx).tool(cx)),
            Tool::Place(resistor)
        );
    }

    /// At the first step the "In use" picker is still its own button beside "Place".
    #[gpui::test]
    fn utc_small_in_use_picker_stays_until_the_second_step(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        resize(cx, 1200.0, 700.0);
        assert_eq!(step_of(&h, cx), ToolbarOverflow::PlaceStrip);
        assert_eq!(
            bounds(cx, "toolbar-in-use").size.width,
            px(IN_USE_PICKER_WIDTH)
        );
        // Disabled while the document has no parts.
        click_on(cx, "toolbar-in-use");
        assert_eq!(open_popover(&h, cx), None);
        let resistor = SymbolLibrary::builtin()
            .by_name("Resistor-IEEE-Standard")
            .expect("builtin resistor");
        click_on(cx, "toolbar-place");
        assert!(drawn(cx, "toolbar-place-row-in-use").is_none());
        click_on(cx, "toolbar-place-row-basic");
        click_on(cx, &format!("toolbar-place-symbol-{}", resistor.0));
        cx.simulate_mouse_move(SHEET_POINT, None, Modifiers::none());
        cx.simulate_click(SHEET_POINT, Modifiers::none());
        cx.run_until_parked();
        keys(cx, "escape");
        to_mouse(&h, cx);
        click_on(cx, "toolbar-in-use");
        assert_eq!(open_popover(&h, cx), Some(ToolbarPicker::InUse));
        click_on(cx, &format!("toolbar-in-use-symbol-{}", resistor.0));
        assert_eq!(
            cx.update(|_, cx| h.canvas.read(cx).tool(cx)),
            Tool::Place(resistor)
        );
    }

    /// UD2, UD3, UQ14: the overflow popovers by keyboard. Arrows skip disabled rows, Right
    /// enters a list, Esc closes one level, and GPUI focus stays on the trigger.
    #[gpui::test]
    fn utc_small_overflow_popovers_by_keyboard(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        resize(cx, 960.0, 600.0);
        let toolbar = toolbar_of(&h, cx);
        let place = cx.update(|_, cx| toolbar.read(cx).place_focus().clone());
        cx.update(|window, cx| window.focus(&place, cx));
        keys(cx, "enter");
        assert_eq!(open_popover(&h, cx), Some(ToolbarPicker::Place));
        // Categories 0..=4 are enabled and "Logic" is not: five presses reach "Analog",
        // the sixth skips every empty category to "Power".
        keys(cx, "down down down down down down");
        keys(cx, "right");
        assert!(drawn(cx, "toolbar-place-row-back").is_some());
        let rail = SymbolLibrary::builtin()
            .by_name("Power-Omnia-RailNeg")
            .expect("builtin rail");
        assert!(drawn(cx, &format!("toolbar-place-symbol-{}", rail.0)).is_some());
        keys(cx, "escape");
        assert_eq!(
            open_popover(&h, cx),
            Some(ToolbarPicker::Place),
            "one level"
        );
        assert!(drawn(cx, "toolbar-place-row-power").is_some());
        // The category left is highlighted again: Enter reopens it, and Enter chooses.
        keys(cx, "enter");
        keys(cx, "enter");
        assert_eq!(open_popover(&h, cx), None);
        assert!(matches!(
            cx.update(|_, cx| h.canvas.read(cx).tool(cx)),
            Tool::Place(_)
        ));
        keys(cx, "escape");

        cx.update(|window, cx| window.focus(&place, cx));
        keys(cx, "enter escape");
        assert_eq!(open_popover(&h, cx), None);
        assert_eq!(target(&h, cx), KeyTarget::Sheet);
        assert!(cx.update(|window, _| place.is_focused(window)));

        // The zoom group collapses last, into "Zoom".
        resize(cx, 900.0, 600.0);
        assert_eq!(step_of(&h, cx), ToolbarOverflow::ZoomGroup);
        assert!(drawn(cx, "toolbar-group-zoom").is_none());
        let zoom_button = cx.update(|_, cx| toolbar.read(cx).zoom_focus().clone());
        cx.update(|window, cx| window.focus(&zoom_button, cx));
        let zoom =
            |cx: &mut VisualTestContext| cx.update(|_, cx| h.canvas.read(cx).camera().zoom());
        let before = zoom(cx);
        keys(cx, "enter");
        for spec in toolbar_actions(ToolbarGroup::Zoom) {
            assert!(drawn(cx, &format!("toolbar-zoom-row-{}", spec.id)).is_some());
        }
        keys(cx, "down enter");
        settle(&h, cx);
        assert_eq!(open_popover(&h, cx), None);
        assert!(zoom(cx) > before, "Zoom In ran from the overflow");
    }

    /// A resize that removes a trigger closes its popover, returns the key target to the
    /// sheet and moves focus from a removed control to its replacement (UINV12).
    #[gpui::test]
    fn utc_small_resizing_strands_neither_popovers_nor_focus(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let toolbar = toolbar_of(&h, cx);
        let (picker, place, zoom_button, zoom_in) = cx.update(|_, cx| {
            let toolbar = toolbar.read(cx);
            let first_zoom = toolbar_actions(ToolbarGroup::Zoom)[0].id;
            (
                toolbar.picker().clone(),
                toolbar.place_focus().clone(),
                toolbar.zoom_focus().clone(),
                toolbar.action_focus(first_zoom).unwrap().clone(),
            )
        });

        // The part picker's popover goes with the strip.
        click_on(cx, "toolbar-place-basic");
        assert_eq!(
            target(&h, cx),
            KeyTarget::Popover(crate::parts::picker::PART_PICKER_POPOVER)
        );
        resize(cx, 960.0, 600.0);
        assert_eq!(cx.update(|_, cx| picker.read(cx).open_popover()), None);
        assert_eq!(target(&h, cx), KeyTarget::Sheet);

        // The "Place" popover goes when the strip comes back.
        click_on(cx, "toolbar-place");
        resize(cx, 1440.0, 900.0);
        assert_eq!(open_popover(&h, cx), None);
        assert_eq!(target(&h, cx), KeyTarget::Sheet);
        assert!(drawn(cx, "toolbar-place-popover").is_none());

        // Focus on a category button follows into "Place" and back.
        let basic = cx.update(|_, cx| {
            picker
                .read(cx)
                .trigger_focus(PickerPopover::Category(1))
                .clone()
        });
        let first = cx.update(|_, cx| {
            picker
                .read(cx)
                .trigger_focus(PickerPopover::Category(0))
                .clone()
        });
        cx.update(|window, cx| window.focus(&basic, cx));
        resize(cx, 960.0, 600.0);
        assert!(cx.update(|window, _| place.is_focused(window)));
        resize(cx, 1440.0, 900.0);
        assert!(cx.update(|window, _| first.is_focused(window)));

        // Likewise the zoom group and "Zoom".
        cx.update(|window, cx| window.focus(&zoom_in, cx));
        resize(cx, 900.0, 600.0);
        assert!(cx.update(|window, _| zoom_button.is_focused(window)));
        resize(cx, 960.0, 600.0);
        assert!(cx.update(|window, _| zoom_in.is_focused(window)));
    }
}
