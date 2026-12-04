//! Floating instruments inside the sheet area (UD5, UK10).

use super::strip::{InstrumentStrip, spec_for};
use crate::{
    actions::InstrumentKind,
    chrome::tab_order,
    key_target::{InstrumentId, KeyTarget, KeyTargetRouter, Nav},
    keymap::NavCancel,
    theme::{self, ThemeObserver},
    widgets::{IconButton, button::no_pointer_focus},
};
use gpui::{
    AnyView, App, Bounds, BoxShadow, Context, DispatchPhase, ElementId, Entity, FocusHandle,
    FontWeight, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, Role, Size,
    StyleRefinement, WeakEntity, Window, canvas, div, point, prelude::*, px, size,
};
use std::rc::Rc;

const HEADER_HEIGHT: f32 = 38.0;
const FRAME_BORDER: f32 = 1.0;

struct Frame {
    kind: InstrumentKind,
    origin: Point<Pixels>,
    view: Entity<FloatingFrame>,
}

struct Drag {
    kind: InstrumentKind,
    pointer_offset: Point<Pixels>,
}

/// Owns the frame order and positions. Pointer motion invalidates only this layer.
pub struct InstrumentLayer {
    strip: WeakEntity<InstrumentStrip>,
    frames: Vec<Frame>,
    area: Size<Pixels>,
    drag: Option<Drag>,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl InstrumentLayer {
    pub fn new(strip: &Entity<InstrumentStrip>) -> Self {
        Self {
            theme_observer: ThemeObserver::default(),
            strip: strip.downgrade(),
            frames: Vec::new(),
            area: Size::default(),
            drag: None,
            renders: 0,
        }
    }

    /// Whether a floating frame for `kind` is currently open.
    pub fn is_open(&self, kind: InstrumentKind) -> bool {
        self.frames.iter().any(|frame| frame.kind == kind)
    }

    /// The topmost open instrument frame in z-order, if any.
    pub fn top_kind(&self) -> Option<InstrumentKind> {
        self.frames.last().map(|frame| frame.kind)
    }

    /// Current sheet-relative top-left origin of an open frame.
    pub fn frame_origin(&self, kind: InstrumentKind) -> Option<Point<Pixels>> {
        self.frames
            .iter()
            .find(|frame| frame.kind == kind)
            .map(|frame| frame.origin)
    }

    /// Number of currently open floating frames.
    pub fn open_count(&self) -> usize {
        self.frames.len()
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    /// How many times the open frame for `kind` has rendered.
    #[cfg(test)]
    pub(crate) fn frame_render_count(&self, kind: InstrumentKind, cx: &gpui::App) -> Option<u64> {
        self.frames
            .iter()
            .find(|frame| frame.kind == kind)
            .map(|frame| frame.view.read(cx).renders)
    }

    /// Focus handle of the floating frame for `kind`, if open (`UINV12`).
    pub fn frame_focus(&self, kind: InstrumentKind, cx: &App) -> Option<FocusHandle> {
        self.frames
            .iter()
            .find(|frame| frame.kind == kind)
            .map(|frame| frame.view.read(cx).focus.clone())
    }

    /// Focus handle of the close button inside `kind`'s floating frame, if open (`UINV12`).
    pub fn close_button_focus(&self, kind: InstrumentKind, cx: &App) -> Option<FocusHandle> {
        self.frames
            .iter()
            .find(|frame| frame.kind == kind)
            .map(|frame| frame.view.read(cx).close_focus.clone())
    }

    fn frame_has_focus(&self, kind: InstrumentKind, window: &Window, cx: &App) -> bool {
        self.frames
            .iter()
            .find(|frame| frame.kind == kind)
            .is_some_and(|frame| {
                let view = frame.view.read(cx);
                view.focus.is_focused(window)
                    || view.close_focus.is_focused(window)
                    || view.focus.contains_focused(window, cx)
            })
    }

    fn any_frame_has_focus(&self, window: &Window, cx: &App) -> bool {
        self.frames
            .iter()
            .any(|frame| self.frame_has_focus(frame.kind, window, cx))
    }

    fn sync_tab_indices(&self, cx: &mut Context<Self>) {
        for (rank, frame) in self.frames.iter().enumerate() {
            let base = tab_order::INSTRUMENT_FRAME_BASE + (rank as isize) * 10;
            if frame.view.read(cx).tab_base != base {
                frame.view.update(cx, |view, cx| {
                    view.tab_base = base;
                    let _ = view.focus.clone().tab_index(base).tab_stop(true);
                    let _ = view.close_focus.clone().tab_index(base + 1).tab_stop(true);
                    cx.notify();
                });
            }
        }
    }

    /// Cancels any active header drag without closing open frames (e.g. when a modal opens).
    pub fn cancel_drag(&mut self) {
        self.drag = None;
    }

    /// Opens a default frame or raises the existing one.
    pub fn open(&mut self, kind: InstrumentKind, window: &mut Window, cx: &mut Context<Self>) {
        let index = match self.frames.iter().position(|frame| frame.kind == kind) {
            Some(index) => index,
            None => {
                let offset = px(24.0 + 24.0 * self.frames.len() as f32);
                let origin = clamp_origin(point(offset, offset), preferred_size(kind), self.area);
                let owner = cx.weak_entity();
                let tab_base = tab_order::INSTRUMENT_FRAME_BASE + (self.frames.len() as isize) * 10;
                let view = cx.new(|cx| FloatingFrame {
                    theme_observer: ThemeObserver::default(),
                    #[cfg(test)]
                    renders: 0,
                    kind,
                    owner,
                    focus: cx.focus_handle().tab_index(tab_base).tab_stop(true),
                    close_focus: cx.focus_handle().tab_index(tab_base + 1).tab_stop(true),
                    tab_base,
                    content: None,
                });
                self.frames.push(Frame { kind, origin, view });
                self.strip
                    .update(cx, |strip, cx| strip.set_placed(kind, true, cx))
                    .ok();
                cx.notify();
                self.frames.len() - 1
            }
        };
        self.raise(index, window, cx);
    }

    /// Replaces a frame's static body with an instrument view.
    pub fn set_content(&mut self, kind: InstrumentKind, content: AnyView, cx: &mut Context<Self>) {
        if let Some(frame) = self.frames.iter().find(|frame| frame.kind == kind) {
            frame.view.update(cx, |view, cx| {
                view.content = Some(content);
                cx.notify();
            });
        }
    }

    pub fn clamp_to(&mut self, area: Bounds<Pixels>, cx: &mut Context<Self>) {
        if self.area == area.size {
            return;
        }
        let prev_area = self.area;
        self.area = area.size;
        if self.frames.is_empty() {
            return;
        }
        let mut changed = false;
        for frame in &mut self.frames {
            let pref = preferred_size(frame.kind);
            let old_w = frame_width(pref.width, prev_area.width);
            let new_w = frame_width(pref.width, self.area.width);
            let next = clamp_origin(frame.origin, pref, self.area);
            if frame.origin != next || old_w != new_w {
                frame.origin = next;
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn activate(
        &mut self,
        kind: InstrumentKind,
        pointer: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.frames.iter().position(|frame| frame.kind == kind) {
            self.drag = pointer.map(|pointer| Drag {
                kind,
                pointer_offset: pointer - self.frames[index].origin,
            });
            self.raise(index, window, cx);
        }
    }

    fn raise(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let kind = self.frames[index].kind;
        if index + 1 != self.frames.len() {
            let frame = self.frames.remove(index);
            self.frames.push(frame);
            self.sync_tab_indices(cx);
            cx.notify();
        }
        if let Some(router) = KeyTargetRouter::for_window(window, cx) {
            let owner = cx.weak_entity();
            router.update(cx, |router, _| {
                for frame in &self.frames {
                    router.close(key_target(frame.kind));
                }
                router.open(
                    key_target(kind),
                    owner.clone(),
                    Rc::new(move |nav, window, cx| {
                        if nav == Nav::Cancel {
                            let return_sheet = owner
                                .update(cx, |this, cx| {
                                    let had_focus = this.any_frame_has_focus(window, cx);
                                    this.drag = None;
                                    this.release_key_target(kind, window, cx);
                                    had_focus
                                })
                                .unwrap_or(false);
                            if return_sheet {
                                let _ = KeyTargetRouter::focus_sheet(window, cx);
                            }
                        }
                    }),
                );
            });
        }
    }

    fn release_key_target(&self, kind: InstrumentKind, window: &Window, cx: &mut Context<Self>) {
        if let Some(router) = KeyTargetRouter::for_window(window, cx) {
            router.update(cx, |router, _| router.close(key_target(kind)));
        }
    }

    /// Closes the floating frame for `kind`, releasing its key target and strip dot.
    pub fn close(&mut self, kind: InstrumentKind, window: &Window, cx: &mut Context<Self>) {
        let before = self.frames.len();
        self.frames.retain(|frame| frame.kind != kind);
        if self.frames.len() == before {
            return;
        }
        if self.drag.as_ref().is_some_and(|drag| drag.kind == kind) {
            self.drag = None;
        }
        self.release_key_target(kind, window, cx);
        self.sync_tab_indices(cx);
        self.strip
            .update(cx, |strip, cx| strip.set_placed(kind, false, cx))
            .ok();
        cx.notify();
    }

    fn move_pointer(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) -> bool {
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            return false;
        }
        let Some(drag) = &self.drag else {
            return false;
        };
        let Some(frame) = self.frames.iter_mut().find(|frame| frame.kind == drag.kind) else {
            return false;
        };
        let origin = clamp_origin(
            event.position - drag.pointer_offset,
            preferred_size(frame.kind),
            self.area,
        );
        if frame.origin != origin {
            frame.origin = origin;
            cx.notify();
        }
        true
    }
}

pub(crate) fn key_target(kind: InstrumentKind) -> KeyTarget {
    let index = InstrumentKind::ALL
        .iter()
        .position(|item| *item == kind)
        .unwrap();
    KeyTarget::Instrument(InstrumentId(index as u32))
}

fn preferred_size(kind: InstrumentKind) -> Size<Pixels> {
    match kind {
        InstrumentKind::Oscilloscope | InstrumentKind::FourChannelScope => {
            size(px(576.0), px(468.0))
        }
        _ => size(px(320.0), px(220.0)),
    }
}

fn frame_width(preferred: Pixels, area_width: Pixels) -> Pixels {
    if area_width > px(0.0) {
        preferred.min(area_width)
    } else {
        preferred
    }
}

fn clamp_origin(origin: Point<Pixels>, frame: Size<Pixels>, area: Size<Pixels>) -> Point<Pixels> {
    let x = if area.width > px(0.0) {
        origin
            .x
            .clamp(px(0.0), (area.width - frame.width).max(px(0.0)))
    } else {
        origin.x.max(px(0.0))
    };
    let y = if area.height > px(0.0) {
        origin.y.clamp(
            px(0.0),
            (area.height - px(HEADER_HEIGHT + FRAME_BORDER)).max(px(0.0)),
        )
    } else {
        origin.y.max(px(0.0))
    };
    point(x, y)
}

impl Render for InstrumentLayer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        self.theme_observer.theme(cx);
        let owner = cx.weak_entity();
        let track_pointer = canvas(
            move |bounds, window, cx| {
                if owner
                    .upgrade()
                    .is_some_and(|layer| layer.read(cx).area != bounds.size)
                {
                    let owner = owner.clone();
                    window.defer(cx, move |_, cx| {
                        owner
                            .update(cx, |layer, cx| layer.clamp_to(bounds, cx))
                            .ok();
                    });
                }
                owner
            },
            |_, owner, window, _| {
                let moving = owner.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture
                        && moving
                            .update(cx, |layer, cx| layer.move_pointer(event, cx))
                            .unwrap_or(false)
                    {
                        cx.stop_propagation();
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        owner.update(cx, |layer, _| layer.drag = None).ok();
                    }
                });
            },
        )
        .absolute()
        .size_full();

        div()
            .size_full()
            .child(track_pointer)
            .children(self.frames.iter().map(|frame| {
                let preferred = preferred_size(frame.kind);
                frame.view.clone().cached(
                    StyleRefinement::default()
                        .absolute()
                        .left(frame.origin.x)
                        .top(frame.origin.y)
                        .w(frame_width(preferred.width, self.area.width))
                        .h(preferred.height),
                )
            }))
    }
}

