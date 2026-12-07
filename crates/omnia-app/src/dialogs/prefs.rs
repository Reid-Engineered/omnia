//! Modal Preferences dialog (`UD5`, `UD14`, `UD16`, `WD12`, `WK10`, `UQ1`, `UQ5`, `UQ12`,
//! `UINV1`, `UINV13`).
//!
//! Covers every section of `UD14`:
//! - Appearance (`Graphite`, `Gray`, `Match system`)
//! - Schematic symbols (`IEEE`, `IEC`; stored for new sheets, `UQ12`)
//! - Wiring (the four `WK10` preferences, validated through [`omnia_doc::prefs::WiringPrefs::new`])
//! - Files (autosave recovery copies, `UQ5`)
//!
//! Valid changes emit [`PreferencesDialogEvent::Changed`] at once so `Shell` updates the global
//! [`Prefs`] and writes `prefs.ron` atomically. Invalid threshold inputs (empty, non-numeric, `0`,
//! or overflow) are rejected inline without mutating [`Prefs`] or writing to disk.

use super::{attach_dialog_nav, dialog_card};
use crate::{
    persist::{Prefs, SelectModeFile, SymbolStyle, WiringPrefsFile},
    theme::{self, ThemeChoice, ThemeObserver},
    widgets::{
        ButtonGroup, ButtonVariant, Icon, TextButton,
        text_field::{TextField, TextFieldEvent},
    },
};
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Focusable as _, FontWeight, IntoElement,
    ParentElement as _, Render, Role, ScrollHandle, SharedString, Subscription, Window, div,
    prelude::*, px,
};
use omnia_doc::prefs::WiringPrefs;

/// Wider modal width for Preferences so controls and descriptions stay on single rows (`UD14`).
pub const PREFS_DIALOG_WIDTH: f32 = 500.0;

/// Events emitted by [`PreferencesDialog`].
#[derive(Clone, Debug, PartialEq, Eq)]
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
    Close,
}

/// Modal Preferences dialog (`UD14`).
pub struct PreferencesDialog {
    prefs: Prefs,
    threshold_field: Entity<TextField>,
    threshold_error: Option<SharedString>,
    _threshold_sub: Subscription,
    scroll_handle: ScrollHandle,
    controls: Vec<(PrefControl, FocusHandle)>,
    close_index: usize,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl EventEmitter<PreferencesDialogEvent> for PreferencesDialog {}

impl PreferencesDialog {
    /// Builds a Preferences dialog initialized from `prefs`.
    pub fn new(prefs: Prefs, window: &Window, cx: &mut Context<Self>) -> Self {
        let initial_threshold = prefs.wiring.follow_pin_threshold.to_string();
        let threshold_field = cx.new(|cx| {
            let mut field = TextField::new("Follow pin threshold", "8", cx);
            field.set_text(&initial_threshold, window, cx);
            field
        });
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

        let controls = vec![
            (PrefControl::Theme(ThemeChoice::Graphite), cx.focus_handle()),
            (PrefControl::Theme(ThemeChoice::Gray), cx.focus_handle()),
            (PrefControl::Theme(ThemeChoice::System), cx.focus_handle()),
            (PrefControl::Symbols(SymbolStyle::Ieee), cx.focus_handle()),
            (PrefControl::Symbols(SymbolStyle::Iec), cx.focus_handle()),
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
            (PrefControl::Autosave, cx.focus_handle()),
            (PrefControl::Close, cx.focus_handle()),
        ];
        let close_index = controls.len() - 1;

        Self {
            theme_observer: ThemeObserver::default(),
            prefs,
            threshold_field,
            threshold_error: None,
            _threshold_sub: threshold_sub,
            scroll_handle: ScrollHandle::new(),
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

    fn toggle_autosave(&mut self, cx: &mut Context<Self>) {
        let mut next = self.prefs.clone();
        next.autosave = !next.autosave;
        self.emit_change(next, cx);
    }

    fn on_threshold_changed(&mut self, cx: &mut Context<Self>) {
        let raw = self.threshold_field.read(cx).text().trim().to_owned();
        match parse_and_validate_threshold(&raw, &self.prefs.wiring) {
            Ok(wiring) => {
                let had_error = self.threshold_error.take().is_some();
                let mut next = self.prefs.clone();
                next.wiring = WiringPrefsFile::from(wiring);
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
                if self.threshold_error != next_err {
                    self.threshold_error = next_err;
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
            PrefControl::Autosave => self.toggle_autosave(cx),
            PrefControl::Close => self.close(cx),
        }
    }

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
                ButtonVariant::Primary
            } else {
                ButtonVariant::Plain
            })
            .active(selected)
            .focus_handle(self.focus_for(control))
            .on_click(cx.listener(move |dialog, _, _, cx| {
                dialog.activate_control(control, cx);
            }))
    }

    fn toggle_button(
        &self,
        id: &'static str,
        aria: &'static str,
        enabled: bool,
        control: PrefControl,
        cx: &mut Context<Self>,
    ) -> TextButton {
        TextButton::new(id, if enabled { "On" } else { "Off" })
            .aria_label(aria)
            .variant(if enabled {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Plain
            })
            .active(enabled)
            .focus_handle(self.focus_for(control))
            .on_click(cx.listener(move |dialog, _, _, cx| {
                dialog.activate_control(control, cx);
            }))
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

fn section_heading(title: &'static str, active: &omnia_theme::Theme) -> impl IntoElement {
    div()
        .font_family("Inter")
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(12.0))
        .text_color(theme::color(active.text_secondary))
        .child(title)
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
        .gap(px(12.0))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .font_family("Inter")
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(13.0))
                        .text_color(theme::color(active.text_primary))
                        .child(label),
                )
                .when_some(note, |col, note| {
                    col.child(
                        div()
                            .font_family("Inter")
                            .text_size(px(11.5))
                            .text_color(theme::color(active.text_secondary))
                            .child(note),
                    )
                }),
        )
        .child(control)
}

