//! Modal dialogs hosted inside [`crate::shell::ModalLayer`] (`UD5`, `UD7`, `UD11`, `UINV13`).

pub mod about;
pub mod browser;
pub mod error;
pub mod new_project;
pub mod prefs;
pub mod shortcuts;
pub mod unsaved;
pub(crate) mod wizard;

pub use about::{AboutDialog, AboutDialogEvent, NoticeSection};
pub use browser::{ComponentBrowserDialog, ComponentBrowserEvent};
pub use error::{ErrorDialog, ErrorDialogEvent};
pub use new_project::{NewProjectDialog, NewProjectDialogEvent};
pub use prefs::{PreferencesDialog, PreferencesDialogEvent};
pub use shortcuts::{ShortcutGroup, ShortcutRow, ShortcutsDialog, ShortcutsDialogEvent};
pub use unsaved::{UnsavedChoice, UnsavedDialog, UnsavedDialogEvent, UnsavedItem};

use crate::{
    keymap::{NavCancel, NavConfirm, NavDown, NavLeft, NavNext, NavPrev, NavRight, NavUp},
    theme,
};
use gpui::{
    App, AvailableSpace, Bounds, BoxShadow, Div, Element, ElementId, FocusHandle, FontStyle,
    Global, GlobalElementId, InspectorElementId, InteractiveElement as _, KeyDownEvent, LayoutId,
    Pixels, Role, ScrollHandle, SharedString, Size, Stateful, StatefulInteractiveElement as _,
    Styled as _, TextAlign, WhiteSpace, Window, WrappedLine, div, point, px,
};
use omnia_theme::Theme;
use std::{cell::RefCell, collections::HashMap, rc::Rc};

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

/// Compares the whole text, but hashes only its length and start, because the licences are long.
/// Its address would not do: a `SharedString` keeps a short text inline, so two shortcuts of one
/// length could share an address and draw the same.
#[derive(Clone, PartialEq, Eq)]
struct DialogText(SharedString);

impl std::hash::Hash for DialogText {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let bytes = self.0.as_bytes();
        state.write_usize(bytes.len());
        state.write(&bytes[..bytes.len().min(64)]);
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct DialogTextCacheKey {
    text: DialogText,
    font_family: SharedString,
    font_weight_bits: u32,
    font_style: u8,
    text_align: u8,
    font_size_bits: u32,
    line_height_bits: u32,
    wrap_width_bits: Option<u32>,
    white_space_normal: bool,
    line_clamp: Option<usize>,
    color_bits: [u32; 4],
    scale_factor_bits: u32,
}

#[derive(Clone)]
pub(crate) struct CachedDialogTextLayout {
    lines: Rc<Vec<WrappedLine>>,
    line_heights: Rc<Vec<Pixels>>,
    size: Size<Pixels>,
    line_height: Pixels,
    wrap_width: Option<Pixels>,
    text_align: TextAlign,
}

#[derive(Default)]
struct DialogTextCache {
    entries: HashMap<DialogTextCacheKey, CachedDialogTextLayout>,
}

impl Global for DialogTextCache {}

/// Static-text element for scrollable modal dialogs (`AboutDialog`, `ShortcutsDialog`) that caches
/// shaped/wrapped lines per `App` across dialog opens and skips painting lines clipped outside the
/// scroll viewport (`UB2`, `UQ17`).
pub(crate) struct CachedStaticText {
    text: SharedString,
}

impl CachedStaticText {
    pub(crate) fn new(text: SharedString) -> Self {
        Self { text }
    }
}

impl Element for CachedStaticText {
    type RequestLayoutState = Rc<RefCell<Option<CachedDialogTextLayout>>>;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let text_style = window.text_style();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let line_height = window.pixel_snap(
            text_style
                .line_height
                .to_pixels(font_size.into(), window.rem_size()),
        );
        let scale_factor = window.scale_factor();
        let color = text_style.color;
        let color_bits = [
            color.h.to_bits(),
            color.s.to_bits(),
            color.l.to_bits(),
            color.a.to_bits(),
        ];
        let font_family = text_style.font_family.clone();
        let font_weight_bits = text_style.font_weight.0.to_bits();
        let font_style = match text_style.font_style {
            FontStyle::Normal => 0,
            FontStyle::Italic => 1,
            FontStyle::Oblique => 2,
        };
        let text_align = text_style.text_align;
        let text_align_key = match text_align {
            TextAlign::Left => 0,
            TextAlign::Center => 1,
            TextAlign::Right => 2,
        };
        let text = self.text.clone();
        let white_space_normal = text_style.white_space == WhiteSpace::Normal;
        let line_clamp = text_style.line_clamp;
        let state: Self::RequestLayoutState = Rc::default();
        let layout_state = Rc::clone(&state);

