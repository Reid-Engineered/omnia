//! Modal dialogs hosted inside [`crate::shell::ModalLayer`] (`UD5`, `UD7`, `UD11`, `UINV13`).

pub mod about;
pub mod error;
pub mod prefs;
pub mod shortcuts;
pub mod unsaved;

pub use about::{AboutDialog, AboutDialogEvent, NoticeSection};
pub use error::{ErrorDialog, ErrorDialogEvent};
pub use prefs::{PreferencesDialog, PreferencesDialogEvent};
pub use shortcuts::{ShortcutGroup, ShortcutRow, ShortcutsDialog, ShortcutsDialogEvent};
pub use unsaved::{UnsavedChoice, UnsavedDialog, UnsavedDialogEvent, UnsavedItem};

use crate::{
    keymap::{NavCancel, NavConfirm, NavDown, NavLeft, NavNext, NavPrev, NavRight, NavUp},
    theme,
};
use gpui::{
    App, BoxShadow, Div, FocusHandle, InteractiveElement as _, KeyDownEvent, Pixels, Role,
    ScrollHandle, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Window,
    div, point, px,
};
use omnia_theme::Theme;
use std::rc::Rc;

/// Standard modal dialog card width (`UD5`).
pub const DIALOG_WIDTH: f32 = 440.0;
/// Corner radius of a modal dialog card.
pub const DIALOG_RADIUS: f32 = 12.0;

/// Builds the themed, non-bubbling dialog card container (`UD5`, `UINV1`, `UINV13`).
pub(crate) fn dialog_card(
    id: &'static str,
    aria_label: impl Into<SharedString>,
    active: &Theme,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .role(Role::Dialog)
        .aria_label(aria_label)
        .w(px(DIALOG_WIDTH))
        .max_w(px(520.0))
        .p(px(20.0))
        .gap(px(14.0))
        .rounded(px(DIALOG_RADIUS))
        .bg(theme::color(active.bg_card))
        .border_1()
        .border_color(theme::color(active.rule))
        .shadow(vec![BoxShadow {
            color: theme::color(active.shadow),
            offset: point(px(0.0), px(14.0)),
            blur_radius: px(36.0),
            spread_radius: px(0.0),
            inset: false,
        }])
        .flex()
        .flex_col()
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
}

fn cycle_button_focus(
    handles: &[FocusHandle],
    safe_index: usize,
    forward: bool,
    window: &mut Window,
    cx: &mut App,
) {
    if handles.is_empty() {
        return;
    }
    let next = match handles.iter().position(|h| h.is_focused(window)) {
        Some(idx) if forward => (idx + 1) % handles.len(),
        Some(idx) => (idx + handles.len() - 1) % handles.len(),
        None => safe_index.min(handles.len() - 1),
    };
    window.focus(&handles[next], cx);
}

/// Wires dialog keyboard navigation (`Tab`/`Shift+Tab`, arrows, `Enter`, `Esc`) onto `card` so
/// focus never escapes behind the modal scrim (`UINV13`).
pub(crate) fn attach_dialog_nav(
    card: Stateful<Div>,
    handles: Vec<FocusHandle>,
    safe_index: usize,
    on_activate: impl Fn(usize, &mut App) + 'static,
    on_cancel: impl Fn(&mut App) + 'static,
) -> Stateful<Div> {
    let on_activate = Rc::new(on_activate);
    let next_handles = handles.clone();
    let prev_handles = handles.clone();
    let right_handles = handles.clone();
    let left_handles = handles.clone();
    let confirm_handles = handles;
    card.on_action(move |_: &NavNext, window, cx| {
        cycle_button_focus(&next_handles, safe_index, true, window, cx);
    })
    .on_action(move |_: &NavPrev, window, cx| {
        cycle_button_focus(&prev_handles, safe_index, false, window, cx);
    })
    .on_action(move |_: &NavRight, window, cx| {
        cycle_button_focus(&right_handles, safe_index, true, window, cx);
    })
    .on_action(move |_: &NavLeft, window, cx| {
        cycle_button_focus(&left_handles, safe_index, false, window, cx);
    })
    .on_action(move |_: &NavCancel, _, cx| {
        on_cancel(cx);
    })
    .on_action(move |_: &NavConfirm, window, cx| {
        if confirm_handles.is_empty() {
            return;
        }
        let idx = confirm_handles
            .iter()
            .position(|h| h.is_focused(window))
            .unwrap_or_else(|| safe_index.min(confirm_handles.len() - 1));
        on_activate(idx, cx);
    })
}

/// Vertical step (in pixels) used for keyboard `Up`/`Down` scrolling in scrollable dialogs.
const KEYBOARD_SCROLL_LINE_PX: f32 = 40.0;

fn apply_scroll_y(
    scroll: &ScrollHandle,
    next_y: Pixels,
    on_scrolled: &dyn Fn(&mut App),
    cx: &mut App,
) {
    let current = scroll.offset();
    let max_y = scroll.max_offset().y;
    let clamped = next_y.clamp(-max_y, px(0.0));
    if clamped != current.y {
        scroll.set_offset(point(current.x, clamped));
        on_scrolled(cx);
    }
}

/// Wires keyboard scrolling (`Up`, `Down`, `PageUp`, `PageDown`, `Home`, `End`) onto a modal
/// dialog card that hosts a scrollable region (`UINV12`, WCAG 2.1.1).
pub(crate) fn attach_scroll_keys(
    card: Stateful<Div>,
    scroll: ScrollHandle,
    on_scrolled: impl Fn(&mut App) + 'static,
) -> Stateful<Div> {
    let on_scrolled: Rc<dyn Fn(&mut App)> = Rc::new(on_scrolled);
    let up_scroll = scroll.clone();
    let up_notify = Rc::clone(&on_scrolled);
    let down_scroll = scroll.clone();
    let down_notify = Rc::clone(&on_scrolled);
    card.on_action(move |_: &NavUp, _, cx| {
        let next_y = up_scroll.offset().y + px(KEYBOARD_SCROLL_LINE_PX);
        apply_scroll_y(&up_scroll, next_y, up_notify.as_ref(), cx);
    })
    .on_action(move |_: &NavDown, _, cx| {
        let next_y = down_scroll.offset().y - px(KEYBOARD_SCROLL_LINE_PX);
        apply_scroll_y(&down_scroll, next_y, down_notify.as_ref(), cx);
    })
    .on_key_down(move |event: &KeyDownEvent, _, cx| {
        let mods = event.keystroke.modifiers;
        if mods.control || mods.alt || mods.platform || mods.shift || mods.function {
            return;
        }
        let page = (scroll.bounds().size.height - px(32.0)).max(px(120.0));
        let next_y = match event.keystroke.key.as_str() {
            "pageup" => scroll.offset().y + page,
            "pagedown" => scroll.offset().y - page,
            "home" => px(0.0),
            "end" => -scroll.max_offset().y,
            _ => return,
        };
        apply_scroll_y(&scroll, next_y, on_scrolled.as_ref(), cx);
        cx.stop_propagation();
    })
}
