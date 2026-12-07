//! The tab row under the sheet (UK5): one tab per document with its modified dot, "+", and the
//! three right-aligned panel toggles (Ctrl+1, 2, 3).
//!
//! Once the tabs overflow the room left of the toggles, they scroll horizontally between two
//! chevrons while "+" and the toggles stay put (UD12). The wheel scrolls the tabs too. A tab
//! that becomes active or takes keyboard focus is scrolled into view, as is, after a resize,
//! the keyboard-focused tab or else the active one. The arithmetic ([`TabViewport`]) uses the tabs' shaped label widths, so
//! the frame that first overflows already draws the chevrons.
//!
//! A cached view (UD4), notified only by the document list, the modified flags, the active
//! index and the dock toggles. Hover notifies only this view (UINV2). Tabs, "+" and the toggles
//! dispatch their registry actions from the focused element and never move GPUI focus or
//! refresh the window (UQ14, UG15, UG16).

use super::{tab_order, toolbar::fit_to_size};
use crate::{
    actions::{self, NewDocument},
    key_target::KeyTargetRouter,
    keymap,
    panels::Panel,
    theme::{self, ThemeObserver},
    widgets::{Icon, button::no_pointer_focus},
};
use gpui::{
    Action, AnyElement, App, Context, Div, ElementId, EventEmitter, FocusHandle, FontWeight,
    IntoElement, KeyDownEvent, MouseButton, OperatingSystem, Pixels, Render, Role, ScrollHandle,
    SharedString, Size, Stateful, TextRun, Toggled, WeakEntity, Window, div, font, point,
    prelude::*, px,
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
/// A panel toggle's `rule` stroke, outside its padding.
const TOGGLE_BORDER: f32 = 1.0;
/// Tab label text size (UK5).
const TAB_TEXT_SIZE: f32 = 12.5;
/// Toggle label text size (UK5).
const TOGGLE_TEXT_SIZE: f32 = 12.0;
/// Toggle shortcut text size (UK5).
const TOGGLE_SHORTCUT_SIZE: f32 = 10.5;
/// Width of each scroll chevron beside overflowing tabs (UD12; chosen).
pub const TAB_CHEVRON_WIDTH: f32 = 24.0;
/// Scroll chevron icon size (chosen: the "+" icon's).
const TAB_CHEVRON_ICON_SIZE: f32 = 16.0;
/// Scroll offsets closer than this are the same position (layout rounds to device pixels).
const SCROLL_EPSILON: f32 = 0.5;

/// The tab list's horizontal scroll arithmetic (UD12). Offsets are how far the tabs have
/// moved left, from 0 to [`Self::max_offset`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabViewport {
    /// Each tab's left edge and width in the unscrolled row.
    tabs: Vec<(f32, f32)>,
    /// The tabs' total width, gaps included.
    content: f32,
    /// The width the tabs are seen through.
    width: f32,
    overflows: bool,
}

impl TabViewport {
    /// Lays tabs of `widths` into `room`, the width tabs and chevrons share. Tabs that do not
    /// fit give up a chevron and a gap on each side.
    pub fn new(widths: impl IntoIterator<Item = f32>, room: f32) -> Self {
        let mut tabs = Vec::new();
        let mut left = 0.0;
        for width in widths {
            tabs.push((left, width));
            left += width + TAB_GAP;
        }
        let content = if tabs.is_empty() { 0.0 } else { left - TAB_GAP };
        let overflows = content > room;
        let width = if overflows {
            (room - 2.0 * (TAB_CHEVRON_WIDTH + TAB_GAP)).max(0.0)
        } else {
            content
        };
        Self {
            tabs,
            content,
            width,
            overflows,
        }
    }

    pub fn overflows(&self) -> bool {
        self.overflows
    }

    /// The width the tabs are seen through.
    pub fn width(&self) -> f32 {
        self.width
    }

    pub fn max_offset(&self) -> f32 {
        (self.content - self.width).max(0.0)
    }

    pub fn clamp(&self, offset: f32) -> f32 {
        offset.clamp(0.0, self.max_offset())
    }

    /// The offset nearest `offset` that shows tab `index` whole, or its left edge when the
    /// tab is wider than the viewport.
    pub fn reveal(&self, offset: f32, index: usize) -> f32 {
        let Some(&(left, width)) = self.tabs.get(index) else {
            return self.clamp(offset);
        };
        self.clamp(if left < offset || width > self.width {
            left
        } else if left + width > offset + self.width {
            left + width - self.width
        } else {
            offset
        })
    }

