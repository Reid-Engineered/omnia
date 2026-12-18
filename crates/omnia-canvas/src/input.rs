//! T1.5: pan and zoom input, and the status the canvas publishes.
//!
//! Input mapping (G9, G10, T0.5):
//!
//! - `ScrollDelta::Lines` is a mouse wheel: zoom about the cursor, one notch ([`LINES_PER_NOTCH`]
//!   lines) multiplying the zoom by 2^(1/4) (K4). Merged notches (T0.5 saw -6 lines) zoom by
//!   whole steps; fractional lines from high-resolution wheels zoom by the matching fraction.
//! - `ScrollDelta::Pixels` is a touchpad (or touch) pan: the sheet follows the fingers by
//!   exactly the delta.
//! - `PinchEvent` zooms about the pinch position by `1 + delta` per event. A touchpad gesture
//!   is either a pan or a pinch, never both (G10), so nothing here mixes them.
//! - Middle-drag, and left-drag while Space is held, pan by the pointer movement. The drag
//!   captures the pointer, so it keeps panning when the cursor leaves the sheet.
//! - A gesture that ends `Cancelled` puts the camera back where the gesture started.
//!
//! [`Navigator`] holds this as a pure state machine over a [`Camera`], so it is tested
//! without a window. [`SheetCanvas`] is the entity that owns the camera, renders
//! [`SheetView`] and feeds it events. It is notified only when the camera changes (D7);
//! cursor movement only emits [`CanvasEvent::Status`], which the status bar view observes.

use crate::LayerVisibility;
use crate::camera::Camera;
use crate::camera_anim::{
    CameraAnimation, ViewAnimation, fit_area_camera, fit_rect_camera, fit_sheet_camera,
    viewport_center, zoom_to_selection_camera,
};
use crate::overlay::{GestureEndReason, OverlayView};
use crate::sheet::{PreparedTextCache, SheetDocument, SheetView, grid_level};
use crate::tool::{self, CanvasEdit, CanvasHistoryEvent, CanvasZoomArea};
use gpui::{
    AnyView, App, Bounds, Context, DispatchPhase, Element, ElementId, Entity, EntityId,
    EventEmitter, FocusHandle, Global, GlobalElementId, Hitbox, HitboxBehavior, HitboxId,
    InspectorElementId, IntoElement, KeyDownEvent, KeyUpEvent, LayoutId, ModifiersChangedEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PinchEvent, Pixels,
    Point, Render, ScrollDelta, ScrollEvent, ScrollSource, SharedString, Styled, Subscription,
    TouchPhase, WeakEntity, Window, div, point, prelude::*,
};
use omnia_doc::{Doc, ItemId, Pt, Rect, prefs::WiringPrefs};
use omnia_theme::Theme;
use std::{
    cell::Cell,
    collections::HashMap,
    rc::{Rc, Weak},
};

/// T5.2: maps each live [`SheetCanvas`] entity id to its shared current-document key cell so
/// [`SheetCanvas::subscribe_history`] can check the current document without re-borrowing the
/// canvas at registration or delivery (contract C3).
#[derive(Default)]
struct CanvasDocKeys {
    keys: HashMap<EntityId, Weak<Cell<Option<u64>>>>,
}

impl Global for CanvasDocKeys {}

/// Lines per wheel notch: Windows' default `SPI_GETWHEELSCROLLLINES`, which GPUI multiplies
/// into `ScrollDelta::Lines` (`gpui_windows/src/events.rs`); T0.5 logged ±3 per notch.
pub const LINES_PER_NOTCH: f64 = 3.0;

/// K4: the zoom factor for `notches` wheel notches, 2^(notches / 4). Positive zooms in.
pub fn wheel_factor(notches: f64) -> f64 {
    (notches / 4.0).exp2()
}

/// What the status bar shows (plan section 9).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasStatus {
    /// World point under the pointer, or `None` before the pointer has been over the sheet.
    pub cursor: Option<Pt>,
    /// The grid step currently drawn (K10), in nm.
    pub grid: i32,
    /// Zoom multiplier (1 = 100%).
    pub zoom: f32,
}

impl CanvasStatus {
    pub fn new(camera: &Camera, cursor: Option<Pt>) -> Self {
        Self {
            cursor,
            grid: grid_level(camera.scale()).step_nm,
            zoom: camera.zoom() as f32,
        }
    }
}

/// Events [`SheetCanvas`] emits. Selection arrives with T4.3.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CanvasEvent {
    Status(CanvasStatus),
}

#[derive(Clone, Copy, Debug)]
struct Drag {
    button: MouseButton,
    last: Point<f64>,
}

/// Pan and zoom state machine. Every method returns whether the camera changed.
#[derive(Clone, Debug, Default)]
pub struct Navigator {
    space_held: bool,
    drag: Option<Drag>,
    /// The camera when the current touch gesture started, restored if it is cancelled.
    gesture_start: Option<Camera>,
}

fn to_f64(p: Point<Pixels>) -> Point<f64> {
    point(f64::from(p.x), f64::from(p.y))
}

fn zoom_about(camera: &mut Camera, anchor: Point<f64>, factor: f64) -> bool {
    let before = camera.zoom();
    camera.zoom_about(anchor, factor);
    camera.zoom() != before
}

