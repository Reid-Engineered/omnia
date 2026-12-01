//! The tab row under the sheet (UK5): one tab per document with its modified dot, "+", and the
//! three right-aligned panel toggles (Ctrl+1, 2, 3).
//!
//! A cached view (UD4), notified only by the document list, the modified flags, the active
//! index and the dock toggles. Hover notifies only this view (UINV2). Tabs, "+" and the toggles
//! dispatch their registry actions from the focused element and never move GPUI focus or
//! refresh the window (UQ14, UG15, UG16).

use crate::{
    actions::{self, NewDocument},
    keymap,
    panels::Panel,
    theme,
    widgets::{Icon, button::no_pointer_focus},
};
use gpui::{
    Action, App, Context, Div, ElementId, FontWeight, IntoElement, MouseButton, OperatingSystem,
    Render, Role, SharedString, Stateful, Toggled, Window, div, prelude::*, px,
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
    active: usize,
    open_panels: [bool; 3],
    renders: u64,
}

impl TabStrip {
    pub fn new(tabs: Vec<TabInfo>) -> Self {
        Self {
            tabs,
            active: 0,
            open_panels: [false; 3],
            renders: 0,
        }
    }

    pub fn tabs(&self) -> &[TabInfo] {
        &self.tabs
    }

    pub fn active(&self) -> usize {
        self.active
    }

    /// Replaces the document list and active index; notifies only on a change.
    pub fn set_tabs(&mut self, tabs: Vec<TabInfo>, active: usize, cx: &mut Context<Self>) {
        if self.tabs != tabs || self.active != active {
            self.tabs = tabs;
            self.active = active;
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

    fn tab(&self, index: usize, tab: &TabInfo, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        let active_theme = theme::theme(cx);
        let active = index == self.active;
        let selector = tab_selector(index);
        let label_selector = format!("{selector}-label");
        let id = ElementId::Name(selector.clone().into());
        // An inactive tab's stroke is inside its UK5 width. A modified tab is the label, 14
        // before it, 12 to the dot, the 6 px dot and 12 to the edge: label + 32 + 12.
        let border = if active { 0.0 } else { TAB_BORDER };
        let dot_slot = if tab.modified {
            TAB_MODIFIED_EXTRA - MODIFIED_DOT_SIZE
        } else {
            0.0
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
            .pr(px(TAB_EXTRA_WIDTH - TAB_PADDING_LEFT - border - dot_slot))
            .rounded(px(TAB_RADIUS))
            .when(active, |tab| tab.bg(theme::color(active_theme.bg_panel)))
            .when(!active, |tab| {
                tab.border_1()
                    .border_color(theme::color(active_theme.rule))
                    .hover(|style| style.bg(theme::color(active_theme.bg_inset)))
            })
            .child(
                div()
                    .id(ElementId::Name(label_selector.clone().into()))
                    .debug_selector(move || label_selector)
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
            .when(tab.modified, |row| {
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
        // Switching tabs arrives with U2.2; until then a press on a tab does nothing.
        pressable(base, &id, Rc::new(|_, _| {}), window, cx)
    }

    fn new_tab(window: &mut Window, cx: &mut App) -> Stateful<Div> {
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
// scrolling) makes the tab list scroll horizontally with chevrons when it overflows. Until
// then there is one tab and nothing overflows.
impl Render for TabStrip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let mut tabs = div()
            .id("tab-list")
            .role(Role::TabList)
            .aria_label("Documents")
            .flex()
            .flex_row()
            .flex_none()
            .gap(px(TAB_GAP))
            .items_center();
        for (index, tab) in self.tabs.iter().enumerate() {
            tabs = tabs.child(self.tab(index, tab, window, cx));
        }
        tabs = tabs.child(Self::new_tab(window, cx));
        let mut toggles = div()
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