    /// One chevron press from `offset`: shows the next tab cut off on that side.
    pub fn step(&self, offset: f32, forward: bool) -> f32 {
        let offset = self.clamp(offset);
        let index = if forward {
            self.tabs
                .iter()
                .position(|&(left, width)| left + width > offset + self.width + SCROLL_EPSILON)
        } else {
            self.tabs
                .iter()
                .rposition(|&(left, _)| left < offset - SCROLL_EPSILON)
        };
        let Some(index) = index else {
            return offset;
        };
        let (left, width) = self.tabs[index];
        // Forward shows the tab's right edge, except that a tab wider than the viewport is
        // first shown from its left; backward always shows a tab from its left.
        let show_end = forward && (width <= self.width || left <= offset + SCROLL_EPSILON);
        self.clamp(if show_end {
            left + width - self.width
        } else {
            left
        })
    }
}

/// The width GPUI lays a single line of `text` out at (shaped, rounded up).
fn text_width(
    window: &Window,
    text: &SharedString,
    family: &'static str,
    weight: FontWeight,
    size: f32,
) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    // Only a file name could hold a newline, and the shaper takes one line.
    let line: SharedString = if text.contains('\n') {
        text.replace('\n', " ").into()
    } else {
        text.clone()
    };
    let mut face = font(family);
    face.weight = weight;
    let run = TextRun {
        len: line.len(),
        font: face,
        ..Default::default()
    };
    f32::from(
        window
            .text_system()
            .shape_line(line, px(size), &[run], None)
            .width,
    )
    .ceil()
}

/// One tab as the strip shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabInfo {
    pub title: SharedString,
    pub modified: bool,
}