impl Navigator {
    pub fn space_held(&self) -> bool {
        self.space_held
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Whether a touch pan or pinch gesture is under way (mcp-plan.md 11.6.2).
    pub fn is_touch_gesturing(&self) -> bool {
        self.gesture_start.is_some()
    }

    /// Space down or up. Releasing Space does not end a drag already under way.
    pub fn set_space(&mut self, held: bool) {
        self.space_held = held;
    }

    fn gesture_phase(&mut self, camera: &mut Camera, phase: TouchPhase) -> Option<bool> {
        match phase {
            TouchPhase::Started => {
                self.gesture_start = Some(camera.clone());
                None
            }
            TouchPhase::Moved => None,
            TouchPhase::Ended => {
                self.gesture_start = None;
                None
            }
            TouchPhase::Cancelled => {
                let changed = match self.gesture_start.take() {
                    Some(start) => {
                        let changed = start.zoom() != camera.zoom()
                            || start.world_to_screen(Pt::ZERO) != camera.world_to_screen(Pt::ZERO);
                        *camera = start;
                        changed
                    }
                    None => false,
                };
                Some(changed)
            }
        }
    }

    pub fn scroll(&mut self, camera: &mut Camera, event: &ScrollEvent) -> bool {
        match event.delta {
            ScrollDelta::Lines(lines) => {
                let notches = f64::from(lines.y) / LINES_PER_NOTCH;
                notches != 0.0 && zoom_about(camera, to_f64(event.position), wheel_factor(notches))
            }
            ScrollDelta::Pixels(delta) => {
                if let Some(changed) = self.gesture_phase(camera, event.touch_phase) {
                    return changed;
                }
                let delta = to_f64(delta);
                if delta.x == 0.0 && delta.y == 0.0 || !delta.x.is_finite() || !delta.y.is_finite()
                {
                    return false;
                }
                camera.pan_by(delta);
                true
            }
        }
    }

    pub fn pinch(&mut self, camera: &mut Camera, event: &PinchEvent) -> bool {
        if let Some(changed) = self.gesture_phase(camera, event.phase) {
            return changed;
        }
        let factor = 1.0 + f64::from(event.delta);
        factor != 1.0 && zoom_about(camera, to_f64(event.position), factor)
    }

    /// Starts a pan for a middle press, or a left press while Space is held. Returns
    /// whether a pan started; the camera does not move until the pointer does.
    pub fn mouse_down(&mut self, event: &MouseDownEvent) -> bool {
        let pans = match event.button {
            MouseButton::Middle => true,
            MouseButton::Left => self.space_held,
            _ => false,
        };
        if !pans || self.drag.is_some() {
            return false;
        }
        self.drag = Some(Drag {
            button: event.button,
            last: to_f64(event.position),
        });
        true
    }

    pub fn mouse_move(&mut self, camera: &mut Camera, event: &MouseMoveEvent) -> bool {
        let Some(drag) = &mut self.drag else {
            return false;
        };
        if event.pressed_button.is_none() {
            // The release was not delivered to us; stop rather than pan with no button held.
            self.drag = None;
            return false;
        }
        let position = to_f64(event.position);
        let delta = point(position.x - drag.last.x, position.y - drag.last.y);
        drag.last = position;
        if delta.x == 0.0 && delta.y == 0.0 {
            return false;
        }
        camera.pan_by(delta);
        true
    }

    /// Ends the pan if `button` started it. Returns whether a pan ended.
    pub fn mouse_up(&mut self, event: &MouseUpEvent) -> bool {
        if self.drag.is_some_and(|drag| drag.button == event.button) {
            self.drag = None;
            true
        } else {
            false
        }
    }
}

/// The sheet canvas entity: camera, input, and the [`SheetView`] element. Embed it with
/// `.cached(..)` (D7, G6) so status-only updates never repaint the sheet.
pub struct SheetCanvas {
    camera: Camera,
    theme: &'static Theme,
    doc: Option<Entity<Doc>>,
    /// T5.2: current `doc`'s key, shared with `subscribe_history` to avoid re-borrowing `Self`.
    current_doc_key: Rc<Cell<Option<u64>>>,
    sheet_doc: Option<SheetDocument>,
    nav: Navigator,
    nav_capture: Option<HitboxId>,
    /// T6.2: Space press was consumed to flip the wire corner; suppress key-repeat from arming
    /// Space-pan until Space is released (WK3).
    space_consumed_by_wire: bool,
    /// T5.2: the gesture owner. Tool, cancel, undo and redo go to it (`set_overlay`).
    overlay: Option<Entity<OverlayView>>,
    overlay_subscriptions: Vec<Subscription>,
    mount_overlay: bool,
    mounted_focus: Option<FocusHandle>,
    /// T5.3: shell-supplied placement provider (`parts-plan.md` section 14), forwarded to the
    /// attached gesture owner regardless of `set_place_provider`/`set_overlay` call order.
    place_provider: Option<tool::PlaceProvider>,
    /// T5.3: shell-supplied designator-prefix lookup (`parts-plan.md` section 14), forwarded to
    /// the attached gesture owner regardless of `set_place_prefix_provider`/`set_overlay` order.
    place_prefix_provider: Option<tool::PlacePrefixProvider>,
    /// W2.3: user wiring preferences (`WD12`, `ui-plan.md` §14), forwarded to any attached or
    /// future overlay without notifying `SheetView`.
    wiring_prefs: WiringPrefs,
    /// Tracks whether `set_wiring_prefs` was called on this canvas so attaching an overlay that
    /// already carries custom prefs (`OverlayView::with_prefs`) adopts those prefs instead of
    /// clobbering them with defaults.
    has_wiring_prefs: bool,
    /// K9 user preference: draw full symbol sprites even when small on 500+ part sheets.
    always_draw_sprites: bool,
    /// Tracks whether `set_always_draw_sprites` was called before an overlay attached.
    has_always_draw_sprites: bool,
    /// WK11 user preference: draw visual hops at wire crossings.
    wire_hops: bool,
    /// Tracks whether `set_wire_hops` was called before an overlay attached.
    has_wire_hops: bool,
    /// D5 / T8.2 render-only layer flags, forwarded to any attached or future overlay.
    layers: LayerVisibility,
    /// Tracks whether `set_layer_visibility` was called before an overlay attached.
    has_layers: bool,
    /// W2.3: latest status notice forwarded from the active overlay under C2 (`WD11`, `UD11`).
    last_notice: Option<SharedString>,
    focus: FocusHandle,
    /// Last pointer position over the sheet, window logical px.
    pointer: Option<Point<f64>>,
    status: CanvasStatus,
    viewport: Bounds<Pixels>,
    anim: Option<ViewAnimation>,
    /// True when `window.on_next_frame` already stepped `anim` for this frame so `render`
    /// reuses that camera sample rather than sampling `anim` twice per frame.
    anim_stepped_this_frame: bool,
    renders: u64,
}

impl EventEmitter<CanvasEvent> for SheetCanvas {}

impl SheetCanvas {
    /// The camera's viewport is replaced by the element's bounds at prepaint and on every
    /// event.
    pub fn new(camera: Camera, theme: &'static Theme, cx: &mut Context<Self>) -> Self {
        let current_doc_key = Rc::new(Cell::new(None));
        let id = cx.entity_id();
        cx.default_global::<CanvasDocKeys>()
            .keys
            .insert(id, Rc::downgrade(&current_doc_key));
        cx.on_release(move |_, cx| {
            if cx.has_global::<CanvasDocKeys>() {
                cx.global_mut::<CanvasDocKeys>().keys.remove(&id);
            }
        })
        .detach();
        Self {
            status: CanvasStatus::new(&camera, None),
            camera,
            theme,
            doc: None,
            current_doc_key,
            sheet_doc: None,
            nav: Navigator::default(),
            nav_capture: None,
            space_consumed_by_wire: false,
            overlay: None,
            overlay_subscriptions: Vec::new(),
            mount_overlay: false,
            mounted_focus: None,
            place_provider: None,
            place_prefix_provider: None,
            wiring_prefs: WiringPrefs::default(),
            has_wiring_prefs: false,
            always_draw_sprites: false,
            has_always_draw_sprites: false,
            wire_hops: false,
            has_wire_hops: false,
            layers: LayerVisibility::ALL,
            has_layers: false,
            last_notice: None,
            focus: cx.focus_handle(),
            pointer: None,
            viewport: Bounds::default(),
            anim: None,
            anim_stepped_this_frame: false,
            renders: 0,
        }
    }

    pub(crate) fn current_doc_key_for(
        canvas_id: EntityId,
        cx: &App,
    ) -> Option<Weak<Cell<Option<u64>>>> {
        cx.try_global::<CanvasDocKeys>()
            .and_then(|reg| reg.keys.get(&canvas_id).cloned())
    }

    /// Attaches a document entity to this canvas for rendering and `fit_sheet` (T4.5).
    pub fn with_doc(mut self, doc: Entity<Doc>) -> Self {
        self.current_doc_key.set(Some(tool::doc_key(&doc)));
        self.sheet_doc = Some(SheetDocument::new(doc.clone()));
        self.doc = Some(doc);
        self
    }

    pub fn doc(&self) -> Option<&Entity<Doc>> {
        self.doc.as_ref()
    }

    /// Replaces or clears the attached document, cancelling any active view animation.
    /// T5.2: the gesture owner follows in the same call (it switches to the new document,
    /// dropping every gesture, or is detached when the document is cleared).
    pub fn set_doc(&mut self, doc: Option<Entity<Doc>>, cx: &mut Context<Self>) {
        self.set_doc_inner(doc, None, cx);
    }

    /// Replaces the attached document using a background-prepared [`PreparedTextCache`] so the
    /// first paint of the canvas avoids recomputing part-label placements on the UI thread
    /// (`UB10`, `B5`, `D8`).
    pub fn set_doc_prepared(
        &mut self,
        doc: Entity<Doc>,
        prepared: PreparedTextCache,
        cx: &mut Context<Self>,
    ) {
        self.set_doc_inner(Some(doc), Some(prepared), cx);
    }

    fn set_doc_inner(
        &mut self,
        doc: Option<Entity<Doc>>,
        prepared: Option<PreparedTextCache>,
        cx: &mut Context<Self>,
    ) {
        self.anim = None;
        self.last_notice = None;
        self.current_doc_key.set(doc.as_ref().map(tool::doc_key));
        self.sheet_doc = doc.as_ref().map(|d| match prepared {
            Some(prepared) => SheetDocument::with_prepared_text(d.clone(), prepared, cx),
            None => SheetDocument::new(d.clone()),
        });
        self.doc = doc;
        self.sync_overlay_doc(cx);
        cx.notify();
    }

    /// Returns `true` when the canvas's painted [`SheetDocument`] already has its text cache
    /// synced to the mounted document's lineage and revision (`UB10`).
    pub fn text_cache_synced(&self, cx: &App) -> bool {
        self.sheet_doc
            .as_ref()
            .is_some_and(|sheet_doc| sheet_doc.is_text_synced(cx))
    }

    pub fn camera(&self) -> &Camera {
        &self.camera
    }

    pub fn viewport(&self) -> Bounds<Pixels> {
        self.viewport
    }

    pub fn status(&self) -> CanvasStatus {
        self.status
    }

    pub fn navigator(&self) -> &Navigator {
        &self.nav
    }

