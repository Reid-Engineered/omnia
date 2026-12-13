//! Modal Keyboard Shortcuts reference dialog generated from the action registry (`UD3`, `UD5`,
//! `UQ1`, `UQ11`, `UINV1`, `UINV13`).

use super::{CachedStaticText, attach_dialog_nav, attach_scroll_keys, dialog_card};
use crate::{
    actions::{ACTIONS, MenuPlace, TopMenu, menu_actions},
    keymap,
    theme::{self, ThemeObserver},
    widgets::{ButtonVariant, Icon, TextButton},
};
use gpui::{
    Context, EventEmitter, FocusHandle, FontWeight, IntoElement, OperatingSystem,
    ParentElement as _, Render, Role, ScrollHandle, SharedString, Window, div, prelude::*, px,
};
use std::sync::OnceLock;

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

fn build_registry_shortcuts(os: OperatingSystem) -> Vec<ShortcutGroup> {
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

struct RenderShortcutRow {
    row_id: SharedString,
    label: SharedString,
    bindings: Vec<SharedString>,
}

struct RenderShortcutGroup {
    title: SharedString,
    rows: Vec<RenderShortcutRow>,
}

struct CachedShortcuts {
    groups: Vec<ShortcutGroup>,
    render_groups: Vec<RenderShortcutGroup>,
}

fn build_render_groups(groups: &[ShortcutGroup]) -> Vec<RenderShortcutGroup> {
    groups
        .iter()
        .map(|group| RenderShortcutGroup {
            title: SharedString::new_static(group.title),
            rows: group
                .rows
                .iter()
                .map(|row| RenderShortcutRow {
                    row_id: SharedString::from(format!("dialog-shortcut-{}", row.action_id)),
                    label: SharedString::new_static(row.label),
                    bindings: row
                        .bindings
                        .iter()
                        .map(|b| SharedString::from(b.clone()))
                        .collect(),
                })
                .collect(),
        })
        .collect()
}

fn build_cached_shortcuts(os: OperatingSystem) -> CachedShortcuts {
    let groups = build_registry_shortcuts(os);
    let render_groups = build_render_groups(&groups);
    CachedShortcuts {
        groups,
        render_groups,
    }
}

static CACHE_MAC: OnceLock<CachedShortcuts> = OnceLock::new();
static CACHE_WINDOWS: OnceLock<CachedShortcuts> = OnceLock::new();
static CACHE_LINUX: OnceLock<CachedShortcuts> = OnceLock::new();

fn cached_shortcuts(os: OperatingSystem) -> Option<&'static CachedShortcuts> {
    match os {
        OperatingSystem::Mac => Some(CACHE_MAC.get_or_init(|| build_cached_shortcuts(os))),
        OperatingSystem::Windows => Some(CACHE_WINDOWS.get_or_init(|| build_cached_shortcuts(os))),
        OperatingSystem::Linux => Some(CACHE_LINUX.get_or_init(|| build_cached_shortcuts(os))),
        _ => None,
    }
}

/// Generates the grouped keyboard shortcuts list directly from the action registry (`UD3`, `UQ11`).
///
/// Groups follow [`TopMenu::ALL`] and [`menu_actions`] order; any bound action outside a top menu
/// (`MenuPlace::None`) is collected in a trailing `"General"` group. Actions with no bindings and
/// empty groups are omitted.
pub fn registry_shortcuts(os: OperatingSystem) -> Vec<ShortcutGroup> {
    match cached_shortcuts(os) {
        Some(cached) => cached.groups.clone(),
        None => build_registry_shortcuts(os),
    }
}

enum ShortcutData {
    Static(&'static CachedShortcuts),
    Owned(CachedShortcuts),
}

impl ShortcutData {
    fn groups(&self) -> &[ShortcutGroup] {
        match self {
            Self::Static(cached) => &cached.groups,
            Self::Owned(cached) => &cached.groups,
        }
    }

    fn render_groups(&self) -> &[RenderShortcutGroup] {
        match self {
            Self::Static(cached) => &cached.render_groups,
            Self::Owned(cached) => &cached.render_groups,
        }
    }
}

/// Modal dialog listing every keyboard shortcut registered in [`crate::actions::ACTIONS`] (`UD3`).
pub struct ShortcutsDialog {
    data: ShortcutData,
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
        let data = match cached_shortcuts(os) {
            Some(cached) => ShortcutData::Static(cached),
            None => ShortcutData::Owned(build_cached_shortcuts(os)),
        };
        Self {
            theme_observer: ThemeObserver::default(),
            data,
            scroll_handle: ScrollHandle::new(),
            scroll_focus: cx.focus_handle().tab_stop(true),
            close_focus: cx.focus_handle(),
            renders: 0,
        }
    }