/// The strip's selector for a scroll chevron.
pub const fn chevron_selector(forward: bool) -> &'static str {
    if forward {
        "tab-scroll-right"
    } else {
        "tab-scroll-left"
    }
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
    /// The tab list's scroll position (UD4: the strip owns it).
    scroll: ScrollHandle,
    /// The arithmetic of the last frame, which a chevron press steps through.
    viewport: TabViewport,
    /// Scroll the active tab into view at the next render.
    reveal_active: bool,
    /// The tab that held keyboard focus at the last render, so focus reveals it once.
    keyboard_focused: Option<u64>,
    /// Scale factor of the last layout; a change re-reveals the focused or active tab because
    /// Taffy's device-snapped tab widths change slightly across scale factors (U4.4).
    last_scale_factor: f32,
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
            scroll: ScrollHandle::new(),
            viewport: TabViewport::default(),
            reveal_active: true,
            keyboard_focused: None,
            last_scale_factor: 0.0,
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
            scroll: ScrollHandle::new(),
            viewport: TabViewport::default(),
            reveal_active: true,
            keyboard_focused: None,
            last_scale_factor: 0.0,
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
            // A new active tab, a new list, or a change that resizes the active tab.
            self.reveal_active |= self.active != active
                || self.tabs.len() != tabs.len()
                || self.tabs.get(active) != tabs.get(active);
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
            self.reveal_active |= self.active != active
                || self.tab_keys != keys
                || self.tabs.get(active) != infos.get(active);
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
            self.reveal_active = true;
            cx.notify();
        }
    }

    /// Updates one tab's title and modified state; notifies only on a change.
    pub fn set_tab(&mut self, index: usize, info: TabInfo, cx: &mut Context<Self>) {
        if let Some(slot) = self.tabs.get_mut(index)
            && *slot != info
        {
            *slot = info;
            self.reveal_active |= index == self.active;
            cx.notify();
        }
    }

    /// Updates one tab's modified dot; notifies only on a change.
    pub fn set_tab_modified(&mut self, index: usize, modified: bool, cx: &mut Context<Self>) {
        if let Some(slot) = self.tabs.get_mut(index)
            && slot.modified != modified
        {
            slot.modified = modified;
            // The dot widens the tab (UK5); the active one must stay whole.
            self.reveal_active |= index == self.active;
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

    /// The scroll arithmetic of the last frame (UD12).
    pub fn viewport(&self) -> &TabViewport {
        &self.viewport
    }

    /// How far the tabs are scrolled left.
    pub fn scroll_offset(&self) -> f32 {
        self.viewport.clamp(-f32::from(self.scroll.offset().x))
    }

    fn set_scroll_offset(&self, offset: f32) {
        self.scroll.set_offset(point(px(-offset), px(0.0)));
    }

    /// A chevron press: scrolls one tab toward `forward`; notifies only on a change.
    fn step_scroll(&mut self, forward: bool, cx: &mut Context<Self>) {
        let offset = self.scroll_offset();
        let next = self.viewport.step(offset, forward);
        if next != offset {
            self.set_scroll_offset(next);
            cx.notify();
        }
    }

    /// Recomputes the scroll arithmetic for a row `row_width` wide and scrolls to what must
    /// be seen.
    fn lay_out_tabs(&mut self, row_width: f32, toggles_width: f32, window: &Window) {
        let widths = self.tabs.iter().enumerate().map(|(index, tab)| {
            let weight = if index == self.active {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::NORMAL
            };
            let label = text_width(window, &tab.title, "Inter", weight, TAB_TEXT_SIZE);
            let dot = if tab.modified {
                TAB_MODIFIED_EXTRA
            } else {
                0.0
            };
            label + TAB_EXTRA_WIDTH + dot
        });
        // The tabs and chevrons share what "+" and the toggles leave of the row.
        let room = (row_width - toggles_width - TAB_GAP - (TAB_GAP + NEW_TAB_SIZE)).max(0.0);
        let viewport = TabViewport::new(widths, room);
        let scale_factor = window.scale_factor();
        let scale_changed = self.last_scale_factor != scale_factor;
        self.last_scale_factor = scale_factor;
        let resized = viewport.width != self.viewport.width || scale_changed;
        self.viewport = viewport;

        let focused = window
            .last_input_was_keyboard()
            .then(|| {
                self.tab_focus
                    .iter()
                    .position(|(_, handle)| handle.is_focused(window))
            })
            .flatten();
        let focused_key = focused.map(|index| self.tab_focus[index].0);
        let newly_focused = focused.filter(|_| focused_key != self.keyboard_focused);
        self.keyboard_focused = focused_key;

        let mut offset = self.scroll_offset();
        if std::mem::take(&mut self.reveal_active) {
            offset = self.viewport.reveal(offset, self.active);
        } else if resized {
            // A resize keeps the keyboard-focused tab, whose focus ring must stay seen
            // (UD20); with none, the active tab.
            offset = self.viewport.reveal(offset, focused.unwrap_or(self.active));
        }
        if let Some(index) = newly_focused {
            offset = self.viewport.reveal(offset, index);
        }
        self.set_scroll_offset(offset);
    }

    fn chevron(&self, forward: bool, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let active_theme = theme::theme(cx);
        let offset = self.scroll_offset();
        let enabled = if forward {
            offset < self.viewport.max_offset() - SCROLL_EPSILON
        } else {
            offset > SCROLL_EPSILON
        };
        let selector = chevron_selector(forward);
        let id = ElementId::Name(selector.into());
        let base = div()
            .id(id.clone())
            .debug_selector(move || selector.to_owned())
            .role(Role::Button)
            .aria_label(if forward {
                "Scroll tabs right"
            } else {
                "Scroll tabs left"
            })
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(TAB_CHEVRON_WIDTH))
            .h(px(TAB_ROW_HEIGHT))
            .rounded(px(TAB_RADIUS))
            .child(
                Icon::new(if forward {
                    "chevron-right"
                } else {
                    "chevron-left"
                })
                .size(px(TAB_CHEVRON_ICON_SIZE))
                // UQ1/UD20: `text/muted` on `bg/backdrop` fails 3.0:1 in Gray; step up to
                // `text/secondary` (4.25:1).
                .color(active_theme.text_secondary),
            );
        if !enabled {
            return no_pointer_focus(base).aria_description("unavailable");
        }
        let strip = cx.weak_entity();
        pressable(
            base.hover(|style| style.bg(theme::color(active_theme.bg_inset))),
            &id,
            Rc::new(move |_, cx| {
                let _ = strip.update(cx, |strip, cx| strip.step_scroll(forward, cx));
            }),
            window,
            cx,
        )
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
                    .text_size(px(TAB_TEXT_SIZE))
                    // UQ1/UD20: Gray `text/secondary` on `bg/backdrop` (4.25:1) and `bg/inset`
                    // (4.43:1) fails 4.5:1, so inactive tabs use `text/primary`.
                    .text_color(theme::color(active_theme.text_primary))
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

    /// A panel toggle and the width it lays out at.
    fn toggle(&self, panel: Panel, window: &mut Window, cx: &mut App) -> (Stateful<Div>, f32) {
        let active_theme = theme::theme(cx);
        let open = self.is_panel_open(panel);
        let spec = actions::action_spec(panel.action_id()).expect("registered panel toggle");
        let mut workspace_ctx = gpui::KeyContext::default();
        workspace_ctx.add(crate::actions::KeyContext::Workspace.as_str());
        let shortcut = window
            .bindings_for_action_in_context((spec.build)().as_ref(), workspace_ctx)
            .last()
            .map(|binding| keymap::format_keybinding(binding, current_os()));
        let selector = toggle_selector(panel);
        let id = ElementId::Name(selector.into());
        let build = spec.build;
        let label_width = text_width(
            window,
            &spec.label.into(),
            "Inter",
            FontWeight::NORMAL,
            TOGGLE_TEXT_SIZE,
        );
        let shortcut_width = shortcut.as_ref().map_or(0.0, |keys| {
            TOGGLE_SHORTCUT_GAP
                + text_width(
                    window,
                    &SharedString::from(keys.clone()),
                    "Source Code Pro",
                    FontWeight::NORMAL,
                    TOGGLE_SHORTCUT_SIZE,
                )
        });
        let width = 2.0 * TOGGLE_BORDER
            + TOGGLE_PADDING_LEFT
            + label_width
            + shortcut_width
            + TOGGLE_PADDING_RIGHT;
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
                    .text_size(px(TOGGLE_TEXT_SIZE))
                    // UQ1/UD20: closed toggles sit on `bg/backdrop` (hover `bg/inset`), where
                    // Gray `text/secondary` fails 4.5:1; use `text/primary` for labels and
                    // shortcuts.
                    .text_color(theme::color(active_theme.text_primary))
                    .child(spec.label),
            )
            .when_some(shortcut, |this, keys| {
                this.child(
                    div()
                        .font_family("Source Code Pro")
                        .text_size(px(TOGGLE_SHORTCUT_SIZE))
                        .text_color(theme::color(active_theme.text_primary))
                        .child(keys),
                )
            });
        let focus = &self
            .toggle_focus
            .as_ref()
            .expect("ensure_focus runs before toggle")[panel as usize];
        let base = with_tab_focus(base, focus, px(TAB_RADIUS), window, active_theme);
        let toggle = pressable(
            base,
            &id,
            Rc::new(move |window, cx| window.dispatch_action(build(), cx)),
            window,
            cx,
        );
        (toggle, width)
    }
}

