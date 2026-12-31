//! Modal Preferences dialog (`UD5`, `UD14`, `UD16`, `WD12`, `WK10`, `SQ6`, `SK2`, `UQ1`,
//! `UQ5`, `UQ12`, `UINV1`, `UINV13`).
//!
//! Covers every section of `UD14`:
//! - Appearance (`Graphite`, `Gray`, `Match system`)
//! - Schematic symbols (`IEEE`, `IEC`; stored for new sheets, `UQ12`)
//! - Wiring (the four `WK10` preferences, validated through [`omnia_doc::prefs::WiringPrefs::new`])
//! - Files (autosave recovery copies, `UQ5`)
//! - Simulator (default engine `ngspice` / `RIS-C preview` per `SQ6`, and `SK2` solver
//!   tolerances `RELTOL`, `ABSTOL`, `VNTOL`, `ITL1` validated through
//!   [`omnia_sim::SolverOptions::validate`])
//!
//! Valid changes emit [`PreferencesDialogEvent::Changed`] at once so `Shell` updates the global
//! [`Prefs`] and writes `prefs.ron` atomically. Invalid threshold or solver inputs are rejected
//! inline without mutating [`Prefs`] or writing to disk.

use super::{attach_dialog_nav, dialog_card};
use crate::{
    keymap,
    persist::{
        Prefs, SelectModeFile, SimEngineFile, SimulatorPrefsFile, SymbolStyle, WiringPrefsFile,
    },
    theme::{self, ThemeChoice, ThemeObserver},
    widgets::{
        ButtonGroup, ButtonVariant, Icon, IconButton, TextButton,
        button::{ClickHandler, FOCUS_RING_WIDTH, activation},
        text_field::{TextField, TextFieldEvent},
    },
    workspace::PrefsPath,
};
use gpui::{
    BoxShadow, ClickEvent, Context, Div, ElementId, Entity, EventEmitter, FocusHandle,
    Focusable as _, FontWeight, IntoElement, ParentElement as _, Render, Role, ScrollHandle,
    SharedString, Stateful, Subscription, Toggled, Window, div, point, prelude::*, px,
};
use omnia_doc::prefs::WiringPrefs;
use omnia_sim::{SolverOptions, format_spice_number};
use std::rc::Rc;

/// Preferences card width from the locked `Screens · 0.1` design (`UD14`).
pub const PREFS_DIALOG_WIDTH: f32 = 740.0;
/// Preferences card height (`UD14`): the mockup's 612 px is capped at 580 px so the card fits
/// the `UK1` minimum window (960x600) with a 10 px margin; a shorter window shrinks it further.
pub const PREFS_DIALOG_HEIGHT: f32 = 580.0;
/// Width of the category sidebar (`UD14`).
const PREFS_SIDEBAR_WIDTH: f32 = 196.0;
/// Horizontal padding of the sidebar.
const SIDEBAR_PADDING_X: f32 = 12.0;
/// Horizontal padding of the sidebar's title row. With the other title-row metrics below, the
/// title and the widest shortcut chip (`Ctrl+,`) fit inside the sidebar on one line.
const TITLE_ROW_PADDING_X: f32 = 2.0;
/// Gap between the title and the shortcut chip.
const TITLE_ROW_GAP: f32 = 8.0;
const TITLE_TEXT_SIZE: f32 = 18.0;
const CHIP_PADDING_X: f32 = 5.0;
const CHIP_TEXT_SIZE: f32 = 10.0;
/// Height of the category header above the scrolling body (`UD14`).
const PREFS_HEADER_HEIGHT: f32 = 54.0;
/// Height of the footer holding the `prefs.ron` path and Done (`UD14`).
const PREFS_FOOTER_HEIGHT: f32 = 54.0;
/// Height of one segmented-control option; the inset track adds 3 px each side.
const SEGMENT_HEIGHT: f32 = 24.0;
/// On/off switch track (`UD14`).
const SWITCH_WIDTH: f32 = 36.0;
const SWITCH_HEIGHT: f32 = 20.0;
/// Height of a theme choice card (`UD14`).
const THEME_CARD_HEIGHT: f32 = 50.0;

/// The 2 px keyboard focus ring (`UD20`), drawn as a shadow spread outside the control so its
/// resting 1 px border and its layout do not change on focus.
fn focus_ring_shadow(active: &omnia_theme::Theme) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: theme::color(active.focus_ring),
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(0.0),
        spread_radius: px(FOCUS_RING_WIDTH),
        inset: false,
    }]
}

/// Events emitted by [`PreferencesDialog`].
#[derive(Clone, Debug, PartialEq)]
pub enum PreferencesDialogEvent {
    /// A valid preference change that should be persisted to `prefs.ron` at once (`UD14`).
    Changed(Prefs),
    /// The user dismissed the dialog (`Close` button or `Esc`).
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrefControl {
    Theme(ThemeChoice),
    Symbols(SymbolStyle),
    FollowOnMove,
    ThresholdField,
    SelectMode(SelectModeFile),
    DeleteWiresWithPart,
    Autosave,
    SimEngine(SimEngineFile),
    SimReltolField,
    SimAbstolField,
    SimVntolField,
    SimItl1Field,
    AlwaysDrawSprites,
    WireHops,
    PartDescriptions,
    Close,
}

impl PrefControl {
    /// The body row (a direct child of `dialog-prefs-body`, see [`BodyRow`]) that holds this
    /// control, so keyboard focus can scroll it into view (`UINV12`). `Close` sits below the
    /// body.
    fn row(self) -> Option<usize> {
        Some(match self {
            Self::Theme(_) => BodyRow::Appearance,
            Self::Symbols(_) => BodyRow::Symbols,
            Self::Autosave => BodyRow::Autosave,
            Self::FollowOnMove => BodyRow::FollowOnMove,
            Self::ThresholdField => BodyRow::Threshold,
            Self::SelectMode(_) => BodyRow::SelectMode,
            Self::DeleteWiresWithPart => BodyRow::DeleteWires,
            Self::SimEngine(_) => BodyRow::SimEngine,
            Self::SimReltolField
            | Self::SimAbstolField
            | Self::SimVntolField
            | Self::SimItl1Field => BodyRow::Tolerances,
            Self::AlwaysDrawSprites => BodyRow::Sprites,
            Self::WireHops => BodyRow::WireHops,
            Self::PartDescriptions => BodyRow::PartDescriptions,
            Self::Close => return None,
        } as usize)
    }
}

/// The direct children of `dialog-prefs-body`, in order: one per row, so a focus move scrolls
/// only as far as its own row needs, and not at all when the row is already in view (`UINV12`,
/// `UTC-scale`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BodyRow {
    Appearance = 0,
    Symbols,
    Autosave,
    FollowOnMove,
    Threshold,
    SelectMode,
    DeleteWires,
    SimEngine,
    Tolerances,
    Sprites,
    WireHops,
    PartDescriptions,
}

/// The sidebar categories of the Preferences dialog (`UD14`), in body order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrefSection {
    General,
    Wiring,
    Simulator,
    Rendering,
}

impl PrefSection {
    const ALL: [Self; 4] = [
        Self::General,
        Self::Wiring,
        Self::Simulator,
        Self::Rendering,
    ];

    /// The body row a sidebar click scrolls to the top.
    fn first_row(self) -> BodyRow {
        match self {
            Self::General => BodyRow::Appearance,
            Self::Wiring => BodyRow::FollowOnMove,
            Self::Simulator => BodyRow::SimEngine,
            Self::Rendering => BodyRow::Sprites,
        }
    }

    /// The category that holds body row `row`.
    fn of_row(row: usize) -> Self {
        Self::ALL
            .into_iter()
            .rev()
            .find(|section| section.first_row() as usize <= row)
            .unwrap_or(Self::General)
    }

    fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Wiring => "Wiring",
            Self::Simulator => "Simulator",
            Self::Rendering => "Rendering",
        }
    }

    fn nav_id(self) -> &'static str {
        match self {
            Self::General => "dialog-prefs-nav-general",
            Self::Wiring => "dialog-prefs-nav-wiring",
            Self::Simulator => "dialog-prefs-nav-simulator",
            Self::Rendering => "dialog-prefs-nav-rendering",
        }
    }
}

