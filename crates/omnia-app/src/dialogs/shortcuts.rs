//! Modal Keyboard Shortcuts reference dialog generated from the action registry (`UD3`, `UD5`,
//! `UQ1`, `UQ11`, `UINV1`, `UINV13`).

use super::{attach_dialog_nav, attach_scroll_keys, dialog_card};
use crate::{
    actions::{ACTIONS, MenuPlace, TopMenu, menu_actions},
    keymap,
    theme::{self, ThemeObserver},
    widgets::{ButtonVariant, Icon, TextButton},
};
use gpui::{
    Context, EventEmitter, FocusHandle, FontWeight, IntoElement, OperatingSystem,
    ParentElement as _, Render, Role, ScrollHandle, Window, div, prelude::*, px,
};

/// Modal width for Keyboard Shortcuts (`UD5`).
pub const SHORTCUTS_DIALOG_WIDTH: f32 = 500.0;

/// Event emitted when [`ShortcutsDialog`] is dismissed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShortcutsDialogEvent;

/// One bound action row generated from [`crate::actions::ACTIONS`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutRow {
    pub action_id: &'static str,
    pub label: &'static str,
    pub bindings: Vec<String>,
}

/// One section in [`ShortcutsDialog`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutGroup {
    pub menu: Option<TopMenu>,
    pub title: &'static str,
    pub rows: Vec<ShortcutRow>,
}

fn current_os() -> OperatingSystem {
    match std::env::consts::OS {
        "linux" => OperatingSystem::Linux,
        "macos" => OperatingSystem::Mac,
        _ => OperatingSystem::Windows,
    }
}

fn row_for_spec(
    spec: &'static crate::actions::ActionSpec,
    os: OperatingSystem,
) -> Option<ShortcutRow> {
    if spec.bindings.is_empty() {
        return None;
    }
    let bindings = spec
        .bindings
        .iter()
        .map(|binding| {
            let kb = spec.key_binding(binding.keys, binding.context);
            keymap::format_keybinding(&kb, os)
        })
        .collect();
    Some(ShortcutRow {
        action_id: spec.id,
        label: spec.label,
        bindings,
    })
}

/// Generates the grouped keyboard shortcuts list directly from the action registry (`UD3`, `UQ11`).
///
/// Groups follow [`TopMenu::ALL`] and [`menu_actions`] order; any bound action outside a top menu
/// (`MenuPlace::None`) is collected in a trailing `"General"` group. Actions with no bindings and
/// empty groups are omitted.
pub fn registry_shortcuts(os: OperatingSystem) -> Vec<ShortcutGroup> {
    let mut groups = Vec::new();
    for menu in TopMenu::ALL {
        let rows: Vec<ShortcutRow> = menu_actions(menu)
            .into_iter()
            .filter_map(|spec| row_for_spec(spec, os))
            .collect();
        if !rows.is_empty() {
            groups.push(ShortcutGroup {
                menu: Some(menu),
                title: menu.label(),
                rows,
            });
        }
    }
    let general_rows: Vec<ShortcutRow> = ACTIONS
        .iter()
        .filter(|spec| matches!(spec.menu, MenuPlace::None))
        .filter_map(|spec| row_for_spec(spec, os))
        .collect();
    if !general_rows.is_empty() {
        groups.push(ShortcutGroup {
            menu: None,
            title: "General",
            rows: general_rows,
        });
    }
    groups
}

/// Modal dialog listing every keyboard shortcut registered in [`crate::actions::ACTIONS`] (`UD3`).
pub struct ShortcutsDialog {
    groups: Vec<ShortcutGroup>,
    scroll_handle: ScrollHandle,
    scroll_focus: FocusHandle,
    close_focus: FocusHandle,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl EventEmitter<ShortcutsDialogEvent> for ShortcutsDialog {}

impl ShortcutsDialog {
    /// Builds the Keyboard Shortcuts dialog from the live action registry for the current OS.
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self::for_os(current_os(), cx)
    }

    /// Builds the Keyboard Shortcuts dialog formatted for a specific [`OperatingSystem`].
    pub fn for_os(os: OperatingSystem, cx: &mut Context<Self>) -> Self {
        Self {
            theme_observer: ThemeObserver::default(),
            groups: registry_shortcuts(os),
            scroll_handle: ScrollHandle::new(),
            scroll_focus: cx.focus_handle().tab_stop(true),
            close_focus: cx.focus_handle(),
            renders: 0,
        }
    }

    /// Shortcut groups displayed by this dialog.
    pub fn groups(&self) -> &[ShortcutGroup] {
        &self.groups
    }

    /// Flattened `(action_id, formatted_binding)` list across all groups.
    pub fn bindings(&self) -> Vec<(&'static str, &str)> {
        self.groups
            .iter()
            .flat_map(|group| {
                group.rows.iter().flat_map(|row| {
                    row.bindings
                        .iter()
                        .map(move |binding| (row.action_id, binding.as_str()))
                })
            })
            .collect()
    }

    /// Scroll handle for the shortcuts list (`UINV12`).
    pub fn scroll_handle(&self) -> &ScrollHandle {
        &self.scroll_handle
    }

    /// Safe default focus handle (`Close`).
    pub fn default_focus(&self) -> &FocusHandle {
        &self.close_focus
    }

