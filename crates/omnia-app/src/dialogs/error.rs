//! Modal file error dialog wired to [`FileErrorReport`] (`UD5`, `UD11`, `UINV13`).

use super::{attach_dialog_nav, dialog_card};
use crate::{
    files::{ErrorAction, FileErrorReport},
    theme::{self, ThemeObserver},
    widgets::{ButtonVariant, Icon, TextButton},
};
use gpui::{
    Context, EventEmitter, FocusHandle, FontWeight, IntoElement, ParentElement as _, Render, Role,
    SharedString, Window, div, prelude::*, px,
};

/// Event emitted when the user activates an [`ErrorAction`] or dismisses [`ErrorDialog`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ErrorDialogEvent {
    pub action: ErrorAction,
}

/// Modal dialog presenting a [`FileErrorReport`] with plain-word reason, monospace system detail,
/// and buttons for every offered [`ErrorAction`] (`UD11`).
pub struct ErrorDialog {
    report: FileErrorReport,
    buttons: Vec<(ErrorAction, FocusHandle)>,
    safe_index: usize,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl EventEmitter<ErrorDialogEvent> for ErrorDialog {}

impl ErrorDialog {
    /// Builds an error dialog for `report`, defaulting focus to `Cancel`.
    pub fn new(report: FileErrorReport, cx: &mut Context<Self>) -> Self {
        let actions = if report.actions.is_empty() {
            vec![ErrorAction::Cancel]
        } else {
            report.actions.clone()
        };
        let buttons: Vec<(ErrorAction, FocusHandle)> = actions
            .into_iter()
            .map(|action| (action, cx.focus_handle()))
            .collect();
        let safe_index = buttons
            .iter()
            .position(|(action, _)| *action == ErrorAction::Cancel)
            .unwrap_or_else(|| buttons.len() - 1);
        Self {
            theme_observer: ThemeObserver::default(),
            report,
            buttons,
            safe_index,
            renders: 0,
        }
    }

    /// The report shown by this dialog.
    pub fn report(&self) -> &FileErrorReport {
        &self.report
    }

    /// Focus handle for the safe default button (`Cancel`).
    pub fn default_focus(&self) -> &FocusHandle {
        &self.buttons[self.safe_index].1
    }

    /// Dismisses the dialog with [`ErrorAction::Cancel`].
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        self.choose(ErrorAction::Cancel, cx);
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    fn choose(&mut self, action: ErrorAction, cx: &mut Context<Self>) {
        cx.emit(ErrorDialogEvent { action });
    }
}

pub(crate) const fn action_selector(action: ErrorAction) -> &'static str {
    match action {
        ErrorAction::Retry => "dialog-error-retry",
        ErrorAction::SaveAs => "dialog-error-save-as",
        ErrorAction::RemoveFromRecent => "dialog-error-remove-recent",
        ErrorAction::Cancel => "dialog-error-cancel",
    }
}

const fn action_label(action: ErrorAction) -> &'static str {
    match action {
        ErrorAction::Retry => "Retry",
        ErrorAction::SaveAs => "Save As...",
        ErrorAction::RemoveFromRecent => "Remove from Recent",
        ErrorAction::Cancel => "Cancel",
    }
}

impl Render for ErrorDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        let title = self.report.title.clone();
        let file_name = self.report.file_name.clone();
        let reason = self.report.reason.clone();
        let detail = self.report.detail.clone();

        let card = dialog_card("dialog-error", title.clone(), active)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        Icon::new("alert-triangle")
                            .size(px(20.0))
                            .color(active.mark_conflict),
                    )
                    .child(
                        div()
                            .id("dialog-error-title")
                            .debug_selector(|| "dialog-error-title".to_owned())
                            .role(Role::Heading)
                            .aria_level(1)
                            .aria_label(title.clone())
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.0))
                            .text_color(theme::color(active.text_primary))
                            .child(title),
                    ),
            )
            .when(!file_name.is_empty(), |card| {
                card.child(
                    div()
                        .id("dialog-error-file")
                        .debug_selector(|| "dialog-error-file".to_owned())
                        .role(Role::Label)
                        .aria_label(file_name.clone())
                        .font_family("Inter")
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(13.0))
                        .text_color(theme::color(active.text_primary))
                        .child(file_name),
                )
            })
            .child(
                div()
                    .id("dialog-error-reason")
                    .debug_selector(|| "dialog-error-reason".to_owned())
                    .role(Role::Label)
                    .aria_label(reason.clone())
                    .font_family("Inter")
                    .text_size(px(13.0))
                    .text_color(theme::color(active.text_secondary))
                    .child(reason),
            )
            .when_some(detail, |card, detail_text| {
                card.child(
                    div()
                        .id("dialog-error-detail")
                        .debug_selector(|| "dialog-error-detail".to_owned())
                        .role(Role::Group)
                        .aria_label("Error detail")
                        .p(px(10.0))
                        .max_h(px(140.0))
                        .overflow_y_scroll()
                        .rounded(px(6.0))
                        .bg(theme::color(active.bg_inset))
                        .border_1()
                        .border_color(theme::color(active.rule))
                        .font_family("Source Code Pro")
                        .text_size(px(11.5))
                        .text_color(theme::color(active.text_primary))
                        .child(detail_text),
                )
            });

        let mut button_row = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap(px(8.0))
            .pt(px(4.0));

        let mut handles = Vec::with_capacity(self.buttons.len());
        let actions: Vec<ErrorAction> = self.buttons.iter().map(|(a, _)| *a).collect();
        for (idx, (action, handle)) in self.buttons.iter().enumerate() {
            handles.push(handle.clone());
            let variant = if idx == self.safe_index {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Plain
            };
            let act = *action;
            button_row = button_row.child(
                TextButton::new(SharedString::from(action_selector(act)), action_label(act))
                    .variant(variant)
                    .focus_handle(handle)
                    .on_click(cx.listener(move |dialog, _, _, cx| {
                        dialog.choose(act, cx);
                    })),
            );
        }

        let weak_activate = cx.weak_entity();
        let weak_cancel = cx.weak_entity();
        attach_dialog_nav(
            card.child(button_row),
            handles,
            self.safe_index,
            move |idx, cx| {
                if let Some(&act) = actions.get(idx) {
                    let _ = weak_activate.update(cx, |dialog, cx| dialog.choose(act, cx));
                }
            },
            move |cx| {
                let _ = weak_cancel.update(cx, |dialog, cx| dialog.cancel(cx));
            },
        )
    }
}