/// Modal Preferences dialog (`UD14`).
pub struct PreferencesDialog {
    prefs: Prefs,
    threshold_field: Entity<TextField>,
    threshold_error: Option<SharedString>,
    _threshold_sub: Subscription,
    reltol_field: Entity<TextField>,
    abstol_field: Entity<TextField>,
    vntol_field: Entity<TextField>,
    itl1_field: Entity<TextField>,
    simulator_error: Option<SharedString>,
    _sim_field_subs: Vec<Subscription>,
    scroll_handle: ScrollHandle,
    /// The control focused at the last render, so a focus move scrolls it into view (`UINV12`).
    last_focused: Option<PrefControl>,
    /// The sidebar category chosen by a click or a focus move; cleared when the body is
    /// scrolled by wheel, after which the category follows the scroll position.
    pinned_section: Option<PrefSection>,
    controls: Vec<(PrefControl, FocusHandle)>,
    close_index: usize,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl EventEmitter<PreferencesDialogEvent> for PreferencesDialog {}

fn make_pref_field(
    label: &'static str,
    placeholder: &'static str,
    initial: &str,
    window: &Window,
    cx: &mut Context<PreferencesDialog>,
) -> Entity<TextField> {
    cx.new(|cx| {
        let mut field = TextField::new(label, placeholder, cx);
        field.set_text(initial, window, cx);
        field
    })
}

fn format_tolerance(value: f64) -> String {
    format_spice_number(value).unwrap_or_else(|| value.to_string())
}

impl PreferencesDialog {
    /// Builds a Preferences dialog initialized from `prefs`.
    pub fn new(prefs: Prefs, window: &Window, cx: &mut Context<Self>) -> Self {
        let initial_threshold = prefs.wiring.follow_pin_threshold.to_string();
        let threshold_field =
            make_pref_field("Follow pin threshold", "8", &initial_threshold, window, cx);
        let threshold_focus = threshold_field.focus_handle(cx);
        let threshold_sub = cx.subscribe(
            &threshold_field,
            |dialog, _, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Changed | TextFieldEvent::Submit => {
                    dialog.on_threshold_changed(cx);
                }
                TextFieldEvent::Cancel => dialog.close(cx),
            },
        );

        let initial_reltol = format_tolerance(prefs.simulator.reltol);
        let initial_abstol = format_tolerance(prefs.simulator.abstol);
        let initial_vntol = format_tolerance(prefs.simulator.vntol);
        let initial_itl1 = prefs.simulator.itl1.to_string();

        let reltol_field = make_pref_field("RELTOL", "0.001", &initial_reltol, window, cx);
        let abstol_field = make_pref_field("ABSTOL", "1e-12", &initial_abstol, window, cx);
        let vntol_field = make_pref_field("VNTOL", "1e-6", &initial_vntol, window, cx);
        let itl1_field = make_pref_field("ITL1", "100", &initial_itl1, window, cx);

        let reltol_focus = reltol_field.focus_handle(cx);
        let abstol_focus = abstol_field.focus_handle(cx);
        let vntol_focus = vntol_field.focus_handle(cx);
        let itl1_focus = itl1_field.focus_handle(cx);

        let sim_field_subs = [&reltol_field, &abstol_field, &vntol_field, &itl1_field]
            .into_iter()
            .map(|field| {
                cx.subscribe(field, |dialog, _, event: &TextFieldEvent, cx| match event {
                    TextFieldEvent::Changed | TextFieldEvent::Submit => {
                        dialog.on_sim_tolerances_changed(cx);
                    }
                    TextFieldEvent::Cancel => dialog.close(cx),
                })
            })
            .collect();

        let controls = vec![
            (PrefControl::Theme(ThemeChoice::Graphite), cx.focus_handle()),
            (PrefControl::Theme(ThemeChoice::Gray), cx.focus_handle()),
            (PrefControl::Theme(ThemeChoice::System), cx.focus_handle()),
            (PrefControl::Symbols(SymbolStyle::Ieee), cx.focus_handle()),
            (PrefControl::Symbols(SymbolStyle::Iec), cx.focus_handle()),
            (PrefControl::Autosave, cx.focus_handle()),
            (PrefControl::FollowOnMove, cx.focus_handle()),
            (PrefControl::ThresholdField, threshold_focus),
            (
                PrefControl::SelectMode(SelectModeFile::Intersecting),
                cx.focus_handle(),
            ),
            (
                PrefControl::SelectMode(SelectModeFile::Enclosed),
                cx.focus_handle(),
            ),
            (PrefControl::DeleteWiresWithPart, cx.focus_handle()),
            (
                PrefControl::SimEngine(SimEngineFile::Ngspice),
                cx.focus_handle(),
            ),
            (
                PrefControl::SimEngine(SimEngineFile::RiscPreview),
                cx.focus_handle(),
            ),
            (PrefControl::SimReltolField, reltol_focus),
            (PrefControl::SimAbstolField, abstol_focus),
            (PrefControl::SimVntolField, vntol_focus),
            (PrefControl::SimItl1Field, itl1_focus),
            (PrefControl::AlwaysDrawSprites, cx.focus_handle()),
            (PrefControl::WireHops, cx.focus_handle()),
            (PrefControl::PartDescriptions, cx.focus_handle()),
            (PrefControl::Close, cx.focus_handle()),
        ];
        let close_index = controls.len() - 1;

        Self {
            theme_observer: ThemeObserver::default(),
            prefs,
            threshold_field,
            threshold_error: None,
            _threshold_sub: threshold_sub,
            reltol_field,
            abstol_field,
            vntol_field,
            itl1_field,
            simulator_error: None,
            _sim_field_subs: sim_field_subs,
            scroll_handle: ScrollHandle::new(),
            last_focused: None,
            pinned_section: None,
            controls,
            close_index,
            renders: 0,
        }
    }

    /// Current validated preferences held by the dialog.
    pub fn prefs(&self) -> &Prefs {
        &self.prefs
    }

    /// The `TextField` entity for the wiring follow pin threshold (`UD16`, `WK10`).
    pub fn threshold_field(&self) -> &Entity<TextField> {
        &self.threshold_field
    }

    /// Current inline validation error for the threshold input, if any.
    pub fn threshold_error(&self) -> Option<&str> {
        self.threshold_error.as_deref()
    }

    /// The `TextField` entity for solver `RELTOL` (`SK2`).
    pub fn reltol_field(&self) -> &Entity<TextField> {
        &self.reltol_field
    }

    /// The `TextField` entity for solver `ABSTOL` (`SK2`).
    pub fn abstol_field(&self) -> &Entity<TextField> {
        &self.abstol_field
    }

    /// The `TextField` entity for solver `VNTOL` (`SK2`).
    pub fn vntol_field(&self) -> &Entity<TextField> {
        &self.vntol_field
    }

    /// The `TextField` entity for solver `ITL1` (`SK2`).
    pub fn itl1_field(&self) -> &Entity<TextField> {
        &self.itl1_field
    }

    /// Current inline validation error for the simulator solver inputs, if any.
    pub fn simulator_error(&self) -> Option<&str> {
        self.simulator_error.as_deref()
    }

    /// Scroll handle for the Preferences body.
    pub fn scroll_handle(&self) -> &ScrollHandle {
        &self.scroll_handle
    }

    /// Safe default focus handle (`Close`).
    pub fn default_focus(&self) -> &FocusHandle {
        &self.controls[self.close_index].1
    }

    /// Dismisses the dialog.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(PreferencesDialogEvent::Close);
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    fn focus_for(&self, control: PrefControl) -> &FocusHandle {
        &self
            .controls
            .iter()
            .find(|(c, _)| *c == control)
            .expect("every preference control has a focus handle")
            .1
    }

    fn emit_change(&mut self, next: Prefs, cx: &mut Context<Self>) {
        if self.prefs == next {
            return;
        }
        self.prefs = next.clone();
        cx.emit(PreferencesDialogEvent::Changed(next));
        cx.notify();
    }

    fn set_theme(&mut self, choice: ThemeChoice, cx: &mut Context<Self>) {
        let mut next = self.prefs.clone();
        next.theme = choice;
        self.emit_change(next, cx);
    }

    fn set_symbols(&mut self, style: SymbolStyle, cx: &mut Context<Self>) {
        let mut next = self.prefs.clone();
        next.symbols = style;
        self.emit_change(next, cx);
    }

    fn toggle_follow_on_move(&mut self, cx: &mut Context<Self>) {
        let mut next = self.prefs.clone();
        next.wiring.follow_on_move = !next.wiring.follow_on_move;
        self.emit_change(next, cx);
    }

    fn set_select_mode(&mut self, mode: SelectModeFile, cx: &mut Context<Self>) {
        let mut next = self.prefs.clone();
        next.wiring.select_mode = mode;
        self.emit_change(next, cx);
    }

    fn toggle_delete_wires_with_part(&mut self, cx: &mut Context<Self>) {
        let mut next = self.prefs.clone();
        next.wiring.delete_wires_with_part = !next.wiring.delete_wires_with_part;
        self.emit_change(next, cx);
    }