impl Render for TabStrip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        self.theme_observer.theme(cx);
        self.ensure_focus(cx);
        self.recover_dropped_focus(window, cx);
        let strip = cx.entity();
        div()
            .id("tab-strip")
            .debug_selector(|| "tab-strip".to_owned())
            .role(Role::Group)
            .aria_label("Tab strip")
            .size_full()
            .child(fit_to_size(move |size, window, cx| {
                strip.update(cx, |strip, cx| strip.row(size, window, cx))
            }))
    }
}

impl TabStrip {
    /// The tabs, "+" and the toggles in a row of `size`.
    fn row(
        &mut self,
        size: Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let strip = cx.weak_entity();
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
        let mut toggles_width = TAB_GAP * (Panel::ALL.len() - 1) as f32;
        for panel in Panel::ALL {
            let (toggle, width) = self.toggle(panel, window, cx);
            toggles_width += width;
            toggles = toggles.child(toggle);
        }
        self.lay_out_tabs(f32::from(size.width), toggles_width, window);
        let overflows = self.viewport.overflows();
        let mut scroller = div()
            .id("tab-scroll")
            .debug_selector(|| "tab-scroll".to_owned())
            .flex()
            .flex_row()
            .items_center()
            .min_w_0()
            .h(px(TAB_ROW_HEIGHT))
            .gap(px(TAB_GAP))
            .overflow_x_scroll()
            .track_scroll(&self.scroll);
        for (index, tab) in self.tabs.iter().enumerate() {
            scroller = scroller.child(self.tab(index, tab, strip.clone(), window, cx));
        }
        let left = overflows.then(|| self.chevron(false, window, cx));
        let right = overflows.then(|| self.chevron(true, window, cx));
        let new_tab_focus = self
            .new_tab_focus
            .as_ref()
            .expect("ensure_focus runs before new_tab");
        let tabs = div()
            .id("tab-list")
            .debug_selector(|| "tab-list".to_owned())
            .role(Role::TabList)
            .aria_label("Documents")
            .flex()
            .flex_row()
            .flex_1()
            .min_w_0()
            .gap(px(TAB_GAP))
            .items_center()
            .children(left)
            .child(scroller)
            .children(right)
            .child(Self::new_tab(new_tab_focus, window, cx));
        div()
            .w(size.width)
            .h(size.height)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(TAB_GAP))
            .child(tabs)
            .child(toggles)
            .into_any_element()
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

#[cfg(test)]
mod scroll_tests {
    use super::*;
    use crate::workspace::EDGE_INSET;
    use gpui::{
        Bounds, Entity, Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext,
        size,
    };
    use proptest::prelude::*;