        let layout_id = window.request_measured_layout(
            Default::default(),
            move |known_dimensions, available_space, window, cx| {
                let wrap_width = if white_space_normal {
                    known_dimensions.width.or(match available_space.width {
                        AvailableSpace::Definite(x) => Some(x),
                        _ => None,
                    })
                } else {
                    None
                };

                if let Some(cached) = layout_state.borrow().as_ref()
                    && cached.wrap_width == wrap_width
                {
                    return cached.size;
                }

                let key = DialogTextCacheKey {
                    text: DialogText(text.clone()),
                    font_family: font_family.clone(),
                    font_weight_bits,
                    font_style,
                    text_align: text_align_key,
                    font_size_bits: f32::from(font_size).to_bits(),
                    line_height_bits: f32::from(line_height).to_bits(),
                    wrap_width_bits: wrap_width.map(|w| f32::from(w).to_bits()),
                    white_space_normal,
                    line_clamp,
                    color_bits,
                    scale_factor_bits: scale_factor.to_bits(),
                };

                if let Some(cached) = cx
                    .try_global::<DialogTextCache>()
                    .and_then(|cache| cache.entries.get(&key).cloned())
                {
                    let size = cached.size;
                    *layout_state.borrow_mut() = Some(cached);
                    return size;
                }

                let runs = [text_style.to_run(text.len())];
                let lines: Vec<WrappedLine> = window
                    .text_system()
                    .shape_text(text.clone(), font_size, &runs, wrap_width, line_clamp)
                    .map(|v| v.into_iter().collect())
                    .unwrap_or_default();

                let mut size: Size<Pixels> = Size::default();
                let mut line_heights = Vec::with_capacity(lines.len());
                for line in &lines {
                    let line_size = line.size(line_height);
                    size.height += line_size.height;
                    size.width = size.width.max(line_size.width).ceil();
                    line_heights.push(line_size.height);
                }

                let cached = CachedDialogTextLayout {
                    lines: Rc::new(lines),
                    line_heights: Rc::new(line_heights),
                    size,
                    line_height,
                    wrap_width,
                    text_align,
                };
                let cache = cx.default_global::<DialogTextCache>();
                if cache.entries.len() >= 1024 {
                    cache.entries.clear();
                }
                cache.entries.insert(key, cached.clone());
                *layout_state.borrow_mut() = Some(cached);
                size
            },
        );
        (layout_id, state)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let borrow = request_layout.borrow();
        let Some(cached) = borrow.as_ref() else {
            return;
        };
        let mask = window.content_mask().bounds;
        let pad = cached.line_height;
        let mut line_origin = bounds.origin;
        for (line, &height) in cached.lines.iter().zip(cached.line_heights.iter()) {
            if line_origin.y + height + pad >= mask.top() && line_origin.y - pad <= mask.bottom() {
                let _ = line.paint(
                    line_origin,
                    cached.line_height,
                    cached.text_align,
                    Some(bounds),
                    window,
                    cx,
                );
            }
            line_origin.y += height;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ActiveTheme;
    use gpui::{
        Context, FontWeight, Hsla, IntoElement, ParentElement as _, Render, TestAppContext, size,
    };

    struct ParityView {
        text: SharedString,
        font_family: SharedString,
        font_size: Pixels,
        use_cached: bool,
        scroll: ScrollHandle,
        use_alt_color: bool,
    }

    impl Render for ParityView {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let active = theme::theme(cx);
            let color = if self.use_alt_color {
                active.text_secondary
            } else {
                active.text_primary
            };
            let mut inner = div()
                .id("parity-box")
                .debug_selector(|| "parity-box".to_owned())
                .w(px(460.0))
                .max_h(px(300.0))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .font_family(self.font_family.clone())
                .font_weight(FontWeight::MEDIUM)
                .text_size(self.font_size)
                .text_color(theme::color(color));
            if self.use_cached {
                inner = inner.child(CachedStaticText::new(self.text.clone()));
            } else {
                inner = inner.child(self.text.clone());
            }
            div().size_full().child(inner)
        }
    }