impl Render for PreferencesDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);

        let theme_group = ButtonGroup::new("dialog-prefs-theme-group")
            .aria_label("Appearance")
            .child(self.segment_button(
                "dialog-prefs-theme-graphite",
                "Graphite",
                self.prefs.theme == ThemeChoice::Graphite,
                PrefControl::Theme(ThemeChoice::Graphite),
                cx,
            ))
            .child(self.segment_button(
                "dialog-prefs-theme-gray",
                "Gray",
                self.prefs.theme == ThemeChoice::Gray,
                PrefControl::Theme(ThemeChoice::Gray),
                cx,
            ))
            .child(self.segment_button(
                "dialog-prefs-theme-system",
                "Match system",
                self.prefs.theme == ThemeChoice::System,
                PrefControl::Theme(ThemeChoice::System),
                cx,
            ));

        let symbols_group = ButtonGroup::new("dialog-prefs-symbols-group")
            .aria_label("Schematic symbols")
            .child(self.segment_button(
                "dialog-prefs-symbols-ieee",
                "IEEE",
                self.prefs.symbols == SymbolStyle::Ieee,
                PrefControl::Symbols(SymbolStyle::Ieee),
                cx,
            ))
            .child(self.segment_button(
                "dialog-prefs-symbols-iec",
                "IEC",
                self.prefs.symbols == SymbolStyle::Iec,
                PrefControl::Symbols(SymbolStyle::Iec),
                cx,
            ));

        let select_mode_group = ButtonGroup::new("dialog-prefs-select-mode-group")
            .aria_label("Rubber-band selection mode")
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

        let follow_toggle = self.toggle_button(
            "dialog-prefs-follow-on-move",
            "Follow attached wires on move",
            self.prefs.wiring.follow_on_move,
            PrefControl::FollowOnMove,
            cx,
        );
        let delete_wires_toggle = self.toggle_button(
            "dialog-prefs-delete-wires",
            "Delete wires with part",
            self.prefs.wiring.delete_wires_with_part,
            PrefControl::DeleteWiresWithPart,
            cx,
        );
        let autosave_toggle = self.toggle_button(
            "dialog-prefs-autosave",
            "Autosave recovery copies",
            self.prefs.autosave,
            PrefControl::Autosave,
            cx,
        );

        let threshold_input = div()
            .id("dialog-prefs-threshold-wrap")
            .debug_selector(|| "dialog-prefs-threshold-wrap".to_owned())
            .role(Role::Group)
            .aria_label("Wiring follow threshold")
            .w(px(96.0))
            .child(self.threshold_field.clone());

        let error_banner = self.threshold_error.clone().map(|message| {
            div()
                .id("dialog-prefs-threshold-error")
                .debug_selector(|| "dialog-prefs-threshold-error".to_owned())
                .role(Role::Alert)
                .aria_label(message.clone())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(6.0))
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
        });

        let body = div()
            .id("dialog-prefs-body")
            .debug_selector(|| "dialog-prefs-body".to_owned())
            .role(Role::Group)
            .aria_label("Preferences settings")
            .track_scroll(&self.scroll_handle)
            .max_h(px(476.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(section_heading("Appearance", active))
                    .child(pref_row("Theme", None, theme_group, active)),
            )
            .child(div().h(px(1.0)).w_full().bg(theme::color(active.rule)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(section_heading("Schematic symbols", active))
                    .child(pref_row(
                        "Symbol standard",
                        Some("Stored for new sheets"),
                        symbols_group,
                        active,
                    )),
            )
            .child(div().h(px(1.0)).w_full().bg(theme::color(active.rule)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(section_heading("Wiring", active))
                    .child(pref_row(
                        "Follow attached wires on move",
                        None,
                        follow_toggle,
                        active,
                    ))
                    .child(pref_row(
                        "Follow pin threshold",
                        Some("Auto-detach parts above this pin count (1 or more)"),
                        threshold_input,
                        active,
                    ))
                    .when_some(error_banner, |col, banner| col.child(banner))
                    .child(pref_row(
                        "Rubber-band mode",
                        None,
                        select_mode_group,
                        active,
                    ))
                    .child(pref_row(
                        "Delete wires with part",
                        None,
                        delete_wires_toggle,
                        active,
                    )),
            )
            .child(div().h(px(1.0)).w_full().bg(theme::color(active.rule)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(section_heading("Files", active))
                    .child(pref_row(
                        "Autosave recovery copies",
                        Some("Every 60 s while unsaved changes exist"),
                        autosave_toggle,
                        active,
                    )),
            );

        let close_btn = TextButton::new("dialog-prefs-close", "Close")
            .variant(ButtonVariant::Primary)
            .focus_handle(self.focus_for(PrefControl::Close))
            .on_click(cx.listener(|dialog, _, _, cx| dialog.close(cx)));

        let card = dialog_card("dialog-prefs", "Preferences", active)
            .w(px(PREFS_DIALOG_WIDTH))
            .max_w(px(560.0))
            .p(px(14.0))
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        Icon::new("settings")
                            .size(px(18.0))
                            .color(active.text_primary),
                    )
                    .child(
                        div()
                            .id("dialog-prefs-title")
                            .debug_selector(|| "dialog-prefs-title".to_owned())
                            .role(Role::Heading)
                            .aria_level(1)
                            .aria_label("Preferences")
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.0))
                            .text_color(theme::color(active.text_primary))
                            .child("Preferences"),
                    ),
            )
            .child(body)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .pt(px(4.0))
                    .child(close_btn),
            );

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
}
