//! The tab row under the sheet (UK5): one tab per document with its modified dot, "+", and the
//! three right-aligned panel toggles (Ctrl+1, 2, 3).
//!
//! A cached view (UD4), notified only by the document list, the modified flags, the active
//! index and the dock toggles. Hover notifies only this view (UINV2). Tabs, "+" and the toggles
//! dispatch their registry actions from the focused element and never move GPUI focus or
//! refresh the window (UQ14, UG15, UG16).

use super::tab_order;
use crate::{
    actions::{self, NewDocument},
    key_target::KeyTargetRouter,
    keymap,
    panels::Panel,
    theme::{self, ThemeObserver},
    widgets::{Icon, button::no_pointer_focus},
};
use gpui::{
    Action, App, Context, Div, ElementId, EventEmitter, FocusHandle, FontWeight, IntoElement,
    KeyDownEvent, MouseButton, OperatingSystem, Pixels, Render, Role, SharedString, Stateful,
    Toggled, WeakEntity, Window, div, prelude::*, px,
};
use std::{rc::Rc, sync::Arc};

/// Tab row height (UK5).
pub const TAB_ROW_HEIGHT: f32 = 32.0;
/// Tab corner radius (UK5).
pub const TAB_RADIUS: f32 = 8.0;
/// Space between tabs, and between the toggles (UK5).
pub const TAB_GAP: f32 = 6.0;
/// A tab's label inset from its left edge (mockup: text at 14).
pub const TAB_PADDING_LEFT: f32 = 14.0;
/// A tab is its label width + 32 (UK5): 14 before the label, 18 after.
pub const TAB_EXTRA_WIDTH: f32 = 32.0;
/// A modified tab is 12 wider (UK5): the dot sits 12 after the label and 12 before the edge.
pub const TAB_MODIFIED_EXTRA: f32 = 12.0;
/// Modified dot size (UK5).
pub const MODIFIED_DOT_SIZE: f32 = 6.0;
/// An inactive tab's `rule` stroke, drawn inside its UK5 width.
pub const TAB_BORDER: f32 = 1.0;
/// "+" button size (UK5).
pub const NEW_TAB_SIZE: f32 = 32.0;
/// "+" icon size (mockup).
pub const NEW_TAB_ICON_SIZE: f32 = 16.0;
/// A panel toggle's label inset from its left edge (mockup: text at 12).
pub const TOGGLE_PADDING_LEFT: f32 = 12.0;
/// Space between a toggle's label and its shortcut (chosen).
pub const TOGGLE_SHORTCUT_GAP: f32 = 10.0;
/// A toggle's shortcut inset from its right edge (chosen).
pub const TOGGLE_PADDING_RIGHT: f32 = 10.0;

/// One tab as the strip shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabInfo {
    pub title: SharedString,
    pub modified: bool,
}

/// Events emitted by [`TabStrip`] when the user clicks or closes a tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabStripEvent {
    Activate(usize),
    Close(usize),
}

/// The strip's selector for tab `index`.
pub fn tab_selector(index: usize) -> String {
    format!("tab-{index}")
}

/// The strip's selector for a panel toggle.
pub const fn toggle_selector(panel: Panel) -> &'static str {
    match panel {
        Panel::Toolbox => "panel-toggle-toolbox",
        Panel::Spreadsheet => "panel-toggle-spreadsheet",
        Panel::Results => "panel-toggle-results",
    }
}

type Activate = Rc<dyn Fn(&mut Window, &mut App)>;

/// Pointer activation without `on_click` and without mouse-down focus (UG15, UG16, UQ14): the
/// press is recorded on mouse-down in element state that notifies no view, and a release over
/// the control activates it.
fn pressable(
    base: Stateful<Div>,
    id: &ElementId,
    activate: Activate,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let pressed = window.use_keyed_state(
        ElementId::NamedChild(Arc::new(id.clone()), "press".into()),
        cx,
        |_, _| false,
    );
    let (down, up, out) = (pressed.clone(), pressed.clone(), pressed);
    let on_key = activate.clone();
    no_pointer_focus(base)
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            down.update(cx, |pressed, _| *pressed = true);
        })
        .on_mouse_up(MouseButton::Left, move |_, window, cx| {
            if up.update(cx, |pressed, _| std::mem::take(pressed)) {
                activate(window, cx);
            }
        })
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            out.update(cx, |pressed, _| *pressed = false);
        })
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let stroke = &event.keystroke;
            let key = stroke.key.as_str();
            if (key == "enter" || key == "space") && !event.is_held && !stroke.modifiers.modified()
            {
                cx.stop_propagation();
                on_key(window, cx);
            }
        })
}