    /// The sheet's focus: keys resolve in the `Sheet` context only while it holds focus (UD3).
    pub fn focus_handle(&self) -> &FocusHandle {
        self.mounted_focus.as_ref().unwrap_or(&self.focus)
    }

    /// Mounts the attached gesture owner for overlay input/rendering and shares its hitbox
    /// with navigation (D7, U5.1). Call before focusing the canvas for the first time, and mount
    /// [`Self::static_sheet_view`] as a `.cached()` sibling directly below `SheetCanvas.cached()`
    /// so GPUI's cache-miss `window.refreshing` never repaints the static sheet on overlay updates.
    pub fn mount_overlay(&mut self, cx: &mut Context<Self>) {
        if !self.mount_overlay {
            self.mount_overlay = true;
            self.sync_overlay_mount(cx);
        }
    }

    /// The static schematic sheet view owned by the mounted gesture owner when
    /// [`Self::mount_overlay`] is active (D7, INV11). Mount this as a sibling `.cached()` view
    /// directly below `SheetCanvas.cached()` rather than nesting `.cached()` views.
    pub fn static_sheet_view(&self, cx: &App) -> Option<AnyView> {
        self.mount_overlay
            .then(|| self.gesture_owner(cx))
            .flatten()
            .map(|overlay| overlay.read(cx).sheet_entity().clone().into())
    }

    fn sync_overlay_mount(&mut self, cx: &mut Context<Self>) {
        if !self.mount_overlay {
            return;
        }
        let canvas = cx.weak_entity();
        let camera = self.camera.clone();
        self.mounted_focus = self.overlay.as_ref().map(|overlay| {
            overlay.update(cx, |overlay, cx| {
                overlay.set_navigation(Some(canvas.clone()), cx);
                overlay.set_external_sheet(true, cx);
                overlay.set_camera(camera.clone(), cx);
                overlay.focus_handle().clone()
            })
        });
        cx.notify();
    }

    fn sync_mounted_camera(&self, cx: &mut Context<Self>) {
        if self.mount_overlay
            && let Some(overlay) = self.gesture_owner(cx)
        {
            let camera = self.camera.clone();
            overlay.update(cx, |overlay, cx| overlay.set_camera(camera, cx));
        }
    }

    /// Ends pointer input before switching tabs, preserving the tab's tool and selection.
    pub fn end_pointer_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.nav.set_space(false);
        self.space_consumed_by_wire = false;
        self.nav.drag = None;
        self.nav.gesture_start = None;
        if let Some(hitbox) = self.nav_capture.take()
            && window.captured_hitbox() == Some(hitbox)
        {
            window.release_pointer();
        }
        if let Some(overlay) = self.gesture_owner(cx) {
            overlay.update(cx, |overlay, cx| overlay.end_pointer_input(window, cx));
        }
    }

    /// T5.2: attaches the gesture owner, an [`OverlayView`]. Attaching aligns the documents
    /// in the same call: the overlay switches to this canvas's document (dropping its
    /// gestures), or a canvas with none adopts the overlay's. Tool, cancel, undo and redo go to
    /// the owner, and its history after every effective edit (a gesture's commit included) is
    /// re-emitted here for the shell (UD6, C2), only while both show one document.
    pub fn set_overlay(&mut self, overlay: Option<Entity<OverlayView>>, cx: &mut Context<Self>) {
        self.overlay_subscriptions.clear();
        self.last_notice = None;
        // T5.2: an outgoing owner keeps no gesture that could still commit (C4).
        if let Some(old) = self.overlay.take()
            && overlay.as_ref() != Some(&old)
        {
            old.update(cx, |o, cx| {
                o.end_gesture(GestureEndReason::Detach, None, Some(cx));
                o.set_navigation(None, cx);
                o.set_external_sheet(false, cx);
            });
        }
        if let Some(overlay) = &overlay {
            if self.doc.is_none() {
                let doc = overlay.read(cx).doc().clone();
                self.current_doc_key.set(Some(tool::doc_key(&doc)));
                self.sheet_doc = Some(SheetDocument::new(doc.clone()));
                self.doc = Some(doc);
                cx.notify();
            }
            // T5.2: an incoming owner starts clean with no live gesture or capture (C4).
            overlay.update(cx, |o, cx| {
                o.end_gesture(GestureEndReason::Attach, None, Some(cx));
            });
            self.overlay_subscriptions.push(cx.subscribe(
                overlay,
                |this, overlay, event: &CanvasHistoryEvent, cx| {
                    if this.accepts(event.0.doc, &overlay, cx) {
                        cx.emit(CanvasHistoryEvent(event.0));
                    }
                },
            ));
            self.overlay_subscriptions.push(cx.subscribe(
                overlay,
                |this, overlay, edit: &CanvasEdit, cx| {
                    if this.accepts(edit.doc, &overlay, cx) {
                        this.last_notice = None;
                        this.repaint_if_visible(edit.dirty, cx);
                    }
                },
            ));
            self.overlay_subscriptions.push(cx.subscribe(
                overlay,
                |this, overlay, notice: &tool::CanvasNotice, cx| {
                    if this.accepts(notice.doc, &overlay, cx) {
                        this.last_notice = Some(notice.message.clone());
                        cx.emit(notice.clone());
                    }
                },
            ));
            self.overlay_subscriptions.push(cx.subscribe(
                overlay,
                |this, overlay, cleared: &tool::CanvasNoticeCleared, cx| {
                    if this.accepts(cleared.doc, &overlay, cx) {
                        this.last_notice = None;
                    }
                },
            ));
            self.overlay_subscriptions.push(cx.subscribe(
                overlay,
                |this, overlay, zoom: &CanvasZoomArea, cx| match *zoom {
                    CanvasZoomArea::Cancel { doc } => {
                        if this.accepts(doc, &overlay, cx) {
                            this.cancel_animation();
                        }
                    }
                    CanvasZoomArea::Fit { doc, area } => {
                        if this.accepts(doc, &overlay, cx) {
                            this.fit_area(area, cx);
                        }
                    }
                },
            ));
        }
        self.overlay = overlay;
        self.sync_overlay_doc(cx);
        self.sync_overlay_mount(cx);
        if let Some(overlay) = self.overlay.clone() {
            let prefs = self.wiring_prefs;
            let push_prefs = self.has_wiring_prefs;
            let always_draw_sprites = self.always_draw_sprites;
            let push_always_draw_sprites = self.has_always_draw_sprites;
            let wire_hops = self.wire_hops;
            let push_wire_hops = self.has_wire_hops;
            let layers = self.layers;
            let push_layers = self.has_layers;
            let provider = self.place_provider.clone();
            let prefix_provider = self.place_prefix_provider.clone();
            let (adopted_wiring, adopted_sprites, adopted_hops, adopted_layers) =
                overlay.update(cx, |o, cx| {
                    if push_prefs {
                        o.apply_prefs(&prefs, cx);
                    }
                    if push_always_draw_sprites {
                        o.set_always_draw_sprites(always_draw_sprites, cx);
                    }
                    if push_wire_hops {
                        o.set_wire_hops(wire_hops, cx);
                    }
                    if push_layers {
                        o.set_layer_visibility(layers, cx);
                    }
                    if provider.is_some() {
                        o.set_place_provider(provider);
                    }
                    if prefix_provider.is_some() {
                        o.set_place_prefix_provider(prefix_provider);
                    }
                    (
                        o.wiring_prefs(),
                        o.always_draw_sprites(),
                        o.wire_hops(),
                        o.layer_visibility(),
                    )
                });
            if !push_prefs {
                self.wiring_prefs = adopted_wiring;
            }
            if !push_always_draw_sprites {
                self.always_draw_sprites = adopted_sprites;
            }
            if !push_wire_hops {
                self.wire_hops = adopted_hops;
            }
            if !push_layers {
                self.layers = adopted_layers;
            }
        }
    }

    /// Current user wiring preferences stored on the canvas (`WD12`, `ui-plan.md` §14).
    pub fn wiring_prefs(&self) -> WiringPrefs {
        self.wiring_prefs
    }

    /// Updates user wiring preferences (`WD12`, `ui-plan.md` §14), forwarding to any attached or
    /// future overlay without notifying `SheetView` (`INV11`). Mid-drag live gestures retain their
    /// captured preferences until completion (`WINV5`).
    pub fn set_wiring_prefs(&mut self, prefs: WiringPrefs, cx: &mut Context<Self>) {
        self.wiring_prefs = prefs;
        self.has_wiring_prefs = true;
        if let Some(overlay) = self.overlay.clone() {
            overlay.update(cx, |o, cx| o.apply_prefs(&prefs, cx));
        }
    }