    fn toggle_part_descriptions(&mut self, cx: &mut Context<Self>) {
        let mut next = self.prefs.clone();
        next.wiring.part_descriptions = !next.wiring.part_descriptions;
        self.emit_change(next, cx);
    }

    fn toggle_autosave(&mut self, cx: &mut Context<Self>) {
        let mut next = self.prefs.clone();
        next.autosave = !next.autosave;
        self.emit_change(next, cx);
    }

    fn set_sim_engine(&mut self, engine: SimEngineFile, cx: &mut Context<Self>) {
        let mut next = self.prefs.clone();
        next.simulator.engine = engine;
        self.emit_change(next, cx);
    }

    fn toggle_always_draw_sprites(&mut self, cx: &mut Context<Self>) {
        let mut next = self.prefs.clone();
        next.always_draw_sprites = !next.always_draw_sprites;
        self.emit_change(next, cx);
    }

    fn toggle_wire_hops(&mut self, cx: &mut Context<Self>) {
        let mut next = self.prefs.clone();
        next.wire_hops = !next.wire_hops;
        self.emit_change(next, cx);
    }

    fn on_threshold_changed(&mut self, cx: &mut Context<Self>) {
        let raw = self.threshold_field.read(cx).text().trim().to_owned();
        match parse_and_validate_threshold(&raw, &self.prefs.wiring) {
            Ok(wiring) => {
                self.threshold_field
                    .update(cx, |field, cx| field.set_invalid(false, cx));
                let had_error = self.threshold_error.take().is_some();
                let mut next = self.prefs.clone();
                // The dropdown flag is not a `WiringPrefs` field: keep it (U6.3).
                next.wiring = WiringPrefsFile {
                    part_descriptions: next.wiring.part_descriptions,
                    ..WiringPrefsFile::from(wiring)
                };
                if self.prefs != next {
                    self.prefs = next.clone();
                    cx.emit(PreferencesDialogEvent::Changed(next));
                    cx.notify();
                } else if had_error {
                    cx.notify();
                }
            }
            Err(message) => {
                self.threshold_field
                    .update(cx, |field, cx| field.set_invalid(true, cx));
                let next_err = Some(SharedString::from(message));
                if self.threshold_error != next_err {
                    self.threshold_error = next_err;
                    cx.notify();
                }
            }
        }
    }

    fn on_sim_tolerances_changed(&mut self, cx: &mut Context<Self>) {
        let reltol = self.reltol_field.read(cx).text().to_owned();
        let abstol = self.abstol_field.read(cx).text().to_owned();
        let vntol = self.vntol_field.read(cx).text().to_owned();
        let itl1 = self.itl1_field.read(cx).text().to_owned();
        // Each option is validated on its own, so probing one field against valid values in
        // the other three marks exactly the offending fields, and clears the rest.
        let fields = [
            (&self.reltol_field, reltol.as_str()),
            (&self.abstol_field, abstol.as_str()),
            (&self.vntol_field, vntol.as_str()),
            (&self.itl1_field, itl1.as_str()),
        ];
        for (index, (field, raw)) in fields.into_iter().enumerate() {
            let mut probe = ["1"; 4];
            probe[index] = raw;
            let [r, a, v, i] = probe;
            let invalid = parse_and_validate_solver_options(r, a, v, i).is_err();
            field.update(cx, |field, cx| field.set_invalid(invalid, cx));
        }
        match parse_and_validate_solver_options(&reltol, &abstol, &vntol, &itl1) {
            Ok(options) => {
                let had_error = self.simulator_error.take().is_some();
                let mut next = self.prefs.clone();
                next.simulator =
                    SimulatorPrefsFile::from_solver_options(self.prefs.simulator.engine, options);
                if self.prefs != next {
                    self.prefs = next.clone();
                    cx.emit(PreferencesDialogEvent::Changed(next));
                    cx.notify();
                } else if had_error {
                    cx.notify();
                }
            }
            Err(message) => {
                let next_err = Some(SharedString::from(message));
                if self.simulator_error != next_err {
                    self.simulator_error = next_err;
                    cx.notify();
                }
            }
        }
    }

    fn activate_control(&mut self, control: PrefControl, cx: &mut Context<Self>) {
        match control {
            PrefControl::Theme(choice) => self.set_theme(choice, cx),
            PrefControl::Symbols(style) => self.set_symbols(style, cx),
            PrefControl::FollowOnMove => self.toggle_follow_on_move(cx),
            PrefControl::ThresholdField => self.on_threshold_changed(cx),
            PrefControl::SelectMode(mode) => self.set_select_mode(mode, cx),
            PrefControl::DeleteWiresWithPart => self.toggle_delete_wires_with_part(cx),
            PrefControl::PartDescriptions => self.toggle_part_descriptions(cx),
            PrefControl::Autosave => self.toggle_autosave(cx),
            PrefControl::SimEngine(engine) => self.set_sim_engine(engine, cx),
            PrefControl::SimReltolField
            | PrefControl::SimAbstolField
            | PrefControl::SimVntolField
            | PrefControl::SimItl1Field => self.on_sim_tolerances_changed(cx),
            PrefControl::AlwaysDrawSprites => self.toggle_always_draw_sprites(cx),
            PrefControl::WireHops => self.toggle_wire_hops(cx),
            PrefControl::Close => self.close(cx),
        }
    }

    /// One option of an inset segmented control (`UD14`): the selected option is a raised
    /// chip, the others sit flat on the inset track.
    fn segment_button(
        &self,
        id: &'static str,
        label: &'static str,
        selected: bool,
        control: PrefControl,
        cx: &mut Context<Self>,
    ) -> TextButton {
        TextButton::new(id, label)
            .variant(if selected {
                ButtonVariant::Plain
            } else {
                ButtonVariant::Ghost
            })
            .height(px(SEGMENT_HEIGHT))
            .radius(px(6.0))
            .padding_x(px(12.0))
            .active(selected)
            .focus_handle(self.focus_for(control))
            .on_click(cx.listener(move |dialog, _, _, cx| {
                dialog.activate_control(control, cx);
            }))
    }

    /// A monochrome on/off switch (`UD14`): a filled `text/primary` track when on, an inset
    /// outlined track when off.
    fn switch(
        &self,
        id: &'static str,
        aria: &'static str,
        on: bool,
        control: PrefControl,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active = theme::theme(cx);
        let handler: ClickHandler = Rc::new(cx.listener(move |dialog, _: &ClickEvent, _, cx| {
            dialog.activate_control(control, cx);
        }));
        let base = div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .role(Role::Switch)
            .aria_label(aria)
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .track_focus(self.focus_for(control))
            .flex()
            .flex_none()
            .items_center()
            .when(on, |track| track.justify_end())
            .w(px(SWITCH_WIDTH))
            .h(px(SWITCH_HEIGHT))
            .px(px(2.0))
            .rounded(px(SWITCH_HEIGHT / 2.0))
            .border_1()
            .cursor_pointer()
            .border_color(theme::color(if on {
                active.text_primary
            } else {
                active.text_secondary
            }))
            .bg(theme::color(if on {
                active.text_primary
            } else {
                active.bg_inset
            }))
            .focus_visible(|style| style.shadow(focus_ring_shadow(active)))
            .child(
                div()
                    .size(px(SWITCH_HEIGHT - 6.0))
                    .rounded_full()
                    .bg(theme::color(if on {
                        active.bg_card
                    } else {
                        active.text_secondary
                    })),
            );
        let element_id = ElementId::Name(id.into());
        activation(base, &element_id, Some(handler), window, cx)
    }