    /// Short strings live inside `SharedString`, so their addresses say nothing about them.
    #[gpui::test]
    fn cached_static_text_tells_short_texts_of_one_length_apart(cx: &mut TestAppContext) {
        struct Rows(Vec<SharedString>);
        impl Render for Rows {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().children(self.0.iter().cloned().map(CachedStaticText::new))
            }
        }
        let rows = ["Ctrl+N", "Ctrl+O", "Ctrl+S"].map(|text| SharedString::from(text.to_owned()));
        let (_, cx) = cx.add_window_view(|_, _| Rows(rows.to_vec()));
        cx.run_until_parked();
        let mut drawn: Vec<String> = cx.update(|_, cx| {
            let entries = &cx.global::<DialogTextCache>().entries;
            let lines = entries.values().flat_map(|layout| layout.lines.iter());
            lines.map(|line| line.text.to_string()).collect()
        });
        drawn.sort();
        drawn.dedup();
        assert_eq!(drawn, ["Ctrl+N", "Ctrl+O", "Ctrl+S"]);
    }

    #[gpui::test]
    fn cached_static_text_matches_plain_text_layout_and_reuses_cache(cx: &mut TestAppContext) {
        cx.update(ActiveTheme::install);
        let sample = SharedString::new_static(super::about::THIRD_PARTY_RAW);

        let (plain_view, plain_cx) = cx.add_window_view(|_, _| ParityView {
            text: sample.clone(),
            font_family: SharedString::new_static("Inter"),
            font_size: px(12.0),
            use_cached: false,
            scroll: ScrollHandle::new(),
            use_alt_color: false,
        });
        plain_cx.simulate_resize(size(px(800.0), px(600.0)));
        plain_cx.run_until_parked();
        let plain_max_y = plain_cx.update(|_, cx| plain_view.read(cx).scroll.max_offset().y);
        let plain_bounds = plain_cx.debug_bounds("parity-box").unwrap();

        let (cached_view, cached_cx) = cx.add_window_view(|_, _| ParityView {
            text: sample.clone(),
            font_family: SharedString::new_static("Inter"),
            font_size: px(12.0),
            use_cached: true,
            scroll: ScrollHandle::new(),
            use_alt_color: false,
        });
        cached_cx.simulate_resize(size(px(800.0), px(600.0)));
        cached_cx.run_until_parked();
        let cached_max_y = cached_cx.update(|_, cx| cached_view.read(cx).scroll.max_offset().y);
        let cached_bounds = cached_cx.debug_bounds("parity-box").unwrap();

        assert_eq!(cached_bounds.size, plain_bounds.size);
        assert_eq!(cached_max_y, plain_max_y);
        let entries_after_first = cached_cx.update(|_, cx| {
            cx.try_global::<DialogTextCache>()
                .map_or(0, |c| c.entries.len())
        });
        assert!(entries_after_first > 0);

        // Re-rendering with the same parameters must hit the cache and add zero new entries.
        cached_cx.update(|_, cx| cx.notify(cached_view.entity_id()));
        cached_cx.run_until_parked();
        let entries_after_second = cached_cx.update(|_, cx| {
            cx.try_global::<DialogTextCache>()
                .map_or(0, |c| c.entries.len())
        });
        assert_eq!(entries_after_second, entries_after_first);

        // Switching theme color must miss the previous color entry and record a distinct entry.
        cached_cx.update(|_, cx| {
            cached_view.update(cx, |v, cx| {
                v.use_alt_color = true;
                cx.notify();
            });
        });
        cached_cx.run_until_parked();
        let entries_after_color = cached_cx.update(|_, cx| {
            cx.try_global::<DialogTextCache>()
                .map_or(0, |c| c.entries.len())
        });
        assert!(entries_after_color > entries_after_second);
    }