    /// Shortcut groups displayed by this dialog.
    pub fn groups(&self) -> &[ShortcutGroup] {
        self.data.groups()
    }

    /// Flattened `(action_id, formatted_binding)` list across all groups.
    pub fn bindings(&self) -> Vec<(&'static str, &str)> {
        self.data
            .groups()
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

        for group in self.data.render_groups() {
            let mut section = div().flex().flex_col().gap(px(6.0)).child(
                div()
                    .font_family("Inter")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(12.0))
                    .text_color(theme::color(active.text_secondary))
                    .child(CachedStaticText::new(group.title.clone())),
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
                            .child(CachedStaticText::new(binding.clone())),
                    );
                }
                let row_id = row.row_id.clone();
                section = section.child(
                    div()
                        .id(row_id.clone())
                        .debug_selector(move || row_id.to_string())
                        .role(Role::ListItem)
                        .aria_label(row.label.clone())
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
                                .child(CachedStaticText::new(row.label.clone())),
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

    struct ShortcutsHost {
        dialog: Option<gpui::Entity<ShortcutsDialog>>,
    }

    impl Render for ShortcutsHost {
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

    fn send_key(cx: &mut gpui::VisualTestContext, key: &str) {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn uinv12_uinv13_shortcuts_dialog_reopens_with_parity_and_scrolls(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{AppContext as _, size};
        use std::{cell::Cell, rc::Rc};

        cx.update(|cx| {
            crate::theme::ActiveTheme::install(cx);
            cx.bind_keys(keymap::default_bindings());
        });
        let closed_count = Rc::new(Cell::new(0));
        let (host, cx) = cx.add_window_view(|_, _| ShortcutsHost { dialog: None });
        cx.simulate_resize(size(px(1200.0), px(800.0)));
        cx.update(|window, _| window.activate_window());

        let open_shortcuts = |os: OperatingSystem, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                let dialog = cx.new(|cx| ShortcutsDialog::for_os(os, cx));
                let focus = dialog.read(cx).default_focus().clone();
                let count = Rc::clone(&closed_count);
                let host_weak = host.downgrade();
                cx.subscribe(&dialog, move |_, _: &ShortcutsDialogEvent, cx| {
                    count.set(count.get() + 1);
                    let _ = host_weak.update(cx, |h, cx| {
                        h.dialog = None;
                        cx.notify();
                    });
                })
                .detach();
                host.update(cx, |h, cx| {
                    h.dialog = Some(dialog.clone());
                    cx.notify();
                });
                window.focus(&focus, cx);
                dialog
            })
        };

        let first = open_shortcuts(OperatingSystem::Linux, cx);
        cx.run_until_parked();
        assert!(cx.debug_bounds("dialog-shortcuts").is_some());
        assert!(cx.debug_bounds("dialog-shortcut-help.shortcuts").is_some());
        let first_max_y = cx.update(|_, cx| first.read(cx).scroll_handle().max_offset().y);
        assert!(first_max_y > px(0.0));
        let first_bounds = cx.debug_bounds("dialog-shortcuts-list").unwrap();

        send_key(cx, "down");
        assert!(cx.update(|_, cx| first.read(cx).scroll_handle().offset().y) < px(0.0));
        send_key(cx, "end");
        assert_eq!(
            cx.update(|_, cx| first.read(cx).scroll_handle().offset().y),
            -first_max_y
        );
        send_key(cx, "home");
        send_key(cx, "escape");
        assert!(cx.debug_bounds("dialog-shortcuts").is_none());
        assert_eq!(closed_count.get(), 1);

        let second = open_shortcuts(OperatingSystem::Linux, cx);
        cx.run_until_parked();
        let second_max_y = cx.update(|_, cx| second.read(cx).scroll_handle().max_offset().y);
        let second_bounds = cx.debug_bounds("dialog-shortcuts-list").unwrap();
        assert_eq!(second_max_y, first_max_y);
        assert_eq!(second_bounds, first_bounds);
        send_key(cx, "enter");
        assert!(cx.debug_bounds("dialog-shortcuts").is_none());
        assert_eq!(closed_count.get(), 2);
    }
}