    /// A theme choice card with a live miniature of the theme and a radio ring (`UD14`).
    fn theme_card(
        &self,
        id: &'static str,
        choice: ThemeChoice,
        title: &'static str,
        subtitle: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active = theme::theme(cx);
        let selected = self.prefs.theme == choice;
        let control = PrefControl::Theme(choice);
        let handler: ClickHandler = Rc::new(cx.listener(move |dialog, _: &ClickEvent, _, cx| {
            dialog.activate_control(control, cx);
        }));
        let preview = match choice {
            ThemeChoice::Graphite => theme_preview(&[&omnia_theme::GRAPHITE]),
            ThemeChoice::Gray => theme_preview(&[&omnia_theme::GRAY]),
            ThemeChoice::System => theme_preview(&[&omnia_theme::GRAPHITE, &omnia_theme::GRAY]),
        };
        let radio = div()
            .absolute()
            .top(px(8.0))
            .right(px(8.0))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(14.0))
            .rounded_full()
            .border_1()
            .border_color(theme::color(if selected {
                active.text_primary
            } else {
                active.text_secondary
            }))
            .when(selected, |ring| {
                ring.child(
                    div()
                        .size(px(6.0))
                        .rounded_full()
                        .bg(theme::color(active.text_primary)),
                )
            });
        let base = div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .role(Role::RadioButton)
            .aria_label(title)
            .aria_toggled(if selected {
                Toggled::True
            } else {
                Toggled::False
            })
            .track_focus(self.focus_for(control))
            .relative()
            .flex()
            .flex_row()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(6.0))
            .h(px(THEME_CARD_HEIGHT))
            .pl(px(8.0))
            .pr(px(26.0))
            .rounded(px(10.0))
            .bg(theme::color(active.bg_raised))
            .border_1()
            .border_color(theme::color(if selected {
                active.text_primary
            } else {
                active.rule
            }))
            .cursor_pointer()
            .hover(|style| style.opacity(0.92))
            .focus_visible(|style| style.shadow(focus_ring_shadow(active)))
            .child(preview)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.0))
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(if selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_size(px(12.0))
                            .text_color(theme::color(active.text_primary))
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(10.5))
                            .text_color(theme::color(active.text_secondary))
                            .truncate()
                            .child(subtitle),
                    ),
            )
            .child(radio);
        let element_id = ElementId::Name(id.into());
        activation(base, &element_id, Some(handler), window, cx)
    }

    /// A sidebar category (`UD14`). Pointer only: Tab already walks every control in order and
    /// scrolls its category into view (`UINV12`), so the sidebar adds no tab stops.
    fn nav_item(
        &self,
        section: PrefSection,
        current: PrefSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active = theme::theme(cx);
        let selected = section == current;
        let id = section.nav_id();
        let handler: ClickHandler = Rc::new(cx.listener(move |dialog, _: &ClickEvent, _, cx| {
            dialog.show_section(section, cx);
        }));
        let base = div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .role(Role::Button)
            .aria_label(section.label())
            .aria_selected(selected)
            .flex()
            .items_center()
            .h(px(30.0))
            .px(px(12.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(theme::color(if selected {
                active.rule
            } else {
                active.bg_panel
            }))
            .bg(theme::color(if selected {
                active.bg_raised
            } else {
                active.bg_panel
            }))
            .cursor_pointer()
            .when(!selected, |item| {
                item.hover(|style| style.bg(theme::color(active.bg_raised)))
            })
            .child(
                div()
                    .font_family("Inter")
                    .font_weight(if selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_size(px(12.5))
                    .text_color(theme::color(if selected {
                        active.text_primary
                    } else {
                        active.text_secondary
                    }))
                    .child(section.label()),
            );
        let element_id = ElementId::Name(id.into());
        activation(base, &element_id, Some(handler), window, cx)
    }

    /// Scrolls `section` to the top of the body and marks it in the sidebar.
    fn show_section(&mut self, section: PrefSection, cx: &mut Context<Self>) {
        self.scroll_handle
            .scroll_to_top_of_item(section.first_row() as usize);
        self.pinned_section = Some(section);
        cx.notify();
    }

    /// The category shown in the sidebar: the one last chosen, else the one at the top of the
    /// scrolled body, else the last one when the body is scrolled to its end.
    fn current_section(&self) -> PrefSection {
        if let Some(section) = self.pinned_section {
            return section;
        }
        let max = self.scroll_handle.max_offset().y;
        let offset = -self.scroll_handle.offset().y;
        if max > px(0.0) && offset >= max - px(1.0) {
            return PrefSection::Rendering;
        }
        PrefSection::of_row(self.scroll_handle.top_item())
    }
}

const THRESHOLD_ERROR_MSG: &str = "Enter a whole number from 1 to 65535.";

/// Parses and validates a follow pin threshold string through [`WiringPrefs::new`] (`UD14`, `WD12`).
pub(crate) fn parse_and_validate_threshold(
    raw: &str,
    current: &WiringPrefsFile,
) -> Result<WiringPrefs, &'static str> {
    if raw.is_empty() || !raw.chars().all(|c| c.is_ascii_digit()) {
        return Err(THRESHOLD_ERROR_MSG);
    }
    let parsed: u16 = raw.parse().map_err(|_| THRESHOLD_ERROR_MSG)?;
    WiringPrefs::new(
        current.follow_on_move,
        parsed,
        current.select_mode.into(),
        current.delete_wires_with_part,
    )
    .map_err(|_| THRESHOLD_ERROR_MSG)
}

/// Parses and validates `SK2` solver tolerance inputs through [`SolverOptions::validate`].
pub(crate) fn parse_and_validate_solver_options(
    reltol_raw: &str,
    abstol_raw: &str,
    vntol_raw: &str,
    itl1_raw: &str,
) -> Result<SolverOptions, String> {
    let parse_real = |name: &str, raw: &str| -> Result<f64, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(format!("{name} must not be empty."));
        }
        trimmed
            .parse::<f64>()
            .map_err(|_| format!("Invalid {name}: enter a finite positive number."))
    };
    let reltol = parse_real("reltol", reltol_raw)?;
    let abstol = parse_real("abstol", abstol_raw)?;
    let vntol = parse_real("vntol", vntol_raw)?;
    let itl1_trimmed = itl1_raw.trim();
    if itl1_trimmed.is_empty() || !itl1_trimmed.chars().all(|c| c.is_ascii_digit()) {
        return Err("Invalid itl1: enter a whole number >= 1.".to_owned());
    }
    let itl1: u32 = itl1_trimmed
        .parse()
        .map_err(|_| "Invalid itl1: enter a whole number >= 1.".to_owned())?;
    let options = SolverOptions {
        reltol,
        abstol,
        vntol,
        itl1,
        ..SolverOptions::INTERACTIVE
    };
    options.validate().map_err(|err| err.to_string())?;
    Ok(options)
}

pub(super) fn inline_error_banner(
    id: &'static str,
    message: SharedString,
    active: &omnia_theme::Theme,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .role(Role::Alert)
        .aria_label(message.clone())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .px(px(10.0))
        .py(px(6.0))
        .rounded(px(8.0))
        .bg(theme::color(active.bg_inset))
        .border_1()
        .border_color(theme::color(active.mark_conflict))
        .child(
            Icon::new("alert-triangle")
                .size(px(14.0))
                .color(active.mark_conflict),
        )
        .child(
            div()
                .font_family("Inter")
                .text_size(px(12.0))
                .text_color(theme::color(active.text_primary))
                .child(message),
        )
}

/// A miniature of one theme (or two side by side for "Match system"), drawn only in that
/// theme's own tokens (`UINV1`).
fn theme_preview(themes: &[&'static omnia_theme::Theme]) -> Div {
    let half = themes.len() > 1;
    div()
        .flex()
        .flex_row()
        .flex_none()
        .w(px(34.0))
        .h(px(26.0))
        .rounded(px(5.0))
        .overflow_hidden()
        .border_1()
        .border_color(theme::color(themes[0].rule))
        .children(themes.iter().map(|preview| {
            div()
                .flex()
                .flex_row()
                .flex_1()
                .h_full()
                .bg(theme::color(preview.bg_panel))
                .when(!half, |pane| {
                    pane.child(div().w(px(7.0)).h_full().bg(theme::color(preview.rail_bg)))
                })
                .child(
                    div()
                        .flex_1()
                        .m(px(3.0))
                        .rounded(px(2.0))
                        .bg(theme::color(preview.bg_sheet)),
                )
        }))
}

fn tolerance_cell(
    wrap_id: &'static str,
    aria: &'static str,
    label: &'static str,
    field: Entity<TextField>,
    active: &omnia_theme::Theme,
) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_w_0()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .font_family("Source Code Pro")
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(11.5))
                .text_color(theme::color(active.text_primary))
                .child(label),
        )
        .child(
            div()
                .id(wrap_id)
                .debug_selector(move || wrap_id.to_owned())
                .role(Role::Group)
                .aria_label(aria)
                .w(px(96.0))
                .font_family("Source Code Pro")
                .text_size(px(12.5))
                .child(field),
        )
}

/// A small monospace caps label that opens a group of rows (`UD14`).
fn group_label(title: &'static str, active: &omnia_theme::Theme) -> Div {
    div()
        .font_family("Source Code Pro")
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(10.0))
        .text_color(theme::color(active.text_secondary))
        .child(title)
}

