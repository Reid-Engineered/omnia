//! Unsaved-changes confirmation dialog for single-tab close and multi-document quit (`UD5`,
//! `UD7`, `UINV7`, `UTC-close-dirty`, `UTC-quit-dirty`, `UTC-close-window`).

use super::{attach_dialog_nav, dialog_card};
use crate::{
    theme::{self, ThemeObserver},
    widgets::{ButtonVariant, Icon, TextButton},
};
use gpui::{
    Context, EventEmitter, FocusHandle, FontWeight, IntoElement, ParentElement as _, Render, Role,
    SharedString, Window, div, prelude::*, px,
};
use std::path::PathBuf;

/// One modified document listed in [`UnsavedDialog`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsavedItem {
    pub name: SharedString,
    pub path: Option<PathBuf>,
}

/// User decision from [`UnsavedDialog`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnsavedChoice {
    Save,
    DontSave,
    Cancel,
}

/// Event emitted when the user selects an option or presses Esc in [`UnsavedDialog`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnsavedDialogEvent {
    pub choice: UnsavedChoice,
}

/// Modal dialog asking whether to save changes before closing a tab or quitting (`UD7`).
pub struct UnsavedDialog {
    multi: bool,
    items: Vec<UnsavedItem>,
    dont_save_focus: FocusHandle,
    save_focus: FocusHandle,
    cancel_focus: FocusHandle,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl EventEmitter<UnsavedDialogEvent> for UnsavedDialog {}

impl UnsavedDialog {
    /// Single-document mode for closing one dirty tab ("Save", "Don't Save", "Cancel").
    pub fn single(item: UnsavedItem, cx: &mut Context<Self>) -> Self {
        Self {
            theme_observer: ThemeObserver::default(),
            multi: false,
            items: vec![item],
            dont_save_focus: cx.focus_handle(),
            save_focus: cx.focus_handle(),
            cancel_focus: cx.focus_handle(),
            renders: 0,
        }
    }

    /// Multi-document mode for closing the window or quitting with 1+ modified documents
    /// ("Save All", "Don't Save", "Cancel").
    pub fn multiple(items: Vec<UnsavedItem>, cx: &mut Context<Self>) -> Self {
        Self {
            theme_observer: ThemeObserver::default(),
            multi: true,
            items,
            dont_save_focus: cx.focus_handle(),
            save_focus: cx.focus_handle(),
            cancel_focus: cx.focus_handle(),
            renders: 0,
        }
    }

    /// The safe default button's focus handle (`Cancel`).
    pub fn default_focus(&self) -> &FocusHandle {
        &self.cancel_focus
    }

    #[cfg(test)]
    pub(crate) fn button_focus_handles(&self) -> [&FocusHandle; 3] {
        [&self.dont_save_focus, &self.save_focus, &self.cancel_focus]
    }

    /// Whether the dialog is in multi-document quit/close-window mode.
    pub fn is_multi(&self) -> bool {
        self.multi
    }

    /// The modified documents listed in the dialog.
    pub fn items(&self) -> &[UnsavedItem] {
        &self.items
    }