    /// Whether far-zoom symbols bypass K9 LOD quad replacement to always draw sprites.
    pub fn always_draw_sprites(&self) -> bool {
        self.always_draw_sprites
    }

    /// Updates whether far-zoom symbols always draw sprites instead of K9 LOD quads, forwarding
    /// to any attached or future overlay and notifying the sheet only when changed (`INV11`,
    /// `UB3`).
    pub fn set_always_draw_sprites(&mut self, always: bool, cx: &mut Context<Self>) {
        self.has_always_draw_sprites = true;
        if self.always_draw_sprites == always {
            return;
        }
        self.always_draw_sprites = always;
        if let Some(overlay) = self.overlay.clone() {
            overlay.update(cx, |o, cx| o.set_always_draw_sprites(always, cx));
        } else if !self.mount_overlay {
            cx.notify();
        }
    }

    /// Whether visual wire hops at crossings are enabled (`WK11`).
    pub fn wire_hops(&self) -> bool {
        self.wire_hops
    }

    /// Updates the visual wire-hop preference (`WK11`), forwarding to any attached or future
    /// overlay and notifying the sheet only when changed (`INV11`, `UB3`).
    pub fn set_wire_hops(&mut self, hops: bool, cx: &mut Context<Self>) {
        self.has_wire_hops = true;
        if self.wire_hops == hops {
            return;
        }
        self.wire_hops = hops;
        if let Some(overlay) = self.overlay.clone() {
            overlay.update(cx, |o, cx| o.set_wire_hops(hops, cx));
        } else if !self.mount_overlay {
            cx.notify();
        }
    }

    /// Render-only layer flags (canvas-plan D5, T8.2; every flag on by default).
    pub fn layer_visibility(&self) -> LayerVisibility {
        self.layers
    }

    /// Updates the render-only layer flags (canvas-plan D5, T8.2; ui-plan UD22), forwarding to
    /// any attached or future overlay the way `set_wire_hops` does. A change paints the shown
    /// sheet once and never changes the document or its revision (INV11); an unchanged value
    /// does nothing.
    pub fn set_layer_visibility(&mut self, layers: LayerVisibility, cx: &mut Context<Self>) {
        self.has_layers = true;
        if self.layers == layers {
            return;
        }
        self.layers = layers;
        if let Some(overlay) = self.overlay.clone() {
            overlay.update(cx, |o, cx| o.set_layer_visibility(layers, cx));
        } else if !self.mount_overlay {
            cx.notify();
        }
    }

    /// Latest status notice forwarded from the active overlay under C2 (`WD11`, `UD11`).
    pub fn last_notice(&self) -> Option<&str> {
        self.last_notice.as_deref()
    }

    /// T5.3: installs or clears the shell-supplied placement provider (`parts-plan.md` section 14).
    ///
    /// When `Tool::Place(symbol)` commits, the provider builds the [`omnia_doc::Command`] for the
    /// symbol, anchor-pin-snapped point, orientation, and designator. When `None` is installed,
    /// placement defaults to [`omnia_symbols::SymbolLibrary::place_command`]. Stored on
    /// `SheetCanvas` and forwarded to any attached or future overlay regardless of document state
    /// so call order with [`Self::set_overlay`] and [`Self::set_doc`] never matters.
    pub fn set_place_provider(
        &mut self,
        provider: Option<tool::PlaceProvider>,
        cx: &mut Context<Self>,
    ) {
        self.place_provider = provider.clone();
        if let Some(overlay) = self.overlay.clone() {
            overlay.update(cx, |o, _| o.set_place_provider(provider));
        }
    }

    /// T5.3: installs or clears the shell-supplied designator-prefix lookup
    /// (`parts-plan.md` section 14), forwarded like [`Self::set_place_provider`].
    pub fn set_place_prefix_provider(
        &mut self,
        provider: Option<tool::PlacePrefixProvider>,
        cx: &mut Context<Self>,
    ) {
        self.place_prefix_provider = provider.clone();
        if let Some(overlay) = self.overlay.clone() {
            overlay.update(cx, |o, _| o.set_place_prefix_provider(provider));
        }
    }

    /// Keeps the attached overlay on this canvas's document (`set_doc`, `set_overlay`).
    fn sync_overlay_doc(&mut self, cx: &mut Context<Self>) {
        let Some(overlay) = self.overlay.clone() else {
            return;
        };
        match self.doc.clone() {
            Some(doc) => {
                if overlay.read(cx).doc() != &doc {
                    overlay.update(cx, |o, cx| o.set_document(doc, cx));
                }
                if let Some(sheet_doc) = self.sheet_doc.clone() {
                    overlay.update(cx, |o, cx| o.share_sheet_document(sheet_doc, cx));
                }
            }
            None => {
                self.overlay_subscriptions.clear();
                self.overlay = None;
                self.mounted_focus = None;
                overlay.update(cx, |o, cx| {
                    o.end_gesture(GestureEndReason::Detach, None, Some(cx));
                    o.set_navigation(None, cx);
                    o.set_external_sheet(false, cx);
                });
            }
        }
    }

    /// An event from the owner is delivered only if it came from the document this canvas
    /// shows now, through an owner still attached and showing it.
    fn accepts(&self, source_doc: u64, overlay: &Entity<OverlayView>, cx: &App) -> bool {
        self.doc.as_ref().map(tool::doc_key) == Some(source_doc)
            && self.overlay.as_ref() == Some(overlay)
            && self.shows_doc_of(overlay, cx)
    }

    fn shows_doc_of(&self, overlay: &Entity<OverlayView>, cx: &App) -> bool {
        self.doc.as_ref() == Some(overlay.read(cx).doc())
    }

    /// The attached overlay, only while it shows this canvas's document: tool calls and
    /// edits are never delegated to an owner of another document.
    pub(crate) fn gesture_owner(&self, cx: &App) -> Option<Entity<OverlayView>> {
        self.overlay
            .clone()
            .filter(|overlay| self.shows_doc_of(overlay, cx))
    }

    /// Whether a pan drag (middle button or Space+left) or a touch pan or pinch is under way
    /// (mcp-plan.md 11.6.2 `CanvasNavigation`). A camera ease-out animation (K13) is not one.
    pub fn is_navigating(&self) -> bool {
        self.nav.is_dragging() || self.nav.is_touch_gesturing()
    }

    /// Whether a person's gesture is in progress on this canvas or its gesture owner (INV5,
    /// AINV13, EINV11; mcp-plan.md 11.6.2).
    pub fn has_active_gesture(&self, cx: &App) -> bool {
        self.is_navigating()
            || self
                .gesture_owner(cx)
                .is_some_and(|overlay| overlay.read(cx).has_active_gesture())
    }

    /// The attached gesture owner, if any.
    pub fn overlay(&self) -> Option<Entity<OverlayView>> {
        self.overlay.clone()
    }

    /// Whether an inline net-label text editor is currently active in the gesture owner (`T7.2`).
    pub fn is_editing_label(&self, cx: &App) -> bool {
        self.gesture_owner(cx)
            .is_some_and(|overlay| overlay.read(cx).is_editing_label())
    }

    /// D7: an edit repaints the sheet only when its dirty rectangle meets the viewport.
    pub(crate) fn repaint_if_visible(&mut self, dirty: Option<Rect>, cx: &mut Context<Self>) {
        if dirty.is_some_and(|dirty| dirty.intersects(self.camera.visible())) {
            cx.notify();
        }
    }

    pub fn is_animating(&self) -> bool {
        self.anim.is_some()
    }

    /// Cancels any active view animation immediately from the current camera position (K13).
    pub fn cancel_animation(&mut self) -> bool {
        self.anim_stepped_this_frame = false;
        self.anim.take().is_some()
    }

    /// How many times this view has rendered (tests check D7 with it).
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    fn emit_status_if_changed(&mut self, cx: &mut Context<Self>) {
        let cursor = self.pointer.map(|p| self.camera.screen_to_world(p));
        let status = CanvasStatus::new(&self.camera, cursor);
        if status != self.status {
            self.status = status;
            cx.emit(CanvasEvent::Status(status));
        }
    }