    struct AlignColorView {
        text: SharedString,
        text_align: TextAlign,
        color: Hsla,
    }

    impl Render for AlignColorView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                div()
                    .w(px(320.0))
                    .font_family("Inter")
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(12.0))
                    .text_color(self.color)
                    .text_align(self.text_align)
                    .child(CachedStaticText::new(self.text.clone())),
            )
        }
    }

    #[gpui::test]
    fn cached_static_text_distinguishes_text_align_and_exact_color(cx: &mut TestAppContext) {
        cx.update(ActiveTheme::install);
        let (primary_color, accent_color) = cx.update(|cx| {
            let active = theme::theme(cx);
            (
                theme::color(active.text_primary),
                theme::color(active.accent_mint),
            )
        });
        // Two distinct colors whose shifted 64-bit XOR would have collided before [u32; 4].
        let mut colliding_accent = accent_color;
        colliding_accent.h = f32::from_bits(accent_color.h.to_bits() ^ 0x0000_0001);
        colliding_accent.s = f32::from_bits(accent_color.s.to_bits() ^ 0x0001_0000);
        let xor_bits = |c: Hsla| {
            ((c.h.to_bits() as u64) << 48)
                ^ ((c.s.to_bits() as u64) << 32)
                ^ ((c.l.to_bits() as u64) << 16)
                ^ (c.a.to_bits() as u64)
        };
        assert_eq!(xor_bits(accent_color), xor_bits(colliding_accent));
        let exact_bits = |c: Hsla| [c.h.to_bits(), c.s.to_bits(), c.l.to_bits(), c.a.to_bits()];

        let sample = SharedString::new_static("Cached static text alignment and color");
        let (view, view_cx) = cx.add_window_view(|_, _| AlignColorView {
            text: sample.clone(),
            text_align: TextAlign::Left,
            color: primary_color,
        });
        view_cx.simulate_resize(size(px(800.0), px(600.0)));
        view_cx.run_until_parked();

        let snapshot = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                cx.global::<DialogTextCache>()
                    .entries
                    .iter()
                    .map(|(k, v)| (k.text_align, k.color_bits, v.text_align))
                    .collect::<Vec<_>>()
            })
        };

        let entries = snapshot(view_cx);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0], (0, exact_bits(primary_color), TextAlign::Left));

        view_cx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.text_align = TextAlign::Center;
                cx.notify();
            });
        });
        view_cx.run_until_parked();
        let entries = snapshot(view_cx);
        assert_eq!(entries.len(), 2);
        assert!(entries.contains(&(0, exact_bits(primary_color), TextAlign::Left)));
        assert!(entries.contains(&(1, exact_bits(primary_color), TextAlign::Center)));

        view_cx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.text_align = TextAlign::Right;
                cx.notify();
            });
        });
        view_cx.run_until_parked();
        let entries = snapshot(view_cx);
        assert_eq!(entries.len(), 3);
        assert!(entries.contains(&(2, exact_bits(primary_color), TextAlign::Right)));

        view_cx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.color = accent_color;
                cx.notify();
            });
        });
        view_cx.run_until_parked();
        let entries = snapshot(view_cx);
        assert_eq!(entries.len(), 4);
        assert!(entries.contains(&(2, exact_bits(accent_color), TextAlign::Right)));

        view_cx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.color = colliding_accent;
                cx.notify();
            });
        });
        view_cx.run_until_parked();
        let entries = snapshot(view_cx);
        assert_eq!(entries.len(), 5);
        assert!(entries.contains(&(2, exact_bits(colliding_accent), TextAlign::Right)));

        // Returning to an earlier (alignment, color) pair must hit the existing cache entry.
        view_cx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.text_align = TextAlign::Center;
                v.color = primary_color;
                cx.notify();
            });
        });
        view_cx.run_until_parked();
        assert_eq!(snapshot(view_cx).len(), 5);
    }
}