    /// Triggers safe dismissal (`Cancel`).
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        self.choose(UnsavedChoice::Cancel, cx);
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    fn choose(&mut self, choice: UnsavedChoice, cx: &mut Context<Self>) {
        cx.emit(UnsavedDialogEvent { choice });
    }
}

impl Render for UnsavedDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);

        let title: SharedString = if self.multi {
            if self.items.len() == 1 {
                "Save changes before closing?".into()
            } else {
                format!("Save changes to {} documents?", self.items.len()).into()
            }
        } else {
            let name = self
                .items
                .first()
                .map_or("document", |item| item.name.as_ref());
            format!("Save changes to \"{name}\"?").into()
        };

        let body: SharedString = if self.multi {
            "The following documents have unsaved changes. Your changes will be lost if you close without saving.".into()
        } else {
            "Your changes will be lost if you don't save them.".into()
        };

        let save_label = if self.multi { "Save All" } else { "Save" };
        let save_selector = if self.multi {
            "dialog-unsaved-save-all"
        } else {
            "dialog-unsaved-save"
        };

        let mut card = dialog_card("dialog-unsaved", title.clone(), active)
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
                            .id("dialog-unsaved-title")
                            .debug_selector(|| "dialog-unsaved-title".to_owned())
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
            .child(
                div()
                    .id("dialog-unsaved-body")
                    .debug_selector(|| "dialog-unsaved-body".to_owned())
                    .role(Role::Label)
                    .aria_label(body.clone())
                    .font_family("Inter")
                    .text_size(px(13.0))
                    .text_color(theme::color(active.text_secondary))
                    .child(body),
            );

        if self.multi {
            let mut list = div()
                .id("dialog-unsaved-list")
                .debug_selector(|| "dialog-unsaved-list".to_owned())
                .role(Role::List)
                .aria_label("Unsaved documents")
                .flex()
                .flex_col()
                .gap(px(6.0))
                .p(px(10.0))
                .max_h(px(180.0))
                .overflow_y_scroll()
                .rounded(px(8.0))
                .bg(theme::color(active.bg_panel))
                .border_1()
                .border_color(theme::color(active.rule));
            for (idx, item) in self.items.iter().enumerate() {
                let row_selector = format!("dialog-unsaved-item-{idx}");
                let path_text = item
                    .path
                    .as_ref()
                    .map(|path| SharedString::from(path.display().to_string()));
                list = list.child(
                    div()
                        .id(("dialog-unsaved-item", idx))
                        .debug_selector(move || row_selector.clone())
                        .role(Role::ListItem)
                        .aria_label(item.name.clone())
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            Icon::new("file")
                                .size(px(14.0))
                                .color(active.text_secondary),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .child(
                                    div()
                                        .font_family("Inter")
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_size(px(12.5))
                                        .text_color(theme::color(active.text_primary))
                                        .child(item.name.clone()),
                                )
                                .when_some(path_text, |col, path| {
                                    col.child(
                                        div()
                                            .font_family("Source Code Pro")
                                            .text_size(px(11.0))
                                            .text_color(theme::color(active.text_secondary))
                                            .child(path),
                                    )
                                }),
                        ),
                );
            }
            card = card.child(list);
        } else if let Some(path) = self.items.first().and_then(|item| item.path.as_ref()) {
            card = card.child(
                div()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(theme::color(active.bg_panel))
                    .border_1()
                    .border_color(theme::color(active.rule))
                    .font_family("Source Code Pro")
                    .text_size(px(11.5))
                    .text_color(theme::color(active.text_primary))
                    .child(path.display().to_string()),
            );
        }

        let buttons = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .pt(px(4.0))
            .child(
                TextButton::new("dialog-unsaved-dont-save", "Don't Save")
                    .variant(ButtonVariant::Plain)
                    .focus_handle(&self.dont_save_focus)
                    .on_click(cx.listener(|dialog, _, _, cx| {
                        dialog.choose(UnsavedChoice::DontSave, cx);
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        TextButton::new(save_selector, save_label)
                            .variant(ButtonVariant::Plain)
                            .focus_handle(&self.save_focus)
                            .on_click(cx.listener(|dialog, _, _, cx| {
                                dialog.choose(UnsavedChoice::Save, cx);
                            })),
                    )
                    .child(
                        TextButton::new("dialog-unsaved-cancel", "Cancel")
                            .variant(ButtonVariant::Primary)
                            .focus_handle(&self.cancel_focus)
                            .on_click(cx.listener(|dialog, _, _, cx| {
                                dialog.choose(UnsavedChoice::Cancel, cx);
                            })),
                    ),
            );

        let handles = vec![
            self.dont_save_focus.clone(),
            self.save_focus.clone(),
            self.cancel_focus.clone(),
        ];
        let weak_activate = cx.weak_entity();
        let weak_cancel = cx.weak_entity();
        attach_dialog_nav(
            card.child(buttons),
            handles,
            2,
            move |idx, cx| {
                let choice = match idx {
                    0 => UnsavedChoice::DontSave,
                    1 => UnsavedChoice::Save,
                    _ => UnsavedChoice::Cancel,
                };
                let _ = weak_activate.update(cx, |dialog, cx| dialog.choose(choice, cx));
            },
            move |cx| {
                let _ = weak_cancel.update(cx, |dialog, cx| dialog.cancel(cx));
            },
        )
    }
}