struct FloatingFrame {
    kind: InstrumentKind,
    owner: WeakEntity<InstrumentLayer>,
    focus: FocusHandle,
    close_focus: FocusHandle,
    tab_base: isize,
    content: Option<AnyView>,
    theme_observer: ThemeObserver,
    #[cfg(test)]
    renders: u64,
}

impl Render for FloatingFrame {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let kind = self.kind;
        let spec = spec_for(kind);
        let active = self.theme_observer.theme(cx);
        let focus_visible = self.focus.is_focused(window) && window.last_input_was_keyboard();
        let body_owner = self.owner.clone();
        let header_owner = self.owner.clone();
        let close_owner = self.owner.clone();
        let selector = spec.id.replace("window.instrument.", "instrument-frame-");
        let debug_selector = selector.clone();
        let header_selector = format!("{selector}-header");
        let header_debug = header_selector.clone();
        let title_selector = format!("{selector}-title");
        let title_debug = title_selector.clone();
        let close_selector = format!("{selector}-close");
        let designator = match kind {
            InstrumentKind::Oscilloscope => "XSC1",
            InstrumentKind::Multimeter => "XMM1",
            InstrumentKind::BodePlotter => "XBP1",
            _ => "",
        };

        no_pointer_focus(div().id(selector))
            .debug_selector(move || debug_selector)
            .role(Role::Region)
            .aria_label(spec.label)
            .relative()
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NavCancel, window, cx| {
                if (this.focus.is_focused(window)
                    || this.close_focus.is_focused(window)
                    || this.focus.contains_focused(window, cx))
                    && KeyTargetRouter::focus_sheet(window, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .occlude()
            .flex()
            .flex_col()
            .rounded(px(12.0))
            .border_1()
            .border_color(theme::color(active.rule))
            .bg(theme::color(active.bg_card))
            .shadow(vec![BoxShadow {
                color: theme::color(active.shadow),
                offset: point(px(0.0), px(14.0)),
                blur_radius: px(36.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .on_any_mouse_down(move |event, window, cx| {
                if event.button == MouseButton::Left {
                    body_owner
                        .update(cx, |layer, cx| layer.activate(kind, None, window, cx))
                        .ok();
                }
                cx.stop_propagation();
            })
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id(header_selector)
                    .debug_selector(move || header_debug)
                    .role(Role::Group)
                    .aria_label(format!("{} header", spec.label))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .h(px(HEADER_HEIGHT))
                    .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                        header_owner
                            .update(cx, |layer, cx| {
                                layer.activate(kind, Some(event.position), window, cx);
                            })
                            .ok();
                        cx.stop_propagation();
                    })
                    .when(!designator.is_empty(), |header| {
                        header.child(
                            div()
                                .font_family("Source Code Pro")
                                .text_size(px(11.0))
                                .text_color(theme::color(active.text_secondary))
                                .child(designator),
                        )
                    })
                    .child(
                        div()
                            .id(ElementId::Name(title_selector.into()))
                            .debug_selector(move || title_debug)
                            .role(Role::Heading)
                            .aria_level(2)
                            .aria_label(spec.label)
                            .flex_1()
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.0))
                            .text_color(theme::color(active.text_primary))
                            .child(spec.label),
                    )
                    .child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                IconButton::new(close_selector, "x")
                                    .aria_label("Close instrument")
                                    .focus_handle(&self.close_focus)
                                    .tab_index(self.tab_base + 1)
                                    .on_click(move |_, window, cx| {
                                        let return_sheet =
                                            close_owner.upgrade().is_some_and(|layer| {
                                                layer.read(cx).frame_has_focus(kind, window, cx)
                                            });
                                        close_owner
                                            .update(cx, |layer, cx| layer.close(kind, window, cx))
                                            .ok();
                                        if return_sheet {
                                            let _ = KeyTargetRouter::focus_sheet(window, cx);
                                        }
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .m(px(12.0))
                    .rounded(px(6.0))
                    .bg(theme::color(active.bg_panel))
                    .when_some(self.content.clone(), |body, content| body.child(content)),
            )
            .when(focus_visible, |this| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .rounded(px(12.0))
                        .border_2()
                        .border_color(theme::color(active.focus_ring)),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{FocusHandle, Modifiers, TestAppContext};

    #[gpui::test]
    fn ud5_frames_drag_raise_clamp_and_release_key_target(cx: &mut TestAppContext) {
        cx.update(|cx| cx.bind_keys(crate::keymap::default_bindings()));
        let (host, cx) = cx.add_window_view(|window, cx| {
            let router = KeyTargetRouter::install(window, cx);
            let strip = cx.new(|_| InstrumentStrip::new());
            let layer = cx.new(|_| InstrumentLayer::new(&strip));
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            TestHost {
                focus,
                router,
                strip,
                layer,
            }
        });
        cx.simulate_resize(size(px(1024.0), px(768.0)));
        cx.run_until_parked();
        let (layer, router) = cx.update(|_, cx| {
            let host = host.read(cx);
            (host.layer.clone(), host.router.clone())
        });

        use InstrumentKind::{FunctionGenerator, Wattmeter};
        cx.update(|window, cx| {
            layer.update(cx, |layer, cx| {
                layer.open(FunctionGenerator, window, cx);
                layer.open(Wattmeter, window, cx);
            });
        });
        cx.run_until_parked();

        // The first header has an exposed top edge even with the second frame above it.
        let at = point(px(40.0), px(40.0));
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        for frame in 1..=30 {
            cx.simulate_mouse_move(
                point(at.x + px(200.0 * frame as f32 / 30.0), at.y),
                MouseButton::Left,
                Modifiers::none(),
            );
            cx.run_until_parked();
        }
        cx.simulate_mouse_up(
            point(at.x + px(200.0), at.y),
            MouseButton::Left,
            Modifiers::none(),
        );

        cx.update(|_, cx| {
            let front = layer.read(cx).frames.last().unwrap();
            assert_eq!(front.kind, FunctionGenerator);
            assert_eq!(front.origin, point(px(224.0), px(24.0)));
            assert_eq!(router.read(cx).target(), key_target(FunctionGenerator));
        });

        cx.simulate_resize(size(px(380.0), px(260.0)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(layer.read(cx).frames.last().unwrap().origin.x, px(60.0));
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(host.read(cx).focus.is_focused(window));
            assert_eq!(router.read(cx).target(), KeyTarget::Sheet);
            assert_eq!(layer.read(cx).frames.len(), 2);
        });

        let close = cx
            .debug_bounds("instrument-frame-function_generator-close")
            .unwrap()
            .center();
        cx.simulate_mouse_down(close, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(close, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(layer.read(cx).frames.len(), 1);
            assert_eq!(layer.read(cx).frames[0].kind, Wattmeter);
            assert_eq!(router.read(cx).target(), KeyTarget::Sheet);
        });
    }

    struct TestHost {
        focus: FocusHandle,
        router: Entity<KeyTargetRouter>,
        strip: Entity<InstrumentStrip>,
        layer: Entity<InstrumentLayer>,
    }

    impl Render for TestHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            KeyTargetRouter::attach(
                &self.router,
                div()
                    .size_full()
                    .key_context("Shell")
                    .track_focus(&self.focus)
                    .child(self.layer.clone())
                    .child(
                        self.strip
                            .clone()
                            .cached(StyleRefinement::default().size(px(0.0))),
                    ),
            )
        }
    }
}