    /// Starts a 150 ms ease-out view animation (K13) from the current camera to `target`.
    pub fn animate_to(&mut self, target: Camera, cx: &mut Context<Self>) {
        let anim = CameraAnimation::new(self.camera.clone(), target, self.viewport);
        if anim.is_noop() {
            self.anim = None;
            return;
        }
        self.anim = Some(ViewAnimation::start(anim, cx));
        self.anim_stepped_this_frame = false;
        cx.notify();
    }

    /// Animates the camera to fit `rect` in the current viewport with default margins.
    pub fn fit_rect(&mut self, rect: Rect, cx: &mut Context<Self>) {
        self.animate_to(fit_rect_camera(rect, self.viewport), cx);
    }

    /// Animates the camera to fit `rect` edge-to-edge in the current viewport (K13, T5.6).
    pub fn fit_area(&mut self, rect: Rect, cx: &mut Context<Self>) {
        self.animate_to(fit_area_camera(rect, self.viewport), cx);
    }

    /// Selects every live item on the active document through the attached gesture owner
    /// (`ui-plan.md` section 14, T4.3 follow-up; never notifies `SheetView`, INV11).
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        if let Some(overlay) = self.gesture_owner(cx) {
            overlay.update(cx, |o, cx| o.select_all(cx));
        }
    }

    /// Returns `true` when the in-app clipboard holds a non-empty [`omnia_doc::Clip`] (T7.1).
    pub fn has_clip(cx: &App) -> bool {
        tool::paste::has_clip(cx)
    }

    /// Copies the active selection to the in-app clipboard through the gesture owner
    /// (`ui-plan.md` section 14, `D2`, `UD3`, `INV11`).
    pub fn copy(&self, cx: &mut Context<Self>) {
        if let Some(overlay) = self.gesture_owner(cx) {
            overlay.update(cx, |o, cx| {
                o.copy(cx);
            });
        }
    }

    /// Cuts the active selection to the in-app clipboard through the gesture owner (`ui-plan.md`
    /// section 14, `WD10`, `W3.5` handoff, `UD3`).
    pub fn cut(&mut self, cx: &mut Context<Self>) {
        if let Some(overlay) = self.gesture_owner(cx) {
            overlay.update(cx, |o, cx| {
                o.cut(cx);
            });
        }
    }

    /// Enters interactive ghost placement for the clipboard content through the gesture owner
    /// (`ui-plan.md` section 14, `D2`, `UD3`, `INV11`).
    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(overlay) = self.gesture_owner(cx) {
            overlay.update(cx, |o, cx| {
                o.paste(window, cx);
            });
        }
    }

    /// Animates the camera to fit all items in `doc` (or origin at 100% if empty).
    pub fn fit_doc(&mut self, doc: &Doc, cx: &mut Context<Self>) {
        self.animate_to(fit_sheet_camera(Some(doc), self.viewport), cx);
    }

    /// Animates the camera to fit the attached document (or origin at 100% if none/empty).
    pub fn fit_sheet(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let target = fit_sheet_camera(self.doc.as_ref().map(|d| d.read(cx)), self.viewport);
        self.animate_to(target, cx);
    }

    /// Animates the camera to fit `selection` in `doc`. Returns `false` if nothing live is selected.
    pub fn zoom_to_selection_in(
        &mut self,
        doc: &Doc,
        selection: &[ItemId],
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = zoom_to_selection_camera(doc, selection, self.viewport) else {
            return false;
        };
        self.animate_to(target, cx);
        true
    }

    /// Animates the camera to fit the current selection when selection is available on the canvas.
    pub fn zoom_to_selection(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// Animates a K4 zoom of `steps` notches about the viewport centre (`ui-plan.md` section 14).
    pub fn zoom_step(&mut self, steps: i32, _window: &mut Window, cx: &mut Context<Self>) {
        if steps == 0 {
            return;
        }
        let mut target = self
            .anim
            .as_ref()
            .map_or_else(|| self.camera.clone(), |a| a.target().clone());
        target.set_viewport(self.viewport);
        target.zoom_about(
            viewport_center(self.viewport),
            wheel_factor(f64::from(steps)),
        );
        self.animate_to(target, cx);
    }

    /// Runs one input step: notifies (repaints the sheet) only if the camera changed, and
    /// emits a status only if the status changed.
    fn step<R>(
        &mut self,
        viewport: Bounds<Pixels>,
        pointer: Option<Point<f64>>,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Navigator, &mut Camera, &mut Option<ViewAnimation>) -> (bool, R),
    ) -> R {
        self.viewport = viewport;
        self.camera.set_viewport(viewport);
        if pointer.is_some() {
            self.pointer = pointer;
        }
        let (changed, result) = f(&mut self.nav, &mut self.camera, &mut self.anim);
        if changed {
            self.sync_mounted_camera(cx);
            cx.notify();
        }
        self.emit_status_if_changed(cx);
        result
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        viewport: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.step(
            viewport,
            Some(to_f64(event.position)),
            cx,
            |nav, _, anim| {
                let started = nav.mouse_down(event);
                if started {
                    *anim = None;
                }
                (false, started)
            },
        )
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        viewport: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.step(
            viewport,
            Some(to_f64(event.position)),
            cx,
            |nav, camera, anim| {
                let panned = nav.mouse_move(camera, event);
                if panned {
                    *anim = None;
                }
                (panned, ())
            },
        )
    }

    /// Ending a pan moves nothing, so it neither notifies nor emits.
    fn on_mouse_up(&mut self, event: &MouseUpEvent) -> bool {
        self.nav.mouse_up(event)
    }

    fn owns_pan_capture(&self, window: &Window) -> bool {
        self.nav_capture
            .is_some_and(|id| window.captured_hitbox() == Some(id))
    }

    fn clear_pan(&mut self) {
        self.nav.drag = None;
        self.nav_capture = None;
    }

    fn on_scroll(&mut self, event: &ScrollEvent, viewport: Bounds<Pixels>, cx: &mut Context<Self>) {
        // A touch pan reports where it started, not the pointer (G9).
        let pointer = (event.source == ScrollSource::Pointer).then(|| to_f64(event.position));
        self.step(viewport, pointer, cx, |nav, camera, anim| {
            match event.delta {
                ScrollDelta::Lines(lines) if lines.y != 0.0 => *anim = None,
                ScrollDelta::Pixels(delta) => {
                    let d = to_f64(delta);
                    if event.touch_phase == TouchPhase::Started
                        || (d.x.is_finite() && d.y.is_finite() && (d.x != 0.0 || d.y != 0.0))
                    {
                        *anim = None;
                    }
                }
                _ => {}
            }
            (nav.scroll(camera, event), ())
        })
    }

    fn on_pinch(&mut self, event: &PinchEvent, viewport: Bounds<Pixels>, cx: &mut Context<Self>) {
        self.step(
            viewport,
            Some(to_f64(event.position)),
            cx,
            |nav, camera, anim| {
                if event.phase == TouchPhase::Started
                    || (event.phase != TouchPhase::Cancelled
                        && event.phase != TouchPhase::Ended
                        && event.delta != 0.0)
                {
                    *anim = None;
                }
                (nav.pinch(camera, event), ())
            },
        )
    }
}