    proptest! {
        /// UD12: tabs overflow exactly when they are wider than their room; revealing a tab
        /// shows it whole (or from its left edge when it cannot fit); chevron steps move one
        /// way only and reach both ends.
        #[test]
        fn ud12_tab_viewport_arithmetic(
            widths in proptest::collection::vec(40.0f32..260.0, 1..24),
            room in 120.0f32..1400.0,
            start in 0.0f32..4000.0,
        ) {
            let viewport = TabViewport::new(widths.iter().copied(), room);
            let content = widths.iter().sum::<f32>() + TAB_GAP * (widths.len() - 1) as f32;
            prop_assert_eq!(viewport.overflows(), content > room);
            if !viewport.overflows() {
                prop_assert_eq!(viewport.max_offset(), 0.0);
            } else {
                prop_assert!(viewport.width() + 2.0 * (TAB_CHEVRON_WIDTH + TAB_GAP) <= room + 0.01);
            }
            let start = viewport.clamp(start);
            for (index, &(left, width)) in viewport.tabs.iter().enumerate() {
                let offset = viewport.reveal(start, index);
                prop_assert!(offset >= 0.0 && offset <= viewport.max_offset());
                if width <= viewport.width() {
                    prop_assert!(offset <= left + 0.01);
                    prop_assert!(left + width <= offset + viewport.width() + 0.01);
                } else {
                    prop_assert!((offset - viewport.clamp(left)).abs() <= 0.01);
                }
            }
            for forward in [true, false] {
                let end = if forward { viewport.max_offset() } else { 0.0 };
                let mut offset = start;
                // A tab wider than the viewport takes two presses forward, others one.
                for _ in 0..2 * widths.len() {
                    if (offset - end).abs() <= SCROLL_EPSILON {
                        break;
                    }
                    let next = viewport.step(offset, forward);
                    if forward {
                        prop_assert!(next > offset, "stuck at {} of {}", offset, end);
                    } else {
                        prop_assert!(next < offset, "stuck at {} of {}", offset, end);
                    }
                    offset = next;
                }
                prop_assert!((offset - end).abs() <= SCROLL_EPSILON, "{} vs {}", offset, end);
            }
        }
    }

    /// A tab wider than the viewport (a long file name) never traps the right chevron: it is
    /// shown from its left, then from its right, then the next tab.
    #[test]
    fn ud12_a_tab_wider_than_the_viewport_is_stepped_through() {
        let viewport = TabViewport::new([67.0, 246.0, 70.0], 120.0);
        assert_eq!(viewport.width(), 60.0);
        let mut offsets = vec![0.0];
        while let Some(&offset) = offsets.last()
            && offset < viewport.max_offset()
            && offsets.len() < 10
        {
            offsets.push(viewport.step(offset, true));
        }
        // Tab lefts are 0, 73 and 325; the viewport is 60 wide.
        assert_eq!(offsets, [0.0, 7.0, 73.0, 259.0, 325.0, 335.0]);
        assert_eq!(viewport.step(335.0, false), 325.0);
        assert_eq!(viewport.step(325.0, false), 73.0);
    }

    struct Host(Entity<TabStrip>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w_full()
                .h(px(TAB_ROW_HEIGHT))
                .px(px(EDGE_INSET))
                .child(self.0.clone())
        }
    }