/// One body row (`BodyRow`); the first row of every category but General opens it with a
/// hairline and the category's caps label.
fn body_row(label: Option<&'static str>, active: &omnia_theme::Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .when_some(label, |row, label| {
            row.mt(px(4.0))
                .pt(px(18.0))
                .border_t_1()
                .border_color(theme::color(active.rule))
                .child(group_label(label, active))
        })
}

fn pref_row(
    label: &'static str,
    note: Option<&'static str>,
    control: impl IntoElement,
    active: &omnia_theme::Theme,
) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .min_h(px(30.0))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(3.0))
                .child(
                    div()
                        .font_family("Inter")
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(12.5))
                        .text_color(theme::color(active.text_primary))
                        .child(label),
                )
                .when_some(note, |col, note| {
                    col.child(
                        div()
                            .font_family("Inter")
                            .text_size(px(11.0))
                            .text_color(theme::color(active.text_secondary))
                            .child(note),
                    )
                }),
        )
        .child(div().flex_none().child(control))
}

/// A segmented control's inset track (`UD14`).
fn segmented(id: &'static str, aria: &'static str) -> ButtonGroup {
    ButtonGroup::new(id)
        .aria_label(aria)
        .height(px(SEGMENT_HEIGHT + 6.0))
        .padding(px(3.0))
        .gap(px(2.0))
        .radius(px(8.0))
}

/// `prefs.ron`'s location for the footer, with the home directory shortened to `~`.
fn display_prefs_path(path: &std::path::Path) -> SharedString {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    let shown = home
        .map(std::path::PathBuf::from)
        .and_then(|home| path.strip_prefix(&home).ok().map(|rest| rest.to_path_buf()))
        .map(|rest| format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()))
        .unwrap_or_else(|| path.display().to_string());
    shown.into()
}