    /// Dismisses the dialog.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(ShortcutsDialogEvent);
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }
}

impl Render for ShortcutsDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);

        let mut list = div()
            .id("dialog-shortcuts-list")
            .debug_selector(|| "dialog-shortcuts-list".to_owned())
            .role(Role::List)
            .aria_label("Keyboard shortcuts")
            .track_focus(&self.scroll_focus)
            .track_scroll(&self.scroll_handle)
            .max_h(px(380.0))
            .overflow_y_scroll()
            .p(px(6.0))
            .rounded(px(6.0))
            .border_2()
            .border_color(theme::color(active.bg_card))
            .focus(|style| style.border_color(theme::color(active.focus_ring)))
            .flex()
            .flex_col()
            .gap(px(14.0));

        for group in &self.groups {
            let mut section = div().flex().flex_col().gap(px(6.0)).child(
                div()
                    .font_family("Inter")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(12.0))
                    .text_color(theme::color(active.text_secondary))
                    .child(group.title),
            );
            for row in &group.rows {
                let mut pills = div().flex().flex_row().items_center().gap(px(6.0));
                for binding in &row.bindings {
                    pills = pills.child(
                        div()
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(6.0))
                            .bg(theme::color(active.bg_inset))
                            .border_1()
                            .border_color(theme::color(active.rule))
                            .font_family("Source Code Pro")
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(11.0))
                            .text_color(theme::color(active.text_primary))
                            .child(binding.clone()),
                    );
                }
                let row_id = format!("dialog-shortcut-{}", row.action_id);
                section = section.child(
                    div()
                        .id(row_id.clone())
                        .debug_selector(move || row_id.clone())
                        .role(Role::ListItem)
                        .aria_label(row.label)
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .py(px(2.0))
                        .child(
                            div()
                                .font_family("Inter")
                                .text_size(px(13.0))
                                .text_color(theme::color(active.text_primary))
                                .child(row.label),
                        )
                        .child(pills),
                );
            }
            list = list.child(section);
        }

        let close_btn = TextButton::new("dialog-shortcuts-close", "Close")
            .variant(ButtonVariant::Primary)
            .focus_handle(&self.close_focus)
            .on_click(cx.listener(|dialog, _, _, cx| dialog.close(cx)));

        let card = dialog_card("dialog-shortcuts", "Keyboard Shortcuts", active)
            .w(px(SHORTCUTS_DIALOG_WIDTH))
            .max_w(px(560.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        Icon::new("keyboard")
                            .size(px(18.0))
                            .color(active.text_primary),
                    )
                    .child(
                        div()
                            .id("dialog-shortcuts-title")
                            .debug_selector(|| "dialog-shortcuts-title".to_owned())
                            .role(Role::Heading)
                            .aria_level(1)
                            .aria_label("Keyboard Shortcuts")
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.0))
                            .text_color(theme::color(active.text_primary))
                            .child("Keyboard Shortcuts"),
                    ),
            )
            .child(list)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .pt(px(4.0))
                    .child(close_btn),
            );

        let weak_activate = cx.weak_entity();
        let weak_cancel = cx.weak_entity();
        let weak_scroll = cx.weak_entity();
        let card = attach_dialog_nav(
            card,
            vec![self.scroll_focus.clone(), self.close_focus.clone()],
            1,
            move |idx, cx| {
                if idx == 1 {
                    let _ = weak_activate.update(cx, |dialog, cx| dialog.close(cx));
                }
            },
            move |cx| {
                let _ = weak_cancel.update(cx, |dialog, cx| dialog.close(cx));
            },
        );
        attach_scroll_keys(card, self.scroll_handle.clone(), move |cx| {
            let _ = weak_scroll.update(cx, |_, cx| cx.notify());
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::ACTIONS;
    use std::collections::BTreeSet;

    #[test]
    fn registry_shortcuts_equals_actions_registry_bindings() {
        for os in [
            OperatingSystem::Windows,
            OperatingSystem::Linux,
            OperatingSystem::Mac,
        ] {
            let groups = registry_shortcuts(os);
            let actual: BTreeSet<(&'static str, String)> = groups
                .iter()
                .flat_map(|g| {
                    g.rows
                        .iter()
                        .flat_map(|r| r.bindings.iter().map(move |b| (r.action_id, b.clone())))
                })
                .collect();

            let expected: BTreeSet<(&'static str, String)> = ACTIONS
                .iter()
                .flat_map(|spec| {
                    spec.bindings.iter().map(move |binding| {
                        let kb = spec.key_binding(binding.keys, binding.context);
                        (spec.id, keymap::format_keybinding(&kb, os))
                    })
                })
                .collect();

            assert_eq!(
                actual, expected,
                "Help > Keyboard Shortcuts must equal the registry's bindings on {os:?}"
            );

            // Also verify no duplicates and total count matches exactly.
            let total_actual: usize = groups
                .iter()
                .flat_map(|g| &g.rows)
                .map(|r| r.bindings.len())
                .sum();
            let total_expected: usize = ACTIONS.iter().map(|spec| spec.bindings.len()).sum();
            assert_eq!(total_actual, total_expected);
        }
    }
}