fn with_tab_focus(
    base: Stateful<Div>,
    focus: &FocusHandle,
    radius: Pixels,
    window: &Window,
    active_theme: &omnia_theme::Theme,
) -> Stateful<Div> {
    base.relative().track_focus(focus).when(
        focus.is_focused(window) && window.last_input_was_keyboard(),
        |this| {
            this.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded(radius)
                    .border_2()
                    .border_color(theme::color(active_theme.focus_ring)),
            )
        },
    )
}

fn dispatching(action: fn() -> Box<dyn Action>) -> Activate {
    Rc::new(move |window, cx| window.dispatch_action(action(), cx))
}

fn current_os() -> OperatingSystem {
    match std::env::consts::OS {
        "linux" => OperatingSystem::Linux,
        "macos" => OperatingSystem::Mac,
        _ => OperatingSystem::Windows,
    }
}

/// The tab strip view (UD4).
pub struct TabStrip {
    tabs: Vec<TabInfo>,
    tab_keys: Vec<u64>,
    active: usize,
    hovered_tab: Option<usize>,
    open_panels: [bool; 3],
    tab_focus: Vec<(u64, FocusHandle)>,
    dropped_tab_focus: Vec<FocusHandle>,
    new_tab_focus: Option<FocusHandle>,
    toggle_focus: Option<[FocusHandle; 3]>,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl EventEmitter<TabStripEvent> for TabStrip {}

impl TabStrip {
    pub fn new(tabs: Vec<TabInfo>) -> Self {
        Self {
            theme_observer: ThemeObserver::default(),
            tabs,
            tab_keys: Vec::new(),
            active: 0,
            hovered_tab: None,
            open_panels: [false; 3],
            tab_focus: Vec::new(),
            dropped_tab_focus: Vec::new(),
            new_tab_focus: None,
            toggle_focus: None,
            renders: 0,
        }
    }

    pub(crate) fn with_doc_tabs(tabs: Vec<(u64, TabInfo)>) -> Self {
        let mut keys = Vec::with_capacity(tabs.len());
        let mut infos = Vec::with_capacity(tabs.len());
        for (key, info) in tabs {
            keys.push(key);
            infos.push(info);
        }
        Self {
            theme_observer: ThemeObserver::default(),
            tabs: infos,
            tab_keys: keys,
            active: 0,
            hovered_tab: None,
            open_panels: [false; 3],
            tab_focus: Vec::new(),
            dropped_tab_focus: Vec::new(),
            new_tab_focus: None,
            toggle_focus: None,
            renders: 0,
        }
    }

    fn ensure_focus(&mut self, cx: &mut Context<Self>) {
        if self.new_tab_focus.is_none() {
            self.new_tab_focus = Some(
                cx.focus_handle()
                    .tab_index(tab_order::TAB_NEW)
                    .tab_stop(true),
            );
        }
        if self.toggle_focus.is_none() {
            self.toggle_focus = Some(std::array::from_fn(|index| {
                cx.focus_handle()
                    .tab_index(tab_order::PANEL_TOGGLE_BASE + index as isize)
                    .tab_stop(true)
            }));
        }
        let expected_keys: Vec<u64> = if self.tab_keys.len() == self.tabs.len() {
            self.tab_keys.clone()
        } else {
            (0..self.tabs.len() as u64).collect()
        };
        let mut old = std::mem::take(&mut self.tab_focus);
        let mut next = Vec::with_capacity(expected_keys.len());
        for (index, key) in expected_keys.into_iter().enumerate() {
            let tab_index = tab_order::TAB_BASE + index as isize;
            let handle = if let Some(pos) = old.iter().position(|(k, _)| *k == key) {
                old.swap_remove(pos).1.tab_index(tab_index).tab_stop(true)
            } else {
                cx.focus_handle().tab_index(tab_index).tab_stop(true)
            };
            next.push((key, handle));
        }
        self.tab_focus = next;
        self.dropped_tab_focus
            .extend(old.into_iter().map(|(_, handle)| handle));
    }