impl Render for SheetCanvas {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let stepped = std::mem::take(&mut self.anim_stepped_this_frame);
        if !stepped && let Some(anim) = &self.anim {
            let (next_cam, finished) = anim.step(self.viewport, cx);
            self.camera = next_cam;
            self.sync_mounted_camera(cx);
            self.emit_status_if_changed(cx);
            if finished {
                self.anim = None;
            }
        }
        if self.anim.is_some() {
            window.request_animation_frame();
            if self.mount_overlay {
                let canvas = cx.entity().downgrade();
                window.on_next_frame(move |_, cx| {
                    let _ = canvas.update(cx, |canvas, cx| {
                        if let Some(anim) = &canvas.anim {
                            let (next_cam, finished) = anim.step(canvas.viewport, cx);
                            canvas.camera = next_cam;
                            canvas.sync_mounted_camera(cx);
                            canvas.emit_status_if_changed(cx);
                            if finished {
                                canvas.anim = None;
                            }
                            canvas.anim_stepped_this_frame = true;
                        }
                    });
                });
            }
        }
        let mounted = self.mount_overlay.then(|| self.gesture_owner(cx)).flatten();
        let root = if mounted.is_some() {
            div()
        } else {
            tool::sheet_key_context(div(), cx)
                .track_focus(&self.focus)
                .on_modifiers_changed(cx.listener(
                    |this, event: &ModifiersChangedEvent, window, cx| {
                        if let Some(overlay) = this.gesture_owner(cx) {
                            overlay.update(cx, |o, cx| o.on_modifiers_changed(event, window, cx));
                        }
                    },
                ))
        };
        let root = root
            .size_full()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "space" {
                    if this.is_editing_label(cx) {
                        return;
                    }
                    if this.space_consumed_by_wire {
                        cx.stop_propagation();
                        return;
                    }
                    if !event.is_held
                        && !event.keystroke.modifiers.modified()
                        && this.gesture_owner(cx).is_some_and(|overlay| {
                            overlay.update(cx, |o, cx| o.flip_wire_corner(cx))
                        })
                    {
                        this.space_consumed_by_wire = true;
                        cx.stop_propagation();
                        return;
                    }
                    this.nav.set_space(true);
                    cx.stop_propagation();
                }
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, cx| {
                if event.keystroke.key == "space" {
                    if this.is_editing_label(cx) {
                        this.space_consumed_by_wire = false;
                        return;
                    }
                    this.space_consumed_by_wire = false;
                    this.nav.set_space(false);
                    cx.stop_propagation();
                }
            }));
        if let Some(overlay) = mounted {
            // Do not nest `.cached()` inside `SheetCanvas.cached()`; the static `CachedSheet`
            // is mounted as a sibling `.cached()` view via `static_sheet_view` (D7, INV11).
            return root.child(overlay);
        }
        let sheet = match &self.sheet_doc {
            Some(document) => {
                SheetView::with_document(self.camera.clone(), self.theme, document.clone())
                    .with_always_draw_sprites(self.always_draw_sprites)
                    .with_wire_hops(self.wire_hops)
                    .with_layer_visibility(self.layers)
            }
            None => {
                SheetView::new(self.camera.clone(), self.theme).with_layer_visibility(self.layers)
            }
        };
        root.child(CanvasInput {
            sheet,
            canvas: cx.entity().downgrade(),
            focus: self.focus.clone(),
        })
    }
}

/// [`SheetView`] plus one hitbox and window-level mouse listeners (D7: one hitbox for the
/// whole sheet). Window-level listeners let a captured drag follow the pointer anywhere.
struct CanvasInput {
    sheet: SheetView,
    canvas: WeakEntity<SheetCanvas>,
    focus: FocusHandle,
}

impl Element for CanvasInput {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.sheet.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        // Keep the entity's camera on the painted bounds, so `camera()` maps what is shown.
        // No notify: the bounds are already the ones being painted.
        resize_navigation(&self.canvas, bounds, cx);
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.sheet.paint(
            id,
            inspector_id,
            bounds,
            request_layout,
            &mut (),
            window,
            cx,
        );
        register_navigation(&self.canvas, &self.focus, hitbox, false, window, cx);
    }
}

pub(crate) fn resize_navigation(
    canvas: &WeakEntity<SheetCanvas>,
    bounds: Bounds<Pixels>,
    cx: &mut App,
) {
    let _ = canvas.update(cx, |canvas, _| {
        canvas.viewport = bounds;
        canvas.camera.set_viewport(bounds);
    });
}