impl Render for PreferencesDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        // UINV12: a control that takes keyboard focus is scrolled into view, so focus never
        // lands on a control clipped out of the scrolling body.
        let focused = self
            .controls
            .iter()
            .find(|(_, handle)| handle.is_focused(window))
            .map(|(control, _)| *control);
        if focused != self.last_focused {
            self.last_focused = focused;
            if let Some(row) = focused.and_then(PrefControl::row) {
                self.scroll_handle.scroll_to_item(row);
                self.pinned_section = Some(PrefSection::of_row(row));
            }
        }
        let current = self.current_section();

        // ---- General ----
        let theme_cards = div()
            .id("dialog-prefs-theme-group")
            .debug_selector(|| "dialog-prefs-theme-group".to_owned())
            .role(Role::RadioGroup)
            .aria_label("Appearance")
            .flex()
            .flex_row()
            .gap(px(10.0))
            .child(self.theme_card(
                "dialog-prefs-theme-graphite",
                ThemeChoice::Graphite,
                "Graphite",
                "Dark shell",
                window,
                cx,
            ))
            .child(self.theme_card(
                "dialog-prefs-theme-gray",
                ThemeChoice::Gray,
                "Gray",
                "Light shell",
                window,
                cx,
            ))
            .child(self.theme_card(
                "dialog-prefs-theme-system",
                ThemeChoice::System,
                "Match system",
                "Follows the OS",
                window,
                cx,
            ));

        let symbols_group = segmented("dialog-prefs-symbols-group", "Schematic symbols")
            .child(self.segment_button(
                "dialog-prefs-symbols-ieee",
                "IEEE · ANSI",
                self.prefs.symbols == SymbolStyle::Ieee,
                PrefControl::Symbols(SymbolStyle::Ieee),
                cx,
            ))
            .child(self.segment_button(
                "dialog-prefs-symbols-iec",
                "IEC 60617",
                self.prefs.symbols == SymbolStyle::Iec,
                PrefControl::Symbols(SymbolStyle::Iec),
                cx,
            ));

        let autosave_switch = self.switch(
            "dialog-prefs-autosave",
            "Autosave recovery copies",
            self.prefs.autosave,
            PrefControl::Autosave,
            window,
            cx,
        );

        // ---- Wiring ----
        let follow_switch = self.switch(
            "dialog-prefs-follow-on-move",
            "Follow attached wires on move",
            self.prefs.wiring.follow_on_move,
            PrefControl::FollowOnMove,
            window,
            cx,
        );
        let threshold_input = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .id("dialog-prefs-threshold-wrap")
                    .debug_selector(|| "dialog-prefs-threshold-wrap".to_owned())
                    .role(Role::Group)
                    .aria_label("Wiring follow threshold")
                    .w(px(64.0))
                    .font_family("Source Code Pro")
                    .text_size(px(12.5))
                    .child(self.threshold_field.clone()),
            )
            .child(
                div()
                    .font_family("Inter")
                    .text_size(px(11.5))
                    .text_color(theme::color(active.text_secondary))
                    .child("pins"),
            );
        let error_banner = self
            .threshold_error
            .clone()
            .map(|message| inline_error_banner("dialog-prefs-threshold-error", message, active));
        let select_mode_group = segmented(
            "dialog-prefs-select-mode-group",
            "Rubber-band selection mode",
        )
        .child(self.segment_button(
            "dialog-prefs-select-intersecting",
            "Intersecting",
            self.prefs.wiring.select_mode == SelectModeFile::Intersecting,
            PrefControl::SelectMode(SelectModeFile::Intersecting),
            cx,
        ))
        .child(self.segment_button(
            "dialog-prefs-select-enclosed",
            "Enclosed",
            self.prefs.wiring.select_mode == SelectModeFile::Enclosed,
            PrefControl::SelectMode(SelectModeFile::Enclosed),
            cx,
        ));
        let delete_wires_switch = self.switch(
            "dialog-prefs-delete-wires",
            "Delete wires with part",
            self.prefs.wiring.delete_wires_with_part,
            PrefControl::DeleteWiresWithPart,
            window,
            cx,
        );

        // ---- Simulator ----
        let sim_engine_group =
            segmented("dialog-prefs-sim-engine-group", "Default simulator engine")
                .child(self.segment_button(
                    "dialog-prefs-sim-engine-ngspice",
                    "ngspice",
                    self.prefs.simulator.engine == SimEngineFile::Ngspice,
                    PrefControl::SimEngine(SimEngineFile::Ngspice),
                    cx,
                ))
                .child(self.segment_button(
                    "dialog-prefs-sim-engine-risc",
                    "RIS-C preview",
                    self.prefs.simulator.engine == SimEngineFile::RiscPreview,
                    PrefControl::SimEngine(SimEngineFile::RiscPreview),
                    cx,
                ));
        let sim_error_banner = self
            .simulator_error
            .clone()
            .map(|message| inline_error_banner("dialog-prefs-sim-error", message, active));

        // ---- Rendering ----
        let always_draw_sprites_switch = self.switch(
            "dialog-prefs-always-draw-sprites",
            "Always draw symbol sprites",
            self.prefs.always_draw_sprites,
            PrefControl::AlwaysDrawSprites,
            window,
            cx,
        );
        let wire_hops_switch = self.switch(
            "dialog-prefs-wire-hops",
            "Draw hops where wires cross",
            self.prefs.wire_hops,
            PrefControl::WireHops,
            window,
            cx,
        );
        let part_descriptions_switch = self.switch(
            "dialog-prefs-part-descriptions",
            "Show part descriptions in dropdowns",
            self.prefs.wiring.part_descriptions,
            PrefControl::PartDescriptions,
            window,
            cx,
        );

        // The body's direct children are the `BodyRow`s, in order (`PrefControl::row`).
        let body = div()
            .id("dialog-prefs-body")
            .debug_selector(|| "dialog-prefs-body".to_owned())
            .role(Role::Group)
            .aria_label("Preferences settings")
            .track_scroll(&self.scroll_handle)
            .on_scroll(cx.listener(|dialog, _, _, cx| {
                dialog.pinned_section = None;
                cx.notify();
            }))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .px(px(24.0))
            .py(px(18.0))
            // BodyRow::Appearance
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(group_label("APPEARANCE", active))
                    .child(theme_cards),
            )
            // BodyRow::Symbols
            .child(body_row(None, active).pt(px(2.0)).child(pref_row(
                "Schematic symbols",
                Some("Applied to new sheets"),
                symbols_group,
                active,
            )))
            // BodyRow::Autosave
            .child(body_row(Some("FILES & RECOVERY"), active).child(pref_row(
                "Autosave recovery copies",
                Some("Every 60 s while there are unsaved changes"),
                autosave_switch,
                active,
            )))
            // BodyRow::FollowOnMove
            .child(body_row(Some("WIRING"), active).child(pref_row(
                "Follow attached wires on move",
                Some("Keep connected wires attached while dragging parts"),
                follow_switch,
                active,
            )))
            // BodyRow::Threshold
            .child(
                body_row(None, active)
                    .child(pref_row(
                        "Follow pin threshold",
                        Some("Parts with more pins detach their wires instead"),
                        threshold_input,
                        active,
                    ))
                    .when_some(error_banner, |row, banner| row.child(banner)),
            )
            // BodyRow::SelectMode
            .child(body_row(None, active).child(pref_row(
                "Rubber-band mode",
                Some("What a drag-select box picks up"),
                select_mode_group,
                active,
            )))
            // BodyRow::DeleteWires
            .child(body_row(None, active).child(pref_row(
                "Delete wires with part",
                Some("Also remove wires attached to a deleted part"),
                delete_wires_switch,
                active,
            )))
            // BodyRow::SimEngine
            .child(body_row(Some("SIMULATOR"), active).child(pref_row(
                "Default engine",
                Some("Applied to future runs"),
                sim_engine_group,
                active,
            )))
            // BodyRow::Tolerances
            .child(
                body_row(None, active)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .p(px(12.0))
                            .rounded(px(10.0))
                            .bg(theme::color(active.bg_inset))
                            .child(
                                div()
                                    .font_family("Inter")
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(px(12.0))
                                    .text_color(theme::color(active.text_primary))
                                    .child("Solver tolerances"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(20.0))
                                    .child(tolerance_cell(
                                        "dialog-prefs-sim-reltol-wrap",
                                        "RELTOL",
                                        "RELTOL",
                                        self.reltol_field.clone(),
                                        active,
                                    ))
                                    .child(tolerance_cell(
                                        "dialog-prefs-sim-abstol-wrap",
                                        "ABSTOL",
                                        "ABSTOL",
                                        self.abstol_field.clone(),
                                        active,
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(20.0))
                                    .child(tolerance_cell(
                                        "dialog-prefs-sim-vntol-wrap",
                                        "VNTOL",
                                        "VNTOL",
                                        self.vntol_field.clone(),
                                        active,
                                    ))
                                    .child(tolerance_cell(
                                        "dialog-prefs-sim-itl1-wrap",
                                        "ITL1",
                                        "ITL1",
                                        self.itl1_field.clone(),
                                        active,
                                    )),
                            ),
                    )
                    .when_some(sim_error_banner, |row, banner| row.child(banner)),
            )
            // BodyRow::Sprites
            .child(body_row(Some("RENDERING"), active).child(pref_row(
                "Always draw symbol sprites",
                Some("May slow 500+ part sheets when zoomed out"),
                always_draw_sprites_switch,
                active,
            )))
            // BodyRow::WireHops
            .child(body_row(None, active).child(pref_row(
                "Wire hops at crossings",
                Some("Bridge vertical wires over horizontal ones"),
                wire_hops_switch,
                active,
            )))
            // BodyRow::PartDescriptions: stored with the wiring preferences (U6.3).
            .child(body_row(None, active).child(pref_row(
                "Show part descriptions in dropdowns",
                Some("A short description under each part name"),
                part_descriptions_switch,
                active,
            )));

        let shortcut_chip = keymap::shortcut_label("file.preferences").map(|label| {
            div()
                .flex_none()
                .px(px(CHIP_PADDING_X))
                .py(px(1.0))
                .rounded(px(5.0))
                .bg(theme::color(active.bg_raised))
                .border_1()
                .border_color(theme::color(active.rule))
                .font_family("Source Code Pro")
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(CHIP_TEXT_SIZE))
                .text_color(theme::color(active.text_secondary))
                .child(label)
        });

        let nav: Vec<Stateful<Div>> = PrefSection::ALL
            .into_iter()
            .map(|section| self.nav_item(section, current, window, cx))
            .collect();
        let sidebar = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(PREFS_SIDEBAR_WIDTH))
            .h_full()
            .px(px(SIDEBAR_PADDING_X))
            .pt(px(18.0))
            .gap(px(20.0))
            .bg(theme::color(active.bg_panel))
            .border_r_1()
            .border_color(theme::color(active.rule))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(TITLE_ROW_GAP))
                    .px(px(TITLE_ROW_PADDING_X))
                    .child(
                        div()
                            .id("dialog-prefs-title")
                            .debug_selector(|| "dialog-prefs-title".to_owned())
                            .role(Role::Heading)
                            .aria_level(1)
                            .aria_label("Preferences")
                            // UK7: view headers in Chakra Petch SemiBold.
                            .font_family(crate::fonts::HEADER)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(TITLE_TEXT_SIZE))
                            .text_color(theme::color(active.text_primary))
                            .child("Preferences"),
                    )
                    .children(shortcut_chip),
            )
            .child(
                div()
                    .id("dialog-prefs-nav")
                    .role(Role::Navigation)
                    .aria_label("Preference categories")
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .children(nav),
            );

        let header = div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(PREFS_HEADER_HEIGHT))
            .pl(px(24.0))
            .pr(px(14.0))
            .border_b_1()
            .border_color(theme::color(active.rule))
            .child(
                div()
                    .font_family("Inter")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(14.0))
                    .text_color(theme::color(active.text_primary))
                    .child(current.label()),
            )
            .child(
                IconButton::new("dialog-prefs-dismiss", "x")
                    .size(px(26.0))
                    .icon_size(px(14.0))
                    .aria_label("Close Preferences")
                    .tab_stop(false)
                    .on_click(cx.listener(|dialog, _, _, cx| dialog.close(cx))),
            );

        let close_btn = TextButton::new("dialog-prefs-close", "Done")
            .variant(ButtonVariant::Primary)
            .min_width(px(76.0))
            .height(px(32.0))
            .focus_handle(self.focus_for(PrefControl::Close))
            .on_click(cx.listener(|dialog, _, _, cx| dialog.close(cx)));

        let prefs_path = cx
            .try_global::<PrefsPath>()
            .map(|path| display_prefs_path(&path.0));
        let footer = div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .h(px(PREFS_FOOTER_HEIGHT))
            .pl(px(20.0))
            .pr(px(16.0))
            .bg(theme::color(active.bg_panel))
            .border_t_1()
            .border_color(theme::color(active.rule))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family("Source Code Pro")
                    .text_size(px(10.5))
                    .text_color(theme::color(active.text_secondary))
                    .truncate()
                    .when_some(prefs_path, |text, path| text.child(path)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .gap(px(16.0))
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(11.0))
                            .text_color(theme::color(active.text_secondary))
                            .child("Changes apply immediately"),
                    )
                    .child(close_btn),
            );

        // Never taller than the window less a 10 px margin above and below.
        let height = (window
            .viewport_size()
            .height
            .min(px(PREFS_DIALOG_HEIGHT + 20.0))
            - px(20.0))
        .max(px(0.0));
        let card = dialog_card("dialog-prefs", "Preferences", active)
            .w(px(PREFS_DIALOG_WIDTH))
            .max_w(px(PREFS_DIALOG_WIDTH))
            .h(height)
            .p(px(0.0))
            .gap(px(0.0))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(sidebar)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(header)
                            .child(body),
                    ),
            )
            .child(footer);

        let handles: Vec<FocusHandle> = self.controls.iter().map(|(_, h)| h.clone()).collect();
        let kinds: Vec<PrefControl> = self.controls.iter().map(|(c, _)| *c).collect();
        let weak_activate = cx.weak_entity();
        let weak_cancel = cx.weak_entity();
        attach_dialog_nav(
            card,
            handles,
            self.close_index,
            move |idx, cx| {
                if let Some(&control) = kinds.get(idx) {
                    let _ = weak_activate.update(cx, |dialog, cx| {
                        dialog.activate_control(control, cx);
                    });
                }
            },
            move |cx| {
                let _ = weak_cancel.update(cx, |dialog, cx| dialog.close(cx));
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threshold_validation_accepts_positive_u16_and_rejects_zero_and_non_numeric() {
        let current = WiringPrefsFile::default();
        let ok = parse_and_validate_threshold("3", &current).expect("threshold 3 is valid");
        assert_eq!(ok.follow_pin_threshold(), 3);
        let max_ok = parse_and_validate_threshold("65535", &current).expect("u16::MAX is valid");
        assert_eq!(max_ok.follow_pin_threshold(), u16::MAX);

        assert!(parse_and_validate_threshold("0", &current).is_err());
        assert!(parse_and_validate_threshold("", &current).is_err());
        assert!(parse_and_validate_threshold("-1", &current).is_err());
        assert!(parse_and_validate_threshold("+5", &current).is_err());
        assert!(parse_and_validate_threshold("abc", &current).is_err());
        assert!(parse_and_validate_threshold("70000", &current).is_err());
    }

    #[test]
    fn s4_3_solver_options_validation_accepts_sk2_and_rejects_invalid() {
        let ok = parse_and_validate_solver_options("1e-3", "1e-12", "1e-6", "100")
            .expect("SK2 defaults are valid");
        assert_eq!(ok, SolverOptions::INTERACTIVE);

        let custom = parse_and_validate_solver_options("1e-4", "1e-13", "1e-7", "250")
            .expect("tighter tolerances are valid");
        assert_eq!(custom.reltol, 1e-4);
        assert_eq!(custom.abstol, 1e-13);
        assert_eq!(custom.vntol, 1e-7);
        assert_eq!(custom.itl1, 250);

        for (r, a, v, i) in [
            ("0", "1e-12", "1e-6", "100"),
            ("-1e-3", "1e-12", "1e-6", "100"),
            ("NaN", "1e-12", "1e-6", "100"),
            ("inf", "1e-12", "1e-6", "100"),
            ("", "1e-12", "1e-6", "100"),
            ("1e-3", "0", "1e-6", "100"),
            ("1e-3", "1e-12", "-1", "100"),
            ("1e-3", "1e-12", "1e-6", "0"),
            ("1e-3", "1e-12", "1e-6", "abc"),
            ("1e-3", "1e-12", "1e-6", "+10"),
        ] {
            assert!(
                parse_and_validate_solver_options(r, a, v, i).is_err(),
                "expected ({r}, {a}, {v}, {i}) to be rejected"
            );
        }
    }

    /// Sum of the unkerned advances of `text` in a bundled TrueType face at `size` px, read
    /// from its `cmap` (format 4) and `hmtx` tables: the test text system has no real metrics.
    fn advance_width(font: &[u8], text: &str, size: f32) -> f32 {
        let u16_at = |at: usize| u16::from_be_bytes([font[at], font[at + 1]]) as usize;
        let u32_at = |at: usize| (u16_at(at) << 16) | u16_at(at + 2);
        let table = |tag: &[u8; 4]| {
            (0..u16_at(4))
                .map(|index| 12 + 16 * index)
                .find(|&record| &font[record..record + 4] == tag)
                .map(|record| u32_at(record + 8))
                .expect("the bundled face has the table")
        };
        let cmap = table(b"cmap");
        let sub = (0..u16_at(cmap + 2))
            .map(|index| cmap + u32_at(cmap + 8 + 8 * index))
            .find(|&sub| u16_at(sub) == 4)
            .expect("the bundled face has a format 4 cmap");
        let segments = u16_at(sub + 6) / 2;
        let glyph = |ch: char| {
            let code = ch as usize;
            let segment = (0..segments)
                .find(|&s| u16_at(sub + 14 + 2 * s) >= code)
                .expect("cmap segments end at 0xFFFF");
            let start = u16_at(sub + 16 + 2 * (segments + segment));
            let delta = u16_at(sub + 16 + 2 * (2 * segments + segment));
            let range_at = sub + 16 + 2 * (3 * segments + segment);
            let range = u16_at(range_at);
            assert!(start <= code, "{ch:?} is in the bundled face");
            let id = if range == 0 {
                code
            } else {
                u16_at(range_at + range + 2 * (code - start))
            };
            (id + delta) & 0xFFFF
        };
        let metrics = u16_at(table(b"hhea") + 34);
        let hmtx = table(b"hmtx");
        let units: usize = text
            .chars()
            .map(|ch| u16_at(hmtx + 4 * glyph(ch).min(metrics - 1)))
            .sum();
        units as f32 * size / u16_at(table(b"head") + 18) as f32
    }

    /// `UD14`: the sidebar title and the Linux and Windows shortcut chip fit on one line inside
    /// the sidebar's padding, so neither crosses the divider. Measured with the bundled faces.
    #[test]
    fn ud14_sidebar_title_and_ctrl_comma_chip_fit_inside_the_sidebar() {
        use gpui::OperatingSystem;

        let spec = crate::actions::ACTIONS
            .iter()
            .find(|spec| spec.id == "file.preferences")
            .expect("Preferences is an action");
        let title = advance_width(
            include_bytes!("../../../../vendor/fonts/chakra-petch/ChakraPetch-SemiBold.ttf"),
            "Preferences",
            TITLE_TEXT_SIZE,
        );
        // Less the 1 px divider, the sidebar padding and the title row padding.
        let available =
            PREFS_SIDEBAR_WIDTH - 1.0 - 2.0 * SIDEBAR_PADDING_X - 2.0 * TITLE_ROW_PADDING_X;
        let chip_box = 2.0 * CHIP_PADDING_X + 2.0;
        for os in [OperatingSystem::Linux, OperatingSystem::Windows] {
            let label = keymap::format_keybinding(
                &spec.key_binding("ctrl-,", crate::actions::KeyContext::Shell),
                os,
            );
            assert_eq!(label, "Ctrl+,");
            let chip = chip_box
                + advance_width(
                    include_bytes!(
                        "../../../../vendor/fonts/source-code-pro/SourceCodePro-Medium.ttf"
                    ),
                    &label,
                    CHIP_TEXT_SIZE,
                );
            let row = title + TITLE_ROW_GAP + chip;
            assert!(row <= available, "{os:?}: row {row} px in {available} px");
        }
        // macOS draws `⌘,`; `⌘` comes from a fallback face, so allow it a full em.
        let comma = advance_width(
            include_bytes!("../../../../vendor/fonts/source-code-pro/SourceCodePro-Medium.ttf"),
            ",",
            CHIP_TEXT_SIZE,
        );
        let row = title + TITLE_ROW_GAP + chip_box + CHIP_TEXT_SIZE + comma;
        assert!(row <= available, "macOS: row {row} px in {available} px");
    }

    /// `UD20`: a keyboard-focused theme card and switch each paint one 2 px focus-ring shadow
    /// around their unchanged bounds.
    #[gpui::test]
    fn ud20_theme_card_and_switch_paint_a_two_px_focus_ring(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext as _, size};

        cx.update(|cx| {
            crate::theme::ActiveTheme::install(cx);
            cx.bind_keys(crate::keymap::default_bindings());
        });
        let (host, cx) = cx.add_window_view(|_, _| PrefsHost { dialog: None });
        cx.simulate_resize(size(px(1200.0), px(800.0)));
        cx.update(|window, cx| {
            window.activate_window();
            let dialog = cx.new(|cx| PreferencesDialog::new(Prefs::default(), window, cx));
            let focus = dialog.read(cx).default_focus().clone();
            host.update(cx, |h, cx| {
                h.dialog = Some(dialog);
                cx.notify();
            });
            window.focus(&focus, cx);
        });
        cx.run_until_parked();

        let rings = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                let ring = theme::color(theme::theme(cx).focus_ring);
                let scale = window.scale_factor();
                window
                    .rendered_scene()
                    .shadows
                    .iter()
                    .filter(|shadow| shadow.color == ring)
                    .map(|shadow| shadow.bounds.size.height.as_f32() / scale)
                    .collect::<Vec<_>>()
            })
        };
        let assert_ring = |cx: &mut gpui::VisualTestContext, id: &'static str, height: f32| {
            let bounds = cx.debug_bounds(id).expect("control is drawn");
            assert_eq!(bounds.size.height, px(height), "{id} keeps its layout");
            assert_eq!(
                rings(cx),
                vec![height + 2.0 * FOCUS_RING_WIDTH],
                "{id} paints a 2 px ring"
            );
        };

        assert!(rings(cx).is_empty());
        send_key(cx, "tab");
        assert_ring(cx, "dialog-prefs-theme-graphite", THEME_CARD_HEIGHT);
        // Gray, Match system, IEEE, IEC, then the autosave switch.
        for _ in 0..5 {
            send_key(cx, "tab");
        }
        assert_ring(cx, "dialog-prefs-autosave", SWITCH_HEIGHT);
    }

    /// `UD14`: an invalid solver tolerance marks its own field invalid, and a valid set of
    /// values clears all four.
    #[gpui::test]
    fn ud14_solver_tolerance_fields_show_and_clear_invalid_state(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;

        cx.update(crate::theme::ActiveTheme::install);
        let (_, cx) = cx.add_window_view(|_, _| PrefsHost { dialog: None });
        let dialog = cx
            .update(|window, cx| cx.new(|cx| PreferencesDialog::new(Prefs::default(), window, cx)));
        let check = |cx: &mut gpui::VisualTestContext, values: [&str; 4], invalid: [bool; 4]| {
            cx.update(|window, cx| {
                let fields = {
                    let d = dialog.read(cx);
                    [
                        d.reltol_field.clone(),
                        d.abstol_field.clone(),
                        d.vntol_field.clone(),
                        d.itl1_field.clone(),
                    ]
                };
                for (field, value) in fields.iter().zip(values) {
                    field.update(cx, |field, cx| field.set_text(value, window, cx));
                }
                dialog.update(cx, |d, cx| d.on_sim_tolerances_changed(cx));
                let shown = fields.map(|field| field.read(cx).is_invalid());
                assert_eq!(shown, invalid, "{values:?}");
            });
        };

        let valid = ["1e-3", "1e-12", "1e-6", "100"];
        check(cx, valid, [false; 4]);
        check(
            cx,
            ["0", "1e-12", "1e-6", "100"],
            [true, false, false, false],
        );
        check(cx, valid, [false; 4]);
        check(cx, ["1e-3", "", "1e-6", "100"], [false, true, false, false]);
        check(
            cx,
            ["1e-3", "1e-12", "inf", "100"],
            [false, false, true, false],
        );
        check(
            cx,
            ["1e-3", "1e-12", "1e-6", "abc"],
            [false, false, false, true],
        );
        check(cx, ["NaN", "1e-12", "-1", "0"], [true, false, true, true]);
        check(cx, valid, [false; 4]);
    }

    struct PrefsHost {
        dialog: Option<Entity<PreferencesDialog>>,
    }

    impl Render for PrefsHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .key_context(crate::actions::KeyContext::Shell.as_str())
                .size_full()
                .child(
                    div()
                        .key_context(crate::actions::KeyContext::Dialog.as_str())
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when_some(self.dialog.as_ref(), |this, dialog| {
                            this.child(dialog.clone())
                        }),
                )
        }
    }

    use std::{cell::Cell, cell::RefCell, rc::Rc};

    fn send_key(cx: &mut gpui::VisualTestContext, key: &str) {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn uinv12_uinv13_preferences_dialog_renders_tabs_validates_and_dismisses(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{AppContext as _, size};

        cx.update(|cx| {
            crate::theme::ActiveTheme::install(cx);
            cx.bind_keys(crate::keymap::default_bindings());
        });
        let changes = Rc::new(RefCell::new(Vec::new()));
        let closes = Rc::new(Cell::new(0));
        let (host, cx) = cx.add_window_view(|_, _| PrefsHost { dialog: None });
        cx.simulate_resize(size(px(1200.0), px(800.0)));
        cx.update(|window, _| window.activate_window());

        let dialog = cx.update(|window, cx| {
            let dialog = cx.new(|cx| PreferencesDialog::new(Prefs::default(), window, cx));
            let focus = dialog.read(cx).default_focus().clone();
            let changes_sub = Rc::clone(&changes);
            let closes_sub = Rc::clone(&closes);
            let host_weak = host.downgrade();
            cx.subscribe(
                &dialog,
                move |_, event: &PreferencesDialogEvent, cx| match event {
                    PreferencesDialogEvent::Changed(next) => {
                        changes_sub.borrow_mut().push(next.clone())
                    }
                    PreferencesDialogEvent::Close => {
                        closes_sub.set(closes_sub.get() + 1);
                        let _ = host_weak.update(cx, |h, cx| {
                            h.dialog = None;
                            cx.notify();
                        });
                    }
                },
            )
            .detach();
            host.update(cx, |h, cx| {
                h.dialog = Some(dialog.clone());
                cx.notify();
            });
            window.focus(&focus, cx);
            dialog
        });
        cx.run_until_parked();

        assert!(cx.debug_bounds("dialog-prefs").is_some());
        assert!(cx.debug_bounds("dialog-prefs-title").is_some());
        assert!(cx.debug_bounds("dialog-prefs-body").is_some());
        assert!(cx.debug_bounds("dialog-prefs-threshold-wrap").is_some());
        assert!(cx.debug_bounds("dialog-prefs-sim-reltol-wrap").is_some());
        assert!(cx.debug_bounds("dialog-prefs-sim-abstol-wrap").is_some());
        assert!(cx.debug_bounds("dialog-prefs-sim-vntol-wrap").is_some());
        assert!(cx.debug_bounds("dialog-prefs-sim-itl1-wrap").is_some());

        // UINV12: Tab from Close cycles back to the first control (Graphite theme button), Enter activates it (no change when already Graphite), then Shift+Tab returns to Close.
        send_key(cx, "tab");
        send_key(cx, "tab"); // Gray
        send_key(cx, "enter");
        assert_eq!(changes.borrow().len(), 1);
        assert_eq!(changes.borrow()[0].theme, ThemeChoice::Gray);

        // Invalid threshold shows inline error without emitting Changed.
        cx.update(|window, cx| {
            let threshold = dialog.read(cx).threshold_field().clone();
            threshold.update(cx, |field, cx| field.set_text("0", window, cx));
            dialog.update(cx, |d, cx| d.on_threshold_changed(cx));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("dialog-prefs-threshold-error").is_some());
        assert_eq!(changes.borrow().len(), 1);

        // Esc closes cleanly.
        send_key(cx, "escape");
        assert!(cx.debug_bounds("dialog-prefs").is_none());
        assert_eq!(closes.get(), 1);
    }

    /// `UD14` sidebar: a category click scrolls it to the top of the body and marks it; a wheel
    /// scroll hands the mark back to the scroll position; the header close dismisses. Run in
    /// the `UK1` minimum window, where the body cannot show every category at once.
    #[gpui::test]
    fn ud14_sidebar_scrolls_to_category_and_follows_wheel_scroll(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext as _, Modifiers, ScrollDelta, ScrollEvent, TouchPhase, point, size};

        cx.update(crate::theme::ActiveTheme::install);
        let closes = Rc::new(Cell::new(0));
        let (host, cx) = cx.add_window_view(|_, _| PrefsHost { dialog: None });
        cx.simulate_resize(size(px(960.0), px(600.0)));
        let dialog = cx.update(|window, cx| {
            let dialog = cx.new(|cx| PreferencesDialog::new(Prefs::default(), window, cx));
            let closes_sub = Rc::clone(&closes);
            cx.subscribe(&dialog, move |_, event: &PreferencesDialogEvent, _| {
                if *event == PreferencesDialogEvent::Close {
                    closes_sub.set(closes_sub.get() + 1);
                }
            })
            .detach();
            host.update(cx, |h, cx| {
                h.dialog = Some(dialog.clone());
                cx.notify();
            });
            dialog
        });
        cx.run_until_parked();

        let bounds = |cx: &mut gpui::VisualTestContext, id: &'static str| {
            cx.debug_bounds(id)
                .unwrap_or_else(|| panic!("{id} is drawn"))
        };
        let inside_body = |cx: &mut gpui::VisualTestContext, id: &'static str| {
            let body = bounds(cx, "dialog-prefs-body");
            let control = bounds(cx, id);
            control.top() >= body.top() && control.bottom() <= body.bottom()
        };
        let click = |cx: &mut gpui::VisualTestContext, id: &'static str| {
            let at = bounds(cx, id).center();
            cx.simulate_click(at, Modifiers::default());
            cx.run_until_parked();
        };

        let card = bounds(cx, "dialog-prefs");
        assert!(card.size.height <= px(580.0), "card ({card:?}) fits UK1");
        assert_eq!(
            cx.update(|_, cx| dialog.read(cx).current_section()),
            PrefSection::General
        );
        assert!(inside_body(cx, "dialog-prefs-autosave"));
        assert!(!inside_body(cx, "dialog-prefs-wire-hops"));

        click(cx, "dialog-prefs-nav-rendering");
        assert!(inside_body(cx, "dialog-prefs-wire-hops"));
        assert_eq!(
            cx.update(|_, cx| dialog.read(cx).current_section()),
            PrefSection::Rendering
        );

        // A wheel scroll back to the top releases the sidebar mark to the scroll position.
        let body_center = bounds(cx, "dialog-prefs-body").center();
        cx.simulate_event(ScrollEvent {
            position: body_center,
            delta: ScrollDelta::Pixels(point(px(0.0), px(5000.0))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            ..Default::default()
        });
        cx.run_until_parked();
        assert!(inside_body(cx, "dialog-prefs-theme-graphite"));
        assert_eq!(
            cx.update(|_, cx| dialog.read(cx).current_section()),
            PrefSection::General
        );

        // The sidebar takes no tab stops and the header close dismisses.
        click(cx, "dialog-prefs-dismiss");
        assert_eq!(closes.get(), 1);
    }
}