    fn recover_dropped_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dropped_tab_focus.is_empty() {
            return;
        }
        let had_focus = self
            .dropped_tab_focus
            .drain(..)
            .any(|handle| handle.is_focused(window));
        if had_focus {
            if let Some((_, handle)) = self
                .tab_focus
                .get(self.active)
                .or_else(|| self.tab_focus.first())
            {
                window.focus(handle, cx);
            } else {
                let _ = KeyTargetRouter::focus_sheet(window, cx);
            }
        }
    }

    /// Focus handle for document tab `index`, if rendered (`UINV12`).
    pub fn tab_focus(&self, index: usize) -> Option<&FocusHandle> {
        self.tab_focus.get(index).map(|(_, handle)| handle)
    }

    /// Focus handle for the new-tab (`+`) button, if rendered (`UINV12`).
    pub fn new_tab_focus(&self) -> Option<&FocusHandle> {
        self.new_tab_focus.as_ref()
    }

    /// Focus handle for panel toggle `panel`, if rendered (`UINV12`).
    pub fn toggle_focus(&self, panel: Panel) -> Option<&FocusHandle> {
        self.toggle_focus
            .as_ref()
            .map(|handles| &handles[panel as usize])
    }

    pub fn tabs(&self) -> &[TabInfo] {
        &self.tabs
    }

    pub fn active(&self) -> usize {
        self.active
    }

    /// Replaces the document list and active index; notifies only on a change.
    pub fn set_tabs(&mut self, tabs: Vec<TabInfo>, active: usize, cx: &mut Context<Self>) {
        if self.tabs != tabs || !self.tab_keys.is_empty() || self.active != active {
            self.tabs = tabs;
            self.tab_keys.clear();
            self.active = active;
            if self.hovered_tab.is_some_and(|i| i >= self.tabs.len()) {
                self.hovered_tab = None;
            }
            self.ensure_focus(cx);
            cx.notify();
        }
    }

    pub(crate) fn set_tabs_for_docs(
        &mut self,
        tabs: Vec<(u64, TabInfo)>,
        active: usize,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let mut keys = Vec::with_capacity(tabs.len());
        let mut infos = Vec::with_capacity(tabs.len());
        for (key, info) in tabs {
            keys.push(key);
            infos.push(info);
        }
        if self.tabs != infos || self.tab_keys != keys || self.active != active {
            self.tabs = infos;
            self.tab_keys = keys;
            self.active = active;
            if self.hovered_tab.is_some_and(|i| i >= self.tabs.len()) {
                self.hovered_tab = None;
            }
            self.ensure_focus(cx);
            if let Some(window) = window {
                self.recover_dropped_focus(window, cx);
            }
            cx.notify();
        }
    }

    /// Sets the active tab index; notifies only on a change.
    pub fn set_active(&mut self, active: usize, cx: &mut Context<Self>) {
        if self.active != active && active < self.tabs.len() {
            self.active = active;
            cx.notify();
        }
    }

    /// Updates one tab's title and modified state; notifies only on a change.
    pub fn set_tab(&mut self, index: usize, info: TabInfo, cx: &mut Context<Self>) {
        if let Some(slot) = self.tabs.get_mut(index)
            && *slot != info
        {
            *slot = info;
            cx.notify();
        }
    }

    /// Updates one tab's modified dot; notifies only on a change.
    pub fn set_tab_modified(&mut self, index: usize, modified: bool, cx: &mut Context<Self>) {
        if let Some(slot) = self.tabs.get_mut(index)
            && slot.modified != modified
        {
            slot.modified = modified;
            cx.notify();
        }
    }

    /// Shows whether `panel` is open on its toggle; notifies only on a change.
    pub fn set_panel_open(&mut self, panel: Panel, open: bool, cx: &mut Context<Self>) {
        let slot = &mut self.open_panels[panel as usize];
        if *slot != open {
            *slot = open;
            cx.notify();
        }
    }