    fn tabs(count: usize) -> Vec<TabInfo> {
        (1..=count)
            .map(|number| TabInfo {
                title: format!("Untitled {number}").into(),
                modified: number % 3 == 0,
            })
            .collect()
    }

    fn open(cx: &mut TestAppContext, count: usize) -> (Entity<TabStrip>, &mut VisualTestContext) {
        cx.update(crate::theme::ActiveTheme::install);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.new(|_| TabStrip::new(tabs(count)))));
        let strip = cx.update(|_, cx| host.read(cx).0.clone());
        cx.simulate_resize(size(px(960.0), px(600.0)));
        cx.run_until_parked();
        (strip, cx)
    }

    fn at(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
        let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
        cx.debug_bounds(selector)
    }

    fn click(cx: &mut VisualTestContext, selector: &str) {
        let target = at(cx, selector).expect("drawn").center();
        cx.simulate_click(target, Modifiers::none());
        cx.run_until_parked();
    }

    fn whole(cx: &mut VisualTestContext, index: usize) -> bool {
        let view = at(cx, "tab-scroll").unwrap();
        let tab = at(cx, &tab_selector(index)).unwrap();
        tab.left() >= view.left() - px(1.0) && tab.right() <= view.right() + px(1.0)
    }

    /// The scroll arithmetic measures what GPUI lays out: tab widths, the toggles and so the
    /// viewport.
    #[gpui::test]
    fn ud12_arithmetic_matches_the_drawn_row(cx: &mut TestAppContext) {
        let (strip, cx) = open(cx, 12);
        let viewport = cx.update(|_, cx| strip.read(cx).viewport().clone());
        assert!(viewport.overflows());
        for (index, &(_, width)) in viewport.tabs.iter().enumerate() {
            assert_eq!(
                at(cx, &tab_selector(index)).unwrap().size.width,
                px(width),
                "tab {index}"
            );
        }
        let drawn = at(cx, "tab-scroll").unwrap().size.width;
        assert!(
            (f32::from(drawn) - viewport.width()).abs() <= 1.0,
            "viewport {drawn:?} vs {}",
            viewport.width()
        );
        // "+" and the toggles stay beside the scrolled tabs, inside the row.
        let right = at(cx, chevron_selector(true)).unwrap();
        let plus = at(cx, "tab-new").unwrap();
        let toggles = at(cx, "tab-toggles").unwrap();
        assert!(right.right() <= plus.left() && plus.right() <= toggles.left());
        assert!(toggles.right() <= px(960.0 - EDGE_INSET));
    }

    #[gpui::test]
    fn ud12_chevrons_appear_only_on_overflow(cx: &mut TestAppContext) {
        let (strip, cx) = open(cx, 2);
        assert!(at(cx, chevron_selector(false)).is_none());
        assert!(at(cx, chevron_selector(true)).is_none());
        let plus = at(cx, "tab-new").unwrap();
        assert_eq!(
            plus.left(),
            at(cx, "tab-1").unwrap().right() + px(TAB_GAP),
            "UK5: \"+\" follows the last tab"
        );
        cx.update(|_, cx| strip.update(cx, |strip, cx| strip.set_tabs(tabs(12), 0, cx)));
        cx.run_until_parked();
        assert!(at(cx, chevron_selector(false)).is_some());
        assert!(at(cx, chevron_selector(true)).is_some());
        cx.simulate_resize(size(px(2400.0), px(600.0)));
        cx.run_until_parked();
        assert!(at(cx, chevron_selector(true)).is_none(), "room again");
        assert_eq!(cx.update(|_, cx| strip.read(cx).scroll_offset()), 0.0);
    }

    /// UD20: narrowing the window keeps an inactive tab that holds keyboard focus in view,
    /// rather than scrolling back to the active tab and clipping the focus ring.
    #[gpui::test]
    fn ud12_a_resize_keeps_the_keyboard_focused_tab_in_view(cx: &mut TestAppContext) {
        let (strip, cx) = open(cx, 12);
        assert_eq!(cx.update(|_, cx| strip.read(cx).active()), 0);
        cx.simulate_keystrokes("f19");
        let focus = cx.update(|_, cx| strip.read(cx).tab_focus(11).unwrap().clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        cx.run_until_parked();
        assert!(whole(cx, 11), "taking focus reveals the last tab");

        for width in [800.0, 700.0, 960.0, 720.0] {
            cx.simulate_resize(size(px(width), px(600.0)));
            cx.run_until_parked();
            cx.update(|window, _| {
                assert!(window.last_input_was_keyboard());
                assert!(focus.is_focused(window), "focus stays on the last tab");
            });
            assert!(whole(cx, 11), "{width}: the focused tab stays in view");
            assert!(!whole(cx, 0), "{width}: the active tab is scrolled away");
        }

        // With focus elsewhere a resize brings the active tab back.
        cx.update(|window, cx| window.blur(cx));
        cx.simulate_resize(size(px(800.0), px(600.0)));
        cx.run_until_parked();
        assert!(whole(cx, 0));
    }

    #[gpui::test]
    fn ud12_tabs_scroll_by_chevron_wheel_activation_and_focus(cx: &mut TestAppContext) {
        let (strip, cx) = open(cx, 12);
        let offset = |cx: &mut VisualTestContext| cx.update(|_, cx| strip.read(cx).scroll_offset());
        let max = cx.update(|_, cx| strip.read(cx).viewport().max_offset());
        assert_eq!(offset(cx), 0.0);

        // At the left end the left chevron does nothing and notifies nothing.
        let renders = cx.update(|_, cx| strip.read(cx).render_count());
        let left = at(cx, chevron_selector(false)).unwrap().center();
        cx.simulate_mouse_down(left, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(left, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(offset(cx), 0.0);
        assert_eq!(cx.update(|_, cx| strip.read(cx).render_count()), renders);

        // Each right press shows one more tab, up to the end.
        let mut last = 0.0;
        for _ in 0..12 {
            click(cx, chevron_selector(true));
            let next = offset(cx);
            assert!(next >= last);
            last = next;
        }
        assert_eq!(last, max);
        assert!(whole(cx, 11));
        click(cx, chevron_selector(false));
        assert!(offset(cx) < max);

        // The wheel scrolls too, and cannot pass either end: sideways, and by the vertical
        // turn of a conventional mouse wheel, in pixels or lines.
        let middle = at(cx, "tab-scroll").unwrap().center();
        for (delta, end) in [
            (ScrollDelta::Pixels(point(px(5000.0), px(0.0))), 0.0),
            (ScrollDelta::Pixels(point(px(-5000.0), px(0.0))), max),
            (ScrollDelta::Pixels(point(px(0.0), px(5000.0))), 0.0),
            (ScrollDelta::Pixels(point(px(0.0), px(-5000.0))), max),
            (ScrollDelta::Lines(point(0.0, 500.0)), 0.0),
            (ScrollDelta::Lines(point(0.0, -500.0)), max),
        ] {
            cx.simulate_event(ScrollEvent {
                position: middle,
                delta,
                ..Default::default()
            });
            cx.run_until_parked();
            assert!((offset(cx) - end).abs() <= 1.0, "{delta:?}: {}", offset(cx));
        }

        // Activating a tab scrolls it into view.
        cx.update(|_, cx| strip.update(cx, |strip, cx| strip.set_active(5, cx)));
        cx.run_until_parked();
        assert!(whole(cx, 5));
        cx.update(|_, cx| strip.update(cx, |strip, cx| strip.set_active(0, cx)));
        cx.run_until_parked();
        assert!(whole(cx, 0));

        // Renaming or modifying the active tab keeps it whole.
        cx.update(|_, cx| strip.update(cx, |strip, cx| strip.set_active(5, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            strip.update(cx, |strip, cx| {
                let mut renamed = tabs(12);
                renamed[5] = TabInfo {
                    title: "wien-bridge-oscillator.omnia".into(),
                    modified: true,
                };
                strip.set_tabs(renamed, 5, cx);
            })
        });
        cx.run_until_parked();
        assert!(whole(cx, 5));
        cx.update(|_, cx| strip.update(cx, |strip, cx| strip.set_active(0, cx)));
        cx.run_until_parked();

        // So does keyboard focus (UD20: the focus ring must be seen).
        cx.simulate_keystrokes("f19");
        let focus = cx.update(|_, cx| strip.read(cx).tab_focus(9).unwrap().clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        cx.run_until_parked();
        assert!(whole(cx, 9));
    }
}