pub(crate) fn register_navigation(
    owner: &WeakEntity<SheetCanvas>,
    focus: &FocusHandle,
    hitbox: &Hitbox,
    shared: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let bounds = hitbox.bounds;
    // A repaint replaces the hitbox. Move a capture only while navigation still owns it.
    let _ = owner.update(cx, |canvas, _| {
        if let Some(previous) = canvas.nav_capture {
            if window.captured_hitbox() == Some(previous) {
                window.capture_pointer(hitbox.id);
                canvas.nav_capture = Some(hitbox.id);
            } else {
                canvas.clear_pan();
            }
        }
    });

    let (canvas, hit, focus) = (owner.clone(), hitbox.clone(), focus.clone());
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble || !hit.is_hovered(window) {
            return;
        }
        // Keep a second press out of the editor while panning. A document gesture that
        // already owns the shared hitbox takes priority over starting a new pan.
        if shared && window.captured_hitbox().is_some() {
            if canvas
                .read_with(cx, |canvas, _| canvas.owns_pan_capture(window))
                .unwrap_or(false)
            {
                cx.stop_propagation();
            }
            return;
        }
        let started = canvas
            .update(cx, |canvas, cx| {
                if !canvas.owns_pan_capture(window) {
                    canvas.clear_pan();
                }
                let started = canvas.on_mouse_down(event, bounds, cx);
                if started {
                    canvas.nav_capture = Some(hit.id);
                }
                started
            })
            .unwrap_or(false);
        if started || !shared {
            window.focus(&focus, cx);
        }
        if started {
            window.capture_pointer(hit.id);
            cx.stop_propagation();
        }
    });

    let (canvas, hit) = (owner.clone(), hitbox.clone());
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        // While a pan holds the capture, `is_hovered` is true wherever the pointer is.
        if phase == DispatchPhase::Bubble && hit.is_hovered(window) {
            let panning = canvas
                .update(cx, |canvas, cx| {
                    let panning = canvas.owns_pan_capture(window);
                    if !panning {
                        canvas.clear_pan();
                    }
                    canvas.on_mouse_move(event, bounds, cx);
                    panning
                })
                .unwrap_or(false);
            if shared && panning {
                cx.stop_propagation();
            }
        }
    });

    let (canvas, hit) = (owner.clone(), hitbox.clone());
    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        let ended = canvas
            .update(cx, |canvas, _| {
                if !canvas.owns_pan_capture(window) {
                    canvas.clear_pan();
                    return false;
                }
                let ended = canvas.on_mouse_up(event);
                if ended {
                    canvas.nav_capture = None;
                }
                ended
            })
            .unwrap_or(false);
        // GPUI also releases any capture after a mouse up; this keeps it explicit.
        if ended {
            if window.captured_hitbox() == Some(hit.id) {
                window.release_pointer();
            }
            if shared {
                cx.stop_propagation();
            }
        }
    });

    let (canvas, hit) = (owner.clone(), hitbox.clone());
    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble && hit.should_handle_scroll(window) {
            canvas
                .update(cx, |canvas, cx| canvas.on_scroll(event, bounds, cx))
                .ok();
            cx.stop_propagation();
        }
    });

    let (canvas, hit) = (owner.clone(), hitbox.clone());
    window.on_mouse_event(move |event: &PinchEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble && hit.is_hovered(window) {
            canvas
                .update(cx, |canvas, cx| canvas.on_pinch(event, bounds, cx))
                .ok();
            cx.stop_propagation();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::{MAX_ZOOM, MIN_ZOOM};
    use gpui::{Modifiers, px, size};

    fn viewport() -> Bounds<Pixels> {
        Bounds {
            origin: point(px(0.0), px(64.0)),
            size: size(px(1100.0), px(700.0)),
        }
    }

    fn make_camera(zoom: f64) -> Camera {
        let mut camera = Camera::new(
            Pt {
                x: 1_234_567,
                y: -7_654_321,
            },
            zoom,
            viewport(),
        );
        camera.pan_by(point(0.375, -0.125));
        camera
    }

    fn wheel(at: Point<f64>, lines: f32) -> ScrollEvent {
        ScrollEvent {
            position: point(px(at.x as f32), px(at.y as f32)),
            delta: ScrollDelta::Lines(point(0.0, lines)),
            ..Default::default()
        }
    }

    fn pixels(at: Point<f64>, dx: f32, dy: f32, phase: TouchPhase) -> ScrollEvent {
        ScrollEvent {
            position: point(px(at.x as f32), px(at.y as f32)),
            delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
            touch_phase: phase,
            ..Default::default()
        }
    }

    fn pinch(at: Point<f64>, delta: f32, phase: TouchPhase) -> PinchEvent {
        PinchEvent {
            position: point(px(at.x as f32), px(at.y as f32)),
            delta,
            modifiers: Modifiers::default(),
            phase,
        }
    }

    /// Unrounded world point under `p`, in nm, through the public API only: the world point
    /// that maps back to `p` within a fraction of a pixel.
    fn world(camera: &Camera, p: Point<f64>) -> Pt {
        camera.screen_to_world(p)
    }

    fn assert_fixed(before: Pt, after: Pt) {
        assert!(
            (i64::from(before.x) - i64::from(after.x)).abs() <= 1
                && (i64::from(before.y) - i64::from(after.y)).abs() <= 1,
            "{before:?} moved to {after:?}"
        );
    }

    #[test]
    fn wheel_zoom_keeps_the_point_under_the_cursor() {
        // GPUI rounds positions to f32 Pixels; use positions exact in f32.
        let at = point(731.25, 402.5);
        for zoom in [MIN_ZOOM, 0.37, 1.0, 6.1, MAX_ZOOM] {
            for lines in [3.0, -3.0, -6.0, 1.0, 9.0] {
                let mut camera = make_camera(zoom);
                let mut nav = Navigator::default();
                let before = world(&camera, at);
                let changed = nav.scroll(&mut camera, &wheel(at, lines));
                assert_fixed(before, world(&camera, at));
                let expected =
                    (zoom * wheel_factor(f64::from(lines) / 3.0)).clamp(MIN_ZOOM, MAX_ZOOM);
                assert!((camera.zoom() / expected - 1.0).abs() < 1e-12);
                assert_eq!(changed, expected != zoom);
            }
        }
    }

    #[test]
    fn one_notch_is_k4_and_round_trips() {
        let at = point(100.0, 200.0);
        let mut camera = make_camera(1.0);
        let mut nav = Navigator::default();
        assert!(nav.scroll(&mut camera, &wheel(at, 3.0)));
        assert!((camera.zoom() - 2f64.powf(0.25)).abs() < 1e-12);
        for _ in 0..4 {
            nav.scroll(&mut camera, &wheel(at, 3.0));
        }
        for _ in 0..5 {
            nav.scroll(&mut camera, &wheel(at, -3.0));
        }
        assert!((camera.zoom() - 1.0).abs() < 1e-12);
        // At the limits the wheel does nothing, so the sheet is not repainted.
        let mut camera = make_camera(MAX_ZOOM);
        assert!(!nav.scroll(&mut camera, &wheel(at, 3.0)));
        let mut camera = make_camera(MIN_ZOOM);
        assert!(!nav.scroll(&mut camera, &wheel(at, -3.0)));
        assert!(!nav.scroll(&mut camera, &wheel(at, 0.0)));
    }

    #[test]
    fn pixel_scroll_pans_by_exactly_the_delta() {
        let mut camera = make_camera(1.0);
        let mut nav = Navigator::default();
        let p = Pt {
            x: 5_080_000,
            y: 2_540_000,
        };
        let before = camera.world_to_screen(p);
        let at = point(10.0, 10.0);
        assert!(!nav.scroll(&mut camera, &pixels(at, 0.0, 0.0, TouchPhase::Started)));
        assert!(nav.scroll(&mut camera, &pixels(at, 1.5, -64.25, TouchPhase::Moved)));
        assert!(nav.scroll(&mut camera, &pixels(at, -0.5, 0.25, TouchPhase::Moved)));
        assert!(!nav.scroll(&mut camera, &pixels(at, 0.0, 0.0, TouchPhase::Ended)));
        assert_eq!(camera.zoom(), 1.0);
        assert_eq!(
            camera.world_to_screen(p),
            point(before.x + 1.0, before.y - 64.0)
        );
    }

    #[test]
    fn pinch_zooms_about_the_pinch_position() {
        let at = point(512.5, 300.25);
        for zoom in [MIN_ZOOM, 1.0, 9.5, MAX_ZOOM] {
            let mut camera = make_camera(zoom);
            let mut nav = Navigator::default();
            let before = world(&camera, at);
            // T0.5: Started with delta 0, Moved with delta = ratio - 1, Ended with delta 0.
            nav.pinch(&mut camera, &pinch(at, 0.0, TouchPhase::Started));
            let mut expected = zoom;
            for delta in [0.014f32, 0.067, -0.03, 0.2, -0.5] {
                nav.pinch(&mut camera, &pinch(at, delta, TouchPhase::Moved));
                expected = (expected * (1.0 + f64::from(delta))).clamp(MIN_ZOOM, MAX_ZOOM);
                assert_fixed(before, world(&camera, at));
            }
            nav.pinch(&mut camera, &pinch(at, 0.0, TouchPhase::Ended));
            assert!((camera.zoom() / expected - 1.0).abs() < 1e-9);
        }
    }

    #[test]
    fn cancelled_gestures_restore_the_camera() {
        let at = point(400.0, 300.0);
        let mut camera = make_camera(1.0);
        let mut nav = Navigator::default();
        let start = camera.world_to_screen(Pt::ZERO);
        nav.pinch(&mut camera, &pinch(at, 0.0, TouchPhase::Started));
        nav.pinch(&mut camera, &pinch(at, 0.5, TouchPhase::Moved));
        assert!(nav.pinch(&mut camera, &pinch(at, 0.0, TouchPhase::Cancelled)));
        assert_eq!(camera.zoom(), 1.0);
        assert_eq!(camera.world_to_screen(Pt::ZERO), start);

        nav.scroll(&mut camera, &pixels(at, 0.0, 0.0, TouchPhase::Started));
        nav.scroll(&mut camera, &pixels(at, 30.0, 40.0, TouchPhase::Moved));
        assert!(nav.scroll(&mut camera, &pixels(at, 0.0, 0.0, TouchPhase::Cancelled)));
        assert_eq!(camera.world_to_screen(Pt::ZERO), start);
        // A cancel with nothing started changes nothing.
        assert!(!nav.scroll(&mut camera, &pixels(at, 0.0, 0.0, TouchPhase::Cancelled)));
    }

    fn down(button: MouseButton, x: f32, y: f32) -> MouseDownEvent {
        MouseDownEvent {
            button,
            position: point(px(x), px(y)),
            click_count: 1,
            ..Default::default()
        }
    }

    fn moved(button: Option<MouseButton>, x: f32, y: f32) -> MouseMoveEvent {
        MouseMoveEvent {
            position: point(px(x), px(y)),
            pressed_button: button,
            modifiers: Modifiers::default(),
        }
    }

    fn up(button: MouseButton, x: f32, y: f32) -> MouseUpEvent {
        MouseUpEvent {
            button,
            position: point(px(x), px(y)),
            click_count: 1,
            ..Default::default()
        }
    }

    #[test]
    fn middle_drag_pans_by_the_pointer_movement() {
        let mut camera = make_camera(2.0);
        let mut nav = Navigator::default();
        let p = Pt::ZERO;
        let before = camera.world_to_screen(p);
        assert!(nav.mouse_down(&down(MouseButton::Middle, 100.0, 100.0)));
        assert!(nav.mouse_move(&mut camera, &moved(Some(MouseButton::Middle), 130.5, 90.0)));
        assert!(nav.mouse_move(
            &mut camera,
            &moved(Some(MouseButton::Middle), -20.0, 5000.0)
        ));
        assert!(!nav.mouse_move(
            &mut camera,
            &moved(Some(MouseButton::Middle), -20.0, 5000.0)
        ));
        assert!(!nav.mouse_up(&up(MouseButton::Left, 0.0, 0.0)));
        assert!(nav.mouse_up(&up(MouseButton::Middle, 0.0, 0.0)));
        assert!(!nav.mouse_move(&mut camera, &moved(None, 0.0, 0.0)));
        assert_eq!(
            camera.world_to_screen(p),
            point(before.x - 120.0, before.y + 4900.0)
        );
        assert_eq!(camera.zoom(), 2.0);
    }

    #[test]
    fn left_drag_pans_only_while_space_is_held() {
        let mut camera = make_camera(1.0);
        let mut nav = Navigator::default();
        assert!(!nav.mouse_down(&down(MouseButton::Left, 0.0, 0.0)));
        assert!(!nav.mouse_move(&mut camera, &moved(Some(MouseButton::Left), 50.0, 0.0)));
        nav.set_space(true);
        let before = camera.world_to_screen(Pt::ZERO);
        assert!(nav.mouse_down(&down(MouseButton::Left, 50.0, 0.0)));
        // A second button does not restart the drag.
        assert!(!nav.mouse_down(&down(MouseButton::Middle, 70.0, 0.0)));
        nav.set_space(false);
        assert!(nav.mouse_move(&mut camera, &moved(Some(MouseButton::Left), 60.0, 7.0)));
        assert!(nav.mouse_up(&up(MouseButton::Left, 60.0, 7.0)));
        assert_eq!(
            camera.world_to_screen(Pt::ZERO),
            point(before.x + 10.0, before.y + 7.0)
        );
        assert!(!nav.mouse_down(&down(MouseButton::Left, 0.0, 0.0)));
        assert!(!nav.mouse_down(&down(MouseButton::Right, 0.0, 0.0)));
    }

    #[test]
    fn a_lost_release_ends_the_drag() {
        let mut camera = make_camera(1.0);
        let mut nav = Navigator::default();
        nav.mouse_down(&down(MouseButton::Middle, 0.0, 0.0));
        assert!(!nav.mouse_move(&mut camera, &moved(None, 40.0, 0.0)));
        assert!(!nav.is_dragging());
    }

    #[test]
    fn status_reports_drawn_grid_and_zoom() {
        let camera = make_camera(1.0);
        let status = CanvasStatus::new(&camera, Some(Pt::ZERO));
        assert_eq!(status.grid, omnia_doc::GRID_NM);
        assert_eq!(status.zoom, 1.0);
        let camera = Camera::new(Pt::ZERO, MAX_ZOOM, viewport());
        assert_eq!(
            CanvasStatus::new(&camera, None).grid,
            omnia_doc::GRID_NM >> 5
        );
    }

    #[gpui::test]
    fn ub10_set_doc_prepared_skips_part_label_placement_on_first_paint(
        cx: &mut gpui::TestAppContext,
    ) {
        let library = omnia_symbols::SymbolLibrary::builtin();
        let sym = library.by_name("Resistor-IEEE-Standard").unwrap();
        let def = library.get(sym);
        let local_pins: Vec<Pt> = def.pins.iter().map(|p| p.at).collect();
        let build_sample = || {
            let mut doc = Doc::new();
            for i in 0..4 {
                doc.apply(omnia_doc::Command::PlacePart {
                    part: omnia_doc::Part {
                        symbol: sym,
                        at: Pt {
                            x: i * 4 * omnia_doc::GRID_NM,
                            y: 0,
                        },
                        orient: omnia_doc::Orient::IDENTITY,
                        designator: format!("R{}", i + 1).into(),
                        value: "10k".into(),
                    },
                    local_pins: local_pins.clone(),
                    local_bounds: def.bounds,
                    def: omnia_doc::PlaceDef::Unmodelled,
                    params: omnia_doc::Params::new(),
                })
                .unwrap();
            }
            doc
        };

        // Prepared path: prepare off-thread before mounting on SheetCanvas.
        let doc_raw = build_sample();
        let prepared = PreparedTextCache::prepare(&doc_raw);
        let (canvas, visual_cx) = cx.add_window_view(|_window, cx| {
            let doc = cx.new(|_| doc_raw);
            let overlay = cx.new(|cx| {
                OverlayView::new(doc.clone(), make_camera(1.0), &omnia_theme::GRAPHITE, cx)
            });
            let mut canvas = SheetCanvas::new(make_camera(1.0), &omnia_theme::GRAPHITE, cx);
            canvas.set_doc_prepared(doc.clone(), prepared, cx);
            canvas.set_overlay(Some(overlay), cx);
            assert!(
                canvas.text_cache_synced(cx),
                "prepared SheetCanvas must be synced before the first paint"
            );
            assert_eq!(
                canvas.sheet_doc.as_ref().unwrap().text_placement_runs(),
                1,
                "prepare() counted as the one background placement run"
            );
            canvas
        });
        let doc_entity = visual_cx.update(|_, cx| canvas.read(cx).doc().unwrap().clone());
        visual_cx.refresh().unwrap();
        visual_cx.update(|_, cx| {
            let c = canvas.read(cx);
            assert!(c.text_cache_synced(cx));
            assert_eq!(
                c.sheet_doc.as_ref().unwrap().text_placement_runs(),
                1,
                "first UI-thread paint must not re-run place_part_labels (UB10)"
            );
        });

        // A subsequent document edit bumps revision and re-runs placement once on the next paint.
        visual_cx.update(|_, cx| {
            doc_entity.update(cx, |doc, cx| {
                doc.apply(omnia_doc::Command::AddLabel(omnia_doc::Label {
                    at: Pt {
                        x: 0,
                        y: -3 * omnia_doc::GRID_NM,
                    },
                    text: "NET1".into(),
                }))
                .unwrap();
                cx.notify();
            });
            canvas.update(cx, |_, cx| cx.notify());
        });
        visual_cx.refresh().unwrap();
        visual_cx.update(|_, cx| {
            assert_eq!(
                canvas
                    .read(cx)
                    .sheet_doc
                    .as_ref()
                    .unwrap()
                    .text_placement_runs(),
                2,
                "revision change must re-run place_part_labels once"
            );
        });

        // Control path: un-prepared set_doc starts unsynced and runs placement on first paint.
        let control_raw = build_sample();
        let (control, control_cx) = cx.add_window_view(|_window, cx| {
            let doc = cx.new(|_| control_raw);
            let mut canvas = SheetCanvas::new(make_camera(1.0), &omnia_theme::GRAPHITE, cx);
            canvas.set_doc(Some(doc), cx);
            assert!(!canvas.text_cache_synced(cx));
            assert_eq!(canvas.sheet_doc.as_ref().unwrap().text_placement_runs(), 0);
            canvas
        });
        control_cx.refresh().unwrap();
        control_cx.update(|_, cx| {
            assert!(control.read(cx).text_cache_synced(cx));
            assert_eq!(
                control
                    .read(cx)
                    .sheet_doc
                    .as_ref()
                    .unwrap()
                    .text_placement_runs(),
                1
            );
        });
    }

    /// T8.2 / D5: a value set before an overlay attaches is pushed to it, later changes are
    /// forwarded, and a canvas that never set one adopts the attached overlay's value (the way
    /// `set_wire_hops` travels).
    #[gpui::test]
    fn t8_2_layer_visibility_pushes_before_attach_and_forwards_after(
        cx: &mut gpui::TestAppContext,
    ) {
        let hidden = LayerVisibility {
            designators: false,
            grid: false,
            ..LayerVisibility::ALL
        };
        let (canvas, vcx) = cx.add_window_view(move |_window, cx| {
            let doc = cx.new(|_| Doc::new());
            let mut canvas = SheetCanvas::new(make_camera(1.0), &omnia_theme::GRAPHITE, cx);
            canvas.set_doc(Some(doc.clone()), cx);
            assert_eq!(canvas.layer_visibility(), LayerVisibility::ALL);
            canvas.set_layer_visibility(hidden, cx);
            let overlay =
                cx.new(|cx| OverlayView::new(doc, make_camera(1.0), &omnia_theme::GRAPHITE, cx));
            canvas.set_overlay(Some(overlay), cx);
            canvas
        });
        let overlay_layers = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|_, cx| {
                canvas
                    .read(cx)
                    .overlay
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .layer_visibility()
            })
        };
        assert_eq!(overlay_layers(vcx), hidden, "pushed before attach");
        let shown = LayerVisibility {
            net_names: false,
            ..LayerVisibility::ALL
        };
        vcx.update(|_, cx| canvas.update(cx, |c, cx| c.set_layer_visibility(shown, cx)));
        assert_eq!(overlay_layers(vcx), shown, "forwarded after attach");
        assert_eq!(
            vcx.update(|_, cx| canvas.read(cx).layer_visibility()),
            shown
        );

        // A canvas that never set a value adopts the attached overlay's.
        let (adopter, vcx) = cx.add_window_view(move |_window, cx| {
            let doc = cx.new(|_| Doc::new());
            let overlay = cx.new(|cx| {
                let mut o =
                    OverlayView::new(doc.clone(), make_camera(1.0), &omnia_theme::GRAPHITE, cx);
                o.set_layer_visibility(hidden, cx);
                o
            });
            let mut canvas = SheetCanvas::new(make_camera(1.0), &omnia_theme::GRAPHITE, cx);
            canvas.set_doc(Some(doc), cx);
            canvas.set_overlay(Some(overlay), cx);
            canvas
        });
        assert_eq!(
            vcx.update(|_, cx| adopter.read(cx).layer_visibility()),
            hidden
        );
    }
}