    pub fn is_panel_open(&self, panel: Panel) -> bool {
        self.open_panels[panel as usize]
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    fn tab(
        &self,
        index: usize,
        tab: &TabInfo,
        strip: WeakEntity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active_theme = theme::theme(cx);
        let active = index == self.active;
        let hovered = self.hovered_tab == Some(index);
        let selector = tab_selector(index);
        let label_selector = format!("{selector}-label");
        let id = ElementId::Name(selector.clone().into());
        // An inactive tab's stroke is inside its UK5 width. A modified tab is the label, 14
        // before it, 12 to the dot, the 6 px dot and 12 to the edge: label + 32 + 12.
        // Hovering shows the close "x" in place of the dot (or in the right padding when
        // unmodified) without altering the tab's width.
        let border = if active { 0.0 } else { TAB_BORDER };
        let close_size = 14.0;
        let (trailing_gap, pr) = if hovered {
            if tab.modified {
                let pad = (TAB_MODIFIED_EXTRA * 2.0 + MODIFIED_DOT_SIZE - close_size) / 2.0;
                (pad, pad - border)
            } else {
                let pad = (TAB_EXTRA_WIDTH - TAB_PADDING_LEFT - close_size) / 2.0;
                (pad, pad - border)
            }
        } else if tab.modified {
            (
                TAB_MODIFIED_EXTRA,
                TAB_EXTRA_WIDTH
                    - TAB_PADDING_LEFT
                    - border
                    - (TAB_MODIFIED_EXTRA - MODIFIED_DOT_SIZE),
            )
        } else {
            (0.0, TAB_EXTRA_WIDTH - TAB_PADDING_LEFT - border)
        };
        let base = div()
            .id(id.clone())
            .debug_selector(move || selector)
            .role(Role::Tab)
            .aria_label(tab.title.clone())
            .aria_selected(active)
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .h(px(TAB_ROW_HEIGHT))
            .pl(px(TAB_PADDING_LEFT - border))
            .pr(px(pr))
            .rounded(px(TAB_RADIUS))
            .when(active, |tab| tab.bg(theme::color(active_theme.bg_panel)))
            .when(!active, |tab| {
                tab.border_1()
                    .border_color(theme::color(active_theme.rule))
                    .hover(|style| style.bg(theme::color(active_theme.bg_inset)))
            })
            .on_hover(cx.listener(move |this, is_hovered: &bool, _, cx| {
                let next = if *is_hovered {
                    Some(index)
                } else if this.hovered_tab == Some(index) {
                    None
                } else {
                    return;
                };
                if this.hovered_tab != next {
                    this.hovered_tab = next;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .id(ElementId::Name(label_selector.clone().into()))
                    .debug_selector(move || label_selector)
                    .role(Role::Label)
                    .aria_label(tab.title.clone())
                    .flex_none()
                    .font_family("Inter")
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_size(px(12.5))
                    .text_color(theme::color(if active {
                        active_theme.text_primary
                    } else {
                        active_theme.text_secondary
                    }))
                    .child(tab.title.clone()),
            )
            .when(hovered, |row| {
                let close_id = ElementId::Name(format!("tab-{index}-close").into());
                let close_press = window.use_keyed_state(
                    ElementId::NamedChild(Arc::new(close_id.clone()), "press".into()),
                    cx,
                    |_, _| false,
                );
                let (c_down, c_up, c_out) = (close_press.clone(), close_press.clone(), close_press);
                let strip_close = strip.clone();
                row.child(
                    no_pointer_focus(
                        div()
                            .id(close_id)
                            .debug_selector(move || format!("tab-{index}-close"))
                            .role(Role::Button)
                            .aria_label("Close tab")
                            .tab_stop(false),
                    )
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .ml(px(trailing_gap))
                    .size(px(close_size))
                    .rounded(px(4.0))
                    .hover(|style| {
                        style.bg(theme::color(if active {
                            active_theme.bg_inset
                        } else {
                            active_theme.bg_raised
                        }))
                    })
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        c_down.update(cx, |pressed, _| *pressed = true);
                    })
                    .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        if c_up.update(cx, |pressed, _| std::mem::take(pressed)) {
                            let _ = strip_close
                                .update(cx, |_, cx| cx.emit(TabStripEvent::Close(index)));
                        }
                    })
                    .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                        c_out.update(cx, |pressed, _| *pressed = false);
                    })
                    .child(
                        Icon::new("x")
                            .size(px(12.0))
                            .color(active_theme.text_secondary),
                    ),
                )
            })
            .when(!hovered && tab.modified, |row| {
                row.child(
                    div()
                        .id(ElementId::Name(format!("tab-{index}-modified").into()))
                        .debug_selector(move || format!("tab-{index}-modified"))
                        .flex_none()
                        .ml(px(TAB_MODIFIED_EXTRA))
                        .size(px(MODIFIED_DOT_SIZE))
                        .rounded_full()
                        .bg(theme::color(active_theme.text_secondary)),
                )
            });

        let mid_press = window.use_keyed_state(
            ElementId::NamedChild(Arc::new(id.clone()), "middle-press".into()),
            cx,
            |_, _| false,
        );
        let (m_down, m_up, m_out) = (mid_press.clone(), mid_press.clone(), mid_press);
        let strip_mid = strip.clone();
        let base = base
            .on_mouse_down(MouseButton::Middle, move |_, _, cx| {
                m_down.update(cx, |pressed, _| *pressed = true);
            })
            .on_mouse_up(MouseButton::Middle, move |_, _, cx| {
                if m_up.update(cx, |pressed, _| std::mem::take(pressed)) {
                    let _ = strip_mid.update(cx, |_, cx| cx.emit(TabStripEvent::Close(index)));
                }
            })
            .on_mouse_up_out(MouseButton::Middle, move |_, _, cx| {
                m_out.update(cx, |pressed, _| *pressed = false);
            });

        let base = with_tab_focus(
            base,
            &self.tab_focus[index].1,
            px(TAB_RADIUS),
            window,
            active_theme,
        );
        pressable(
            base,
            &id,
            Rc::new(move |_, cx| {
                let _ = strip.update(cx, |_, cx| cx.emit(TabStripEvent::Activate(index)));
            }),
            window,
            cx,
        )
    }

    fn new_tab(focus: &FocusHandle, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        let active_theme = theme::theme(cx);
        let id = ElementId::Name("tab-new".into());
        let label = actions::action_spec("file.new").map_or("New", |spec| spec.label);
        let base = div()
            .id(id.clone())
            .debug_selector(|| "tab-new".to_owned())
            .role(Role::Button)
            .aria_label(label)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(NEW_TAB_SIZE))
            .rounded(px(TAB_RADIUS))
            .hover(|style| style.bg(theme::color(active_theme.bg_inset)))
            .child(
                Icon::new("plus")
                    .size(px(NEW_TAB_ICON_SIZE))
                    .color(active_theme.text_secondary),
            );
        let base = with_tab_focus(base, focus, px(TAB_RADIUS), window, active_theme);
        pressable(base, &id, dispatching(|| Box::new(NewDocument)), window, cx)
    }

    fn toggle(&self, panel: Panel, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        let active_theme = theme::theme(cx);
        let open = self.is_panel_open(panel);
        let spec = actions::action_spec(panel.action_id()).expect("registered panel toggle");
        let shortcut = window
            .bindings_for_action((spec.build)().as_ref())
            .last()
            .map(|binding| keymap::format_keybinding(binding, current_os()));
        let selector = toggle_selector(panel);
        let id = ElementId::Name(selector.into());
        let build = spec.build;
        let base = div()
            .id(id.clone())
            .debug_selector(move || selector.to_owned())
            .role(Role::Button)
            .aria_label(spec.label)
            .aria_toggled(if open { Toggled::True } else { Toggled::False })
            .when_some(shortcut.clone(), |this, keys| this.aria_keyshortcuts(keys))
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(TOGGLE_SHORTCUT_GAP))
            .h(px(TAB_ROW_HEIGHT))
            .pl(px(TOGGLE_PADDING_LEFT))
            .pr(px(TOGGLE_PADDING_RIGHT))
            .rounded(px(TAB_RADIUS))
            .border_1()
            .border_color(theme::color(active_theme.rule))
            .when(open, |this| this.bg(theme::color(active_theme.bg_panel)))
            .hover(|style| style.bg(theme::color(active_theme.bg_inset)))
            .child(
                div()
                    .font_family("Inter")
                    .text_size(px(12.0))
                    .text_color(theme::color(if open {
                        active_theme.text_primary
                    } else {
                        active_theme.text_secondary
                    }))
                    .child(spec.label),
            )
            .when_some(shortcut, |this, keys| {
                this.child(
                    div()
                        .font_family("Source Code Pro")
                        .text_size(px(10.5))
                        .text_color(theme::color(active_theme.text_muted))
                        .child(keys),
                )
            });
        let focus = &self
            .toggle_focus
            .as_ref()
            .expect("ensure_focus runs before toggle")[panel as usize];
        let base = with_tab_focus(base, focus, px(TAB_RADIUS), window, active_theme);
        pressable(
            base,
            &id,
            Rc::new(move |window, cx| window.dispatch_action(build(), cx)),
            window,
            cx,
        )
    }
}

