//! Floating instruments inside the sheet area (UD5, UK10).

use super::strip::{InstrumentStrip, spec_for};
use crate::{
    actions::InstrumentKind,
    chrome::tab_order,
    key_target::{InstrumentId, KeyTarget, KeyTargetRouter, Nav},
    keymap::NavCancel,
    theme::{self, ActiveTheme, ThemeObserver},
    widgets::{IconButton, button::no_pointer_focus},
};
use gpui::{
    AnyView, App, Bounds, BoxShadow, Context, DispatchPhase, ElementId, Entity, EventEmitter,
    FocusHandle, FontWeight, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, Render,
    Role, Size, StyleRefinement, Subscription, WeakEntity, Window, canvas, div, point, prelude::*,
    px, size,
};
use omnia_canvas::InstrumentStub;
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

/// Events emitted by [`InstrumentLayer`] when a floating frame lifecycle changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstrumentLayerEvent {
    Closed(InstrumentKind),
}

impl EventEmitter<InstrumentLayerEvent> for InstrumentLayer {}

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

    /// Hosted [`InstrumentStub`] for the open frame `kind`, while showing the default stub (`U5.5`).
    #[cfg(test)]
    pub(crate) fn frame_stub(
        &self,
        kind: InstrumentKind,
        cx: &gpui::App,
    ) -> Option<Entity<InstrumentStub>> {
        self.frames
            .iter()
            .find(|frame| frame.kind == kind)
            .and_then(|frame| frame.view.read(cx).stub.clone())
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

    /// Whether a floating frame's header is being dragged (mcp-plan.md 11.6.2 `WorkspaceDrag`).
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Cancels any active header drag without closing open frames (e.g. when a modal opens).
    pub fn cancel_drag(&mut self) {
        self.drag = None;
    }

    /// Opens a default frame hosting `T7.3`'s animated [`InstrumentStub`] or raises the existing one.
    pub fn open(&mut self, kind: InstrumentKind, window: &mut Window, cx: &mut Context<Self>) {
        let index = match self.frames.iter().position(|frame| frame.kind == kind) {
            Some(index) => index,
            None => {
                let offset = px(24.0 + 24.0 * self.frames.len() as f32);
                let origin = clamp_origin(point(offset, offset), preferred_size(kind), self.area);
                let owner = cx.weak_entity();
                let tab_base = tab_order::INSTRUMENT_FRAME_BASE + (self.frames.len() as isize) * 10;
                let stub = cx.new(|cx| InstrumentStub::new(theme::theme(cx)));
                let content: AnyView = stub.clone().into();
                let weak_stub = stub.downgrade();
                let view = cx.new(|cx| {
                    let stub_theme = cx.observe_global::<ActiveTheme>(move |_, cx| {
                        let next = theme::theme(cx);
                        let _ = weak_stub.update(cx, |stub, cx| stub.set_theme(next, cx));
                    });
                    FloatingFrame {
                        theme_observer: ThemeObserver::default(),
                        #[cfg(test)]
                        renders: 0,
                        kind,
                        owner,
                        focus: cx.focus_handle().tab_index(tab_base).tab_stop(true),
                        close_focus: cx.focus_handle().tab_index(tab_base + 1).tab_stop(true),
                        tab_base,
                        content: Some(content),
                        stub: Some(stub),
                        stub_theme: Some(stub_theme),
                    }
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

    /// Replaces a frame's default stub body with an instrument view.
    pub fn set_content(&mut self, kind: InstrumentKind, content: AnyView, cx: &mut Context<Self>) {
        if let Some(frame) = self.frames.iter().find(|frame| frame.kind == kind) {
            frame.view.update(cx, |view, cx| {
                view.stop_stub(cx);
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

    /// Closes the floating frame for `kind`, stopping its stub, releasing its key target and strip dot.
    pub fn close(&mut self, kind: InstrumentKind, window: &Window, cx: &mut Context<Self>) {
        let Some(index) = self.frames.iter().position(|frame| frame.kind == kind) else {
            return;
        };
        let frame = self.frames.remove(index);
        frame.view.update(cx, |view, cx| {
            view.stop_stub(cx);
            view.content = None;
        });
        if self.drag.as_ref().is_some_and(|drag| drag.kind == kind) {
            self.drag = None;
        }
        self.release_key_target(kind, window, cx);
        self.sync_tab_indices(cx);
        self.strip
            .update(cx, |strip, cx| strip.set_placed(kind, false, cx))
            .ok();
        cx.emit(InstrumentLayerEvent::Closed(kind));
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
        InstrumentKind::BodePlotter => size(px(520.0), px(360.0)),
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
    stub: Option<Entity<InstrumentStub>>,
    stub_theme: Option<Subscription>,
    theme_observer: ThemeObserver,
    #[cfg(test)]
    renders: u64,
}

impl FloatingFrame {
    fn stop_stub(&mut self, cx: &mut Context<Self>) {
        self.stub_theme = None;
        if let Some(stub) = self.stub.take() {
            stub.update(cx, |stub, cx| stub.set_running(false, cx));
        }
    }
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
                    .m(px(if kind == InstrumentKind::Multimeter {
                        0.0
                    } else {
                        12.0
                    }))
                    .rounded(px(6.0))
                    .overflow_hidden()
                    .bg(theme::color(active.bg_panel))
                    // UG19: FloatingFrame lives inside a `.cached()` InstrumentLayer, which isolates
                    // animating instruments from SheetView, OverlayView, and sibling Workspace
                    // chrome; any stub tick dirties this frame and InstrumentLayer, so an inner
                    // `.cached()` wrapper around `content` would still repaint whenever InstrumentLayer
                    // re-renders.
                    .when_some(self.content.clone(), |body, content| {
                        body.child(div().size_full().child(content))
                    }),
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
    use crate::{
        actions::{SetTheme, ToggleInstrument},
        shell::test_support::{bounds, open as open_shell, to_mouse},
        theme::{ThemeChoice, follow_appearance, set_choice},
    };
    use gpui::{FocusHandle, Modifiers, TestAppContext, VisualTestContext, WindowAppearance};
    use omnia_canvas::{Camera, DEFAULT_INSTRUMENT_SIZE, InstrumentRate, OverlayView};
    use omnia_doc::{Doc, GRID_NM, Label, Orient, Part, Pt, Wire};
    use omnia_symbols::SymbolLibrary;
    use omnia_theme::{GRAPHITE, GRAY};
    use std::cell::Cell;

    fn sample_doc() -> Doc {
        let lib = SymbolLibrary::builtin();
        let res = lib.by_name("Resistor-IEEE-Standard").unwrap();
        let cap = lib.by_name("Capacitor-IEEE-NonPolarized").unwrap();
        let res_def = lib.get(res);
        let cap_def = lib.get(cap);
        let g = GRID_NM;

        Doc::from_items(
            [
                (
                    Part {
                        symbol: res,
                        at: Pt { x: -8 * g, y: 0 },
                        orient: Orient::IDENTITY,
                        designator: "R1".into(),
                        value: "10k".into(),
                    },
                    res_def.pins.iter().map(|p| p.at).collect(),
                    res_def.bounds,
                ),
                (
                    Part {
                        symbol: cap,
                        at: Pt { x: 8 * g, y: 0 },
                        orient: Orient::IDENTITY,
                        designator: "C1".into(),
                        value: "100n".into(),
                    },
                    cap_def.pins.iter().map(|p| p.at).collect(),
                    cap_def.bounds,
                ),
            ],
            [Wire {
                a: Pt { x: -6 * g, y: 0 },
                b: Pt { x: 6 * g, y: 0 },
            }],
            [Label {
                at: Pt { x: 0, y: 2 * g },
                text: "SIG".into(),
            }],
        )
        .unwrap()
    }

    struct EmptyBody;

    impl Render for EmptyBody {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    struct OverlayLayerHost {
        focus: FocusHandle,
        router: Entity<KeyTargetRouter>,
        overlay: Entity<OverlayView>,
        strip: Entity<InstrumentStrip>,
        layer: Entity<InstrumentLayer>,
    }

    impl Render for OverlayLayerHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            KeyTargetRouter::attach(
                &self.router,
                div()
                    .relative()
                    .size_full()
                    .key_context("Shell")
                    .track_focus(&self.focus)
                    .child(
                        self.overlay
                            .clone()
                            .cached(StyleRefinement::default().size_full()),
                    )
                    .child(
                        self.layer
                            .clone()
                            .cached(StyleRefinement::default().size_full()),
                    )
                    .child(
                        self.strip
                            .clone()
                            .cached(StyleRefinement::default().size(px(0.0))),
                    ),
            )
        }
    }

    #[gpui::test]
    fn u5_5_frame_hosts_animated_stub_with_theme_and_lifecycle(cx: &mut TestAppContext) {
        cx.update(|cx| {
            ActiveTheme::install(cx);
            follow_appearance(WindowAppearance::Light, cx);
            cx.bind_keys(crate::keymap::default_bindings());
        });
        let doc = cx.new(|_| sample_doc());
        let (host, cx) = cx.add_window_view(|window, cx| {
            let router = KeyTargetRouter::install(window, cx);
            let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
            let overlay = cx.new(|cx| OverlayView::new(doc, camera, &GRAPHITE, cx));
            let focus = overlay.read(cx).focus_handle().clone();
            window.focus(&focus, cx);
            let strip = cx.new(|_| InstrumentStrip::new());
            let layer = cx.new(|_| InstrumentLayer::new(&strip));
            OverlayLayerHost {
                focus,
                router,
                overlay,
                strip,
                layer,
            }
        });
        cx.simulate_resize(size(px(1280.0), px(800.0)));
        cx.run_until_parked();

        let (layer, overlay) = cx.update(|_, cx| {
            let host = host.read(cx);
            (host.layer.clone(), host.overlay.clone())
        });
        let sheet_notifies = Rc::new(std::cell::Cell::new(0u32));
        let sn = sheet_notifies.clone();
        cx.update(|_, cx| {
            let sheet = overlay.read(cx).sheet_entity().clone();
            cx.observe(&sheet, move |_, _| sn.set(sn.get() + 1))
                .detach();
        });

        let (initial_sheet_paints, initial_overlay_paints) = cx.update(|_, cx| {
            (
                overlay.read(cx).sheet_paint_count(cx),
                overlay.read(cx).overlay_paint_count(),
            )
        });

        // Opening Oscilloscope and FunctionGenerator creates animated InstrumentStubs with 0 sheet paints.
        cx.update(|window, cx| {
            layer.update(cx, |layer, cx| {
                layer.open(InstrumentKind::Oscilloscope, window, cx);
                layer.open(InstrumentKind::FunctionGenerator, window, cx);
            });
        });
        cx.run_until_parked();

        let scope_bounds = cx
            .debug_bounds("instrument-frame-oscilloscope")
            .expect("oscilloscope frame rendered");
        assert_eq!(
            scope_bounds.size,
            size(px(DEFAULT_INSTRUMENT_SIZE.0), px(DEFAULT_INSTRUMENT_SIZE.1)),
            "U5.5/UK10: oscilloscope frame matches DEFAULT_INSTRUMENT_SIZE"
        );

        let (scope_stub, fg_stub) = cx.update(|_, cx| {
            let l = layer.read(cx);
            (
                l.frame_stub(InstrumentKind::Oscilloscope, cx)
                    .expect("oscilloscope stub hosted"),
                l.frame_stub(InstrumentKind::FunctionGenerator, cx)
                    .expect("function generator stub hosted"),
            )
        });
        let (initial_scope_paints, initial_fg_paints) = cx.update(|_, cx| {
            let scope = scope_stub.read(cx);
            let fg = fg_stub.read(cx);
            assert!(scope.is_running());
            assert!(fg.is_running());
            assert!(std::ptr::eq(scope.theme(), &GRAPHITE));
            assert!(std::ptr::eq(fg.theme(), &GRAPHITE));
            assert_eq!(scope.tick_count(), 0);
            assert_eq!(fg.tick_count(), 0);
            let mut quads = Vec::new();
            scope.paint_quads(scope_bounds, 1.0, |q| quads.push(q.bounds));
            assert!(!quads.is_empty());
            assert_eq!(
                overlay.read(cx).sheet_paint_count(cx),
                initial_sheet_paints,
                "UINV2: opening frames must not repaint SheetView"
            );
            (scope.paint_count(), fg.paint_count())
        });
        assert!(initial_scope_paints >= 1);
        assert!(initial_fg_paints >= 1);

        // T7.3 / INV11: 60 Hz animation inside U4.1 frames moves SheetView paint count by 0.
        for _ in 0..60 {
            let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
            assert_eq!(ran, 2);
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            let scope = scope_stub.read(cx);
            let fg = fg_stub.read(cx);
            assert_eq!(scope.tick_count(), 60);
            assert_eq!(fg.tick_count(), 60);
            assert_eq!(scope.paint_count(), initial_scope_paints + 60);
            assert_eq!(fg.paint_count(), initial_fg_paints + 60);
            assert_eq!(
                overlay.read(cx).sheet_paint_count(cx),
                initial_sheet_paints,
                "INV11: SheetView must not repaint while U4.1 instrument stubs animate at 60 Hz"
            );
            assert_eq!(
                overlay.read(cx).overlay_paint_count(),
                initial_overlay_paints
            );
        });
        assert_eq!(sheet_notifies.get(), 0);

        // 30 Hz cadence throttle works inside U4.1 frame without repainting SheetView or OverlayView.
        // Pause the sibling 60 Hz stub so InstrumentLayer is only notified on 30 Hz ticks (UG19: a
        // dirty InstrumentLayer still re-renders descendant frames, so paused fg_stub repaints 15
        // times without advancing tick_count).
        cx.update(|_, cx| {
            fg_stub.update(cx, |s, cx| s.set_running(false, cx));
            scope_stub.update(cx, |s, cx| s.set_rate(InstrumentRate::Hz30, cx));
        });
        cx.run_until_parked();
        let (scope_paints_30, scope_ticks_30, fg_paints_30, fg_ticks_30) = cx.update(|_, cx| {
            let scope = scope_stub.read(cx);
            let fg = fg_stub.read(cx);
            (
                scope.paint_count(),
                scope.tick_count(),
                fg.paint_count(),
                fg.tick_count(),
            )
        });
        for step in 0..30 {
            let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
            if step == 0 {
                // One superseded 60 Hz callback per stub may still be queued.
                assert!((1..=3).contains(&ran));
            } else {
                assert_eq!(ran, 1);
            }
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            let scope = scope_stub.read(cx);
            let fg = fg_stub.read(cx);
            assert_eq!(scope.tick_count(), scope_ticks_30 + 15);
            assert_eq!(scope.paint_count(), scope_paints_30 + 15);
            assert_eq!(fg.tick_count(), fg_ticks_30);
            assert_eq!(fg.paint_count(), fg_paints_30 + 15);
            assert_eq!(overlay.read(cx).sheet_paint_count(cx), initial_sheet_paints);
            assert_eq!(
                overlay.read(cx).overlay_paint_count(),
                initial_overlay_paints
            );
        });
        assert_eq!(sheet_notifies.get(), 0);
        cx.update(|_, cx| {
            fg_stub.update(cx, |s, cx| s.set_running(true, cx));
        });
        cx.run_until_parked();

        // U3.2 runtime theme propagation updates hosted stubs without touching SheetView.
        let (scope_paints_theme, fg_paints_theme) = cx.update(|_, cx| {
            (
                scope_stub.read(cx).paint_count(),
                fg_stub.read(cx).paint_count(),
            )
        });
        cx.update(|_, cx| set_choice(ThemeChoice::Gray, cx));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let scope = scope_stub.read(cx);
            let fg = fg_stub.read(cx);
            assert!(std::ptr::eq(scope.theme(), &GRAY));
            assert!(std::ptr::eq(fg.theme(), &GRAY));
            assert_eq!(scope.paint_count(), scope_paints_theme + 1);
            assert_eq!(fg.paint_count(), fg_paints_theme + 1);
            assert_eq!(overlay.read(cx).sheet_paint_count(cx), initial_sheet_paints);
        });

        // Choice change that resolves to the same &GRAY theme notifies nothing.
        let scope_renders_same = cx.update(|_, cx| scope_stub.read(cx).render_count());
        cx.update(|_, cx| set_choice(ThemeChoice::System, cx));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(scope_stub.read(cx).render_count(), scope_renders_same);
            assert!(std::ptr::eq(scope_stub.read(cx).theme(), &GRAY));
        });

        // Closing Oscilloscope immediately stops its stub while FunctionGenerator keeps animating.
        cx.update(|window, cx| {
            layer.update(cx, |layer, cx| {
                layer.close(InstrumentKind::Oscilloscope, window, cx);
            });
        });
        cx.run_until_parked();
        assert!(cx.update(|_, cx| !scope_stub.read(cx).is_running()));
        let fg_ticks_before = cx.update(|_, cx| fg_stub.read(cx).tick_count());
        for _ in 0..5 {
            let _ = cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            assert_eq!(fg_stub.read(cx).tick_count(), fg_ticks_before + 5);
            assert_eq!(overlay.read(cx).sheet_paint_count(cx), initial_sheet_paints);
        });

        // Reopening Oscilloscope creates a fresh stub with the active Gray theme; set_content stops it.
        cx.update(|window, cx| {
            layer.update(cx, |layer, cx| {
                layer.open(InstrumentKind::Oscilloscope, window, cx);
            });
        });
        cx.run_until_parked();
        let reopened_stub = cx.update(|_, cx| {
            let stub = layer
                .read(cx)
                .frame_stub(InstrumentKind::Oscilloscope, cx)
                .expect("reopened oscilloscope hosts fresh stub");
            assert!(stub.read(cx).is_running());
            assert_eq!(stub.read(cx).tick_count(), 0);
            assert!(std::ptr::eq(stub.read(cx).theme(), &GRAY));
            stub
        });
        let custom: AnyView = cx.new(|_| EmptyBody).into();
        cx.update(|_, cx| {
            layer.update(cx, |layer, cx| {
                layer.set_content(InstrumentKind::Oscilloscope, custom, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(!reopened_stub.read(cx).is_running());
            assert!(
                layer
                    .read(cx)
                    .frame_stub(InstrumentKind::Oscilloscope, cx)
                    .is_none()
            );
        });

        // B8: stop_stub invalidates queued ticks synchronously; one already-queued callback may
        // execute as a no-op before draining to 0 scheduled animation callbacks.
        cx.update(|window, cx| {
            layer.update(cx, |layer, cx| {
                layer.close(InstrumentKind::Oscilloscope, window, cx);
                layer.close(InstrumentKind::FunctionGenerator, window, cx);
            });
        });
        cx.run_until_parked();
        let _ = cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        assert_eq!(
            cx.update(|window, cx| window.simulate_next_frame(cx)),
            0,
            "B8: closing all frames leaves 0 scheduled animation callbacks"
        );
        assert_eq!(sheet_notifies.get(), 0);
    }

    #[gpui::test]
    fn u5_5_full_shell_animated_instrument_preserves_inv11_theme_and_tab_switches(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open_shell(cx);
        assert_eq!(to_mouse(&h, cx), (0, 0));

        let (
            layer,
            title_bar,
            menu_bar,
            strip,
            toolbar,
            tab_strip,
            status_bar,
            readouts,
            toast_layer,
        ) = cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            (
                ws.instrument_layer().unwrap().clone(),
                ws.title_bar().unwrap().clone(),
                ws.menu_bar().unwrap().clone(),
                ws.instrument_strip().unwrap().clone(),
                ws.toolbar().unwrap().clone(),
                ws.tab_strip().unwrap().clone(),
                ws.status_bar().unwrap().clone(),
                ws.readouts().unwrap().clone(),
                ws.toast_layer().unwrap().clone(),
            )
        });
        let overlay = cx.update(|_, cx| h.canvas.read(cx).overlay().unwrap());
        let sheet_notifies = Rc::new(Cell::new(0u32));
        let sn = sheet_notifies.clone();
        cx.update(|_, cx| {
            let sheet = overlay.read(cx).sheet_entity().clone();
            cx.observe(&sheet, move |_, _| sn.set(sn.get() + 1))
                .detach();
        });

        fn click_selector(cx: &mut VisualTestContext, selector: &str) {
            let center = bounds(cx, selector).center();
            cx.simulate_mouse_down(center, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_up(center, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
        }

        // Open FunctionGenerator via its registry action and Oscilloscope in InstrumentLayer.
        cx.dispatch_action(ToggleInstrument {
            kind: InstrumentKind::FunctionGenerator,
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            layer.update(cx, |layer, cx| {
                layer.open(InstrumentKind::Oscilloscope, window, cx);
            });
        });
        cx.run_until_parked();

        let (fg_stub, scope_stub) = cx.update(|_, cx| {
            let l = layer.read(cx);
            (
                l.frame_stub(InstrumentKind::FunctionGenerator, cx)
                    .expect("FG stub"),
                l.frame_stub(InstrumentKind::Oscilloscope, cx)
                    .expect("Scope stub"),
            )
        });

        #[derive(Clone, Copy)]
        struct FullShellCounts {
            sheet_paints: u64,
            overlay_paints: u64,
            canvas_renders: u64,
            title_bar_renders: u64,
            menu_bar_renders: u64,
            strip_renders: u64,
            toolbar_renders: u64,
            tab_strip_renders: u64,
            status_bar_renders: u64,
            readouts_renders: u64,
            toast_layer_renders: u64,
            fg_paints: u64,
            scope_paints: u64,
        }

        fn assert_sibling_counts_unchanged(
            before: FullShellCounts,
            after: FullShellCounts,
            label: &str,
        ) {
            assert_eq!(
                after.sheet_paints, before.sheet_paints,
                "INV11: SheetView must not repaint ({label})"
            );
            assert_eq!(
                after.overlay_paints, before.overlay_paints,
                "OverlayView must replay from cache ({label})"
            );
            assert_eq!(
                after.canvas_renders, before.canvas_renders,
                "SheetCanvas must replay from cache ({label})"
            );
            assert_eq!(
                after.title_bar_renders, before.title_bar_renders,
                "TitleBar must replay from cache ({label})"
            );
            assert_eq!(
                after.menu_bar_renders, before.menu_bar_renders,
                "MenuBar must replay from cache ({label})"
            );
            assert_eq!(
                after.strip_renders, before.strip_renders,
                "InstrumentStrip must replay from cache ({label})"
            );
            assert_eq!(
                after.toolbar_renders, before.toolbar_renders,
                "Toolbar must replay from cache ({label})"
            );
            assert_eq!(
                after.tab_strip_renders, before.tab_strip_renders,
                "TabStrip must replay from cache ({label})"
            );
            assert_eq!(
                after.status_bar_renders, before.status_bar_renders,
                "StatusBar must replay from cache ({label})"
            );
            assert_eq!(
                after.readouts_renders, before.readouts_renders,
                "Readouts must replay from cache ({label})"
            );
            assert_eq!(
                after.toast_layer_renders, before.toast_layer_renders,
                "ToastLayer must replay from cache ({label})"
            );
        }

        let snapshot = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| FullShellCounts {
                sheet_paints: overlay.read(cx).sheet_paint_count(cx),
                overlay_paints: overlay.read(cx).overlay_paint_count(),
                canvas_renders: h.canvas.read(cx).render_count(),
                title_bar_renders: title_bar.read(cx).render_count(),
                menu_bar_renders: menu_bar.read(cx).render_count(),
                strip_renders: strip.read(cx).render_count(),
                toolbar_renders: toolbar.read(cx).render_count(),
                tab_strip_renders: tab_strip.read(cx).render_count(),
                status_bar_renders: status_bar.read(cx).render_count(),
                readouts_renders: readouts.read(cx).render_count(),
                toast_layer_renders: toast_layer.read(cx).render_count(),
                fg_paints: fg_stub.read(cx).paint_count(),
                scope_paints: scope_stub.read(cx).paint_count(),
            })
        };
        let before = snapshot(cx);

        // Animate 30 frames inside the full shell: SheetView and all sibling cached chrome stay untouched.
        for _ in 0..30 {
            let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
            assert_eq!(ran, 2);
            cx.run_until_parked();
        }
        let after = snapshot(cx);
        assert_sibling_counts_unchanged(before, after, "60 Hz");
        assert_eq!(after.fg_paints, before.fg_paints + 30);
        assert_eq!(after.scope_paints, before.scope_paints + 30);
        assert_eq!(sheet_notifies.get(), 0);

        // Full-shell 30 Hz isolation + UG19 cache boundary check: pause FunctionGenerator and switch
        // Oscilloscope to 30 Hz. All 11 sibling Workspace views outside InstrumentLayer stay
        // untouched (+0), Oscilloscope ticks and paints +15, and paused FunctionGenerator re-renders
        // inside dirty InstrumentLayer (+15 paints, +0 ticks).
        cx.update(|_, cx| {
            fg_stub.update(cx, |s, cx| s.set_running(false, cx));
            scope_stub.update(cx, |s, cx| s.set_rate(InstrumentRate::Hz30, cx));
        });
        cx.run_until_parked();
        let before_30 = snapshot(cx);
        let (fg_ticks_30, scope_ticks_30) = cx.update(|_, cx| {
            (
                fg_stub.read(cx).tick_count(),
                scope_stub.read(cx).tick_count(),
            )
        });
        for step in 0..30 {
            let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
            if step == 0 {
                // One superseded 60 Hz callback per stub may still be queued.
                assert!((1..=3).contains(&ran));
            } else {
                assert_eq!(ran, 1);
            }
            cx.run_until_parked();
        }
        let after_30 = snapshot(cx);
        assert_sibling_counts_unchanged(before_30, after_30, "30 Hz");
        assert_eq!(after_30.fg_paints, before_30.fg_paints + 15);
        assert_eq!(after_30.scope_paints, before_30.scope_paints + 15);
        assert_eq!(sheet_notifies.get(), 0);
        cx.update(|_, cx| {
            assert_eq!(fg_stub.read(cx).tick_count(), fg_ticks_30);
            assert_eq!(scope_stub.read(cx).tick_count(), scope_ticks_30 + 15);
        });
        // Restore both stubs to 60 Hz and drain one refresh so subsequent checks run cleanly at 60 Hz.
        cx.update(|_, cx| {
            fg_stub.update(cx, |s, cx| s.set_running(true, cx));
            scope_stub.update(cx, |s, cx| s.set_rate(InstrumentRate::Hz60, cx));
        });
        cx.run_until_parked();
        let _ = cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();

        // U3.2 runtime theme switch in full shell updates both stubs once and preserves INV11 on animation.
        let (fg_frame_renders, scope_frame_renders, fg_paints, scope_paints) =
            cx.update(|_, cx| {
                let l = layer.read(cx);
                (
                    l.frame_render_count(InstrumentKind::FunctionGenerator, cx)
                        .unwrap(),
                    l.frame_render_count(InstrumentKind::Oscilloscope, cx)
                        .unwrap(),
                    fg_stub.read(cx).paint_count(),
                    scope_stub.read(cx).paint_count(),
                )
            });
        cx.dispatch_action(SetTheme {
            choice: ThemeChoice::Gray,
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let l = layer.read(cx);
            assert!(std::ptr::eq(fg_stub.read(cx).theme(), &GRAY));
            assert!(std::ptr::eq(scope_stub.read(cx).theme(), &GRAY));
            assert_eq!(
                l.frame_render_count(InstrumentKind::FunctionGenerator, cx)
                    .unwrap(),
                fg_frame_renders + 1
            );
            assert_eq!(
                l.frame_render_count(InstrumentKind::Oscilloscope, cx)
                    .unwrap(),
                scope_frame_renders + 1
            );
            assert_eq!(fg_stub.read(cx).paint_count(), fg_paints + 1);
            assert_eq!(scope_stub.read(cx).paint_count(), scope_paints + 1);
        });
        let sheet_paints_gray = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        for _ in 0..10 {
            let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
            assert_eq!(ran, 2);
            cx.run_until_parked();
        }
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            sheet_paints_gray
        );

        // Baselines are captured after each tab switch (permitting the switch's own initial paint);
        // ongoing stub animation causes zero SheetView repaints on either tab.
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| ws.new_document(window, cx));
        });
        cx.run_until_parked();
        let tab1_overlay = cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .canvas()
                .unwrap()
                .read(cx)
                .overlay()
                .unwrap()
        });
        let (tab0_paints, tab1_paints, fg_ticks, scope_ticks) = cx.update(|_, cx| {
            (
                overlay.read(cx).sheet_paint_count(cx),
                tab1_overlay.read(cx).sheet_paint_count(cx),
                fg_stub.read(cx).tick_count(),
                scope_stub.read(cx).tick_count(),
            )
        });
        for _ in 0..10 {
            let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
            assert_eq!(ran, 2);
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            assert_eq!(overlay.read(cx).sheet_paint_count(cx), tab0_paints);
            assert_eq!(tab1_overlay.read(cx).sheet_paint_count(cx), tab1_paints);
            assert_eq!(fg_stub.read(cx).tick_count(), fg_ticks + 10);
            assert_eq!(scope_stub.read(cx).tick_count(), scope_ticks + 10);
        });

        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| ws.activate(0, window, cx));
        });
        cx.run_until_parked();
        let (tab0_after_switch, tab1_after_switch) = cx.update(|_, cx| {
            (
                overlay.read(cx).sheet_paint_count(cx),
                tab1_overlay.read(cx).sheet_paint_count(cx),
            )
        });
        for _ in 0..10 {
            let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
            assert_eq!(ran, 2);
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            assert_eq!(overlay.read(cx).sheet_paint_count(cx), tab0_after_switch);
            assert_eq!(
                tab1_overlay.read(cx).sheet_paint_count(cx),
                tab1_after_switch
            );
            assert_eq!(fg_stub.read(cx).tick_count(), fg_ticks + 20);
            assert_eq!(scope_stub.read(cx).tick_count(), scope_ticks + 20);
        });

        // Close both frames via their close buttons; stop_stub invalidates queued ticks synchronously,
        // and draining one refresh drops scheduled callbacks to 0 before reopening resets cleanly.
        for selector in [
            "instrument-frame-oscilloscope-close",
            "instrument-frame-function_generator-close",
        ] {
            click_selector(cx, selector);
        }
        let _ = cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        assert_eq!(
            cx.update(|window, cx| window.simulate_next_frame(cx)),
            0,
            "closing all frames in full shell drops animation ticks to 0"
        );
        cx.update(|_, cx| assert_eq!(layer.read(cx).open_count(), 0));

        // Reopen FunctionGenerator via its action: starts fresh on active Gray theme with 0 sheet paints.
        let paints_before_reopen = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        cx.dispatch_action(ToggleInstrument {
            kind: InstrumentKind::FunctionGenerator,
        });
        cx.run_until_parked();
        let reopened = cx.update(|_, cx| {
            let stub = layer
                .read(cx)
                .frame_stub(InstrumentKind::FunctionGenerator, cx)
                .expect("reopened FG stub");
            assert!(stub.read(cx).is_running());
            assert_eq!(stub.read(cx).tick_count(), 0);
            assert!(std::ptr::eq(stub.read(cx).theme(), &GRAY));
            stub
        });
        for _ in 0..5 {
            let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
            assert_eq!(ran, 1);
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            assert_eq!(reopened.read(cx).tick_count(), 5);
            assert_eq!(overlay.read(cx).sheet_paint_count(cx), paints_before_reopen);
        });
    }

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