// Follow-up (UD12): once U2.2 and U2.3 allow several tabs, U4.3 (which owns this file's
// scrolling) makes the tab list scroll horizontally with chevrons when it overflows.
impl Render for TabStrip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        self.theme_observer.theme(cx);
        self.ensure_focus(cx);
        self.recover_dropped_focus(window, cx);
        let strip = cx.weak_entity();
        let mut tabs = div()
            .id("tab-list")
            .debug_selector(|| "tab-list".to_owned())
            .role(Role::TabList)
            .aria_label("Documents")
            .flex()
            .flex_row()
            .flex_none()
            .gap(px(TAB_GAP))
            .items_center();
        for (index, tab) in self.tabs.iter().enumerate() {
            tabs = tabs.child(self.tab(index, tab, strip.clone(), window, cx));
        }
        let new_tab_focus = self
            .new_tab_focus
            .as_ref()
            .expect("ensure_focus runs before new_tab");
        tabs = tabs.child(Self::new_tab(new_tab_focus, window, cx));
        let mut toggles = div()
            .id("tab-toggles")
            .debug_selector(|| "tab-toggles".to_owned())
            .role(Role::Group)
            .aria_label("Panel toggles")
            .flex()
            .flex_row()
            .flex_none()
            .gap(px(TAB_GAP))
            .items_center();
        for panel in Panel::ALL {
            toggles = toggles.child(self.toggle(panel, window, cx));
        }
        div()
            .id("tab-strip")
            .debug_selector(|| "tab-strip".to_owned())
            .role(Role::Group)
            .aria_label("Tab strip")
            .size_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(TAB_GAP))
            .child(tabs)
            .child(toggles)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Entity, Modifiers, TestAppContext};
    use std::{cell::RefCell, rc::Rc};

    #[gpui::test]
    fn clicking_a_tab_emits_activate_and_setters_notify_only_on_change(cx: &mut TestAppContext) {
        let strip = cx.new(|_| {
            TabStrip::new(vec![
                TabInfo {
                    title: "Untitled 1".into(),
                    modified: false,
                },
                TabInfo {
                    title: "Untitled 2".into(),
                    modified: false,
                },
            ])
        });
        let events: Rc<RefCell<Vec<TabStripEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let log = events.clone();
        cx.update(|cx| {
            cx.subscribe(&strip, move |_, event: &TabStripEvent, _| {
                log.borrow_mut().push(*event);
            })
            .detach();
        });

        struct Host(Entity<TabStrip>);
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.0.clone()
            }
        }
        let (_view, cx) = cx.add_window_view(|_, _| Host(strip.clone()));
        cx.run_until_parked();
        let renders = cx.update(|_, cx| strip.read(cx).render_count());

        // No-op setters do not notify.
        cx.update(|_, cx| {
            strip.update(cx, |s, cx| {
                s.set_active(0, cx);
                s.set_tab_modified(0, false, cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| strip.read(cx).render_count()), renders);

        // Clicking tab 1 emits Activate(1); move pointer away afterwards so hover resets.
        let target = cx.debug_bounds("tab-1").expect("tab-1 drawn").center();
        cx.simulate_click(target, Modifiers::none());
        cx.simulate_mouse_move(gpui::Point::default(), None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(events.borrow().as_slice(), &[TabStripEvent::Activate(1)]);

        // set_active and set_tab_modified notify once on real changes.
        cx.update(|_, cx| {
            strip.update(cx, |s, cx| {
                s.set_active(1, cx);
                s.set_tab_modified(1, true, cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| strip.read(cx).active()), 1);
        assert!(cx.update(|_, cx| strip.read(cx).tabs()[1].modified));
        assert!(cx.debug_bounds("tab-1-modified").is_some());

        // Middle-clicking a tab emits Close(index).
        events.borrow_mut().clear();
        let tab0 = cx.debug_bounds("tab-0").expect("tab-0 drawn").center();
        cx.simulate_mouse_down(tab0, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(tab0, MouseButton::Middle, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(events.borrow().as_slice(), &[TabStripEvent::Close(0)]);

        // Hovering a modified tab replaces the dot with "x" without widening the tab,
        // and clicking "x" emits Close(index) without emitting Activate.
        events.borrow_mut().clear();
        let tab1_bounds = cx.debug_bounds("tab-1").expect("tab-1 drawn");
        cx.simulate_mouse_move(tab1_bounds.center(), None, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-1-modified").is_none());
        let close_bounds = cx.debug_bounds("tab-1-close").expect("hover x drawn");
        assert_eq!(
            cx.debug_bounds("tab-1").unwrap().size.width,
            tab1_bounds.size.width
        );
        cx.simulate_click(close_bounds.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(events.borrow().as_slice(), &[TabStripEvent::Close(1)]);
    }
}
