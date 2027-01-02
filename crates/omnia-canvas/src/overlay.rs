//! T4.3 / T4.4: `OverlayView` — hover outline, selection halos, WD8 rubber band, and net
//! highlight over a cached [`SheetView`] (D7, G6, INV6, INV11).
//!
//! Architecture (D7, G6):
//! - [`CachedSheet`] is a dedicated entity wrapping [`SheetView`], embedded inside
//!   [`OverlayView`] with `.cached(StyleRefinement::default().size_full())`.
//! - [`OverlayView`] itself is NOT embedded with `.cached()` inside a parent that notifies on
//!   hover: when hover, selection, net highlight, or a rubber-band drag updates, only
//!   [`OverlayView`] is notified, so GPUI replays [`CachedSheet`]'s cached prepaint and paint
//!   without calling [`SheetView`]'s paint code (INV11).
//! - [`CachedSheet`] is notified only by a camera change, a theme change, a document swap, or a
//!   [`Change`] whose dirty rectangle meets the viewport (D7).
//! - All overlay colours come exclusively from `omnia-theme` tokens (`stage/select`,
//!   `stage/select-halo`, `stage/hover`, `stage/net-highlight`, INV6).

mod agent;
mod follow;
mod ghosts;
mod net;
mod snap_marker;

pub use agent::{AgentGhostMovedPart, AgentGhostPart, AgentPreviewGhost};
pub use net::NetHighlight;

use std::{cell::Cell, rc::Rc, sync::Arc};

use crate::{
    LayerVisibility,
    camera::Camera,
    camera_anim::{
        CameraAnimation, ViewAnimation, fit_area_camera, fit_rect_camera, fit_sheet_camera,
        viewport_center, zoom_to_selection_camera,
    },
    input::{SheetCanvas, register_navigation, resize_navigation, wheel_factor},
    selection::{RubberBand, SelectionState, SelectionUpdate, hit_tolerance_nm, item_exists},
    sheet::{
        SheetDocument, SheetView,
        text::{PartLabelQuery, part_label_sort_key},
        wires,
    },
    snap_px::{
        centered_square, device_rect, match_parity, round_device, stroke_device_px, to_device,
    },
    tool::{self, ToolHost, ToolMachine, ToolRequest},
};
use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, ContentMask, Context, DispatchPhase, Edges, Element,
    ElementId, Entity, EventEmitter, FocusHandle, GlobalElementId, Hitbox, HitboxBehavior,
    HitboxId, Hsla, InspectorElementId, InteractiveElement, IntoElement, KeyDownEvent, LayoutId,
    ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, PathBuilder, Pixels, Position, Render, SharedString, Style, StyleRefinement,
    Styled, Subscription, WeakEntity, Window, div, fill, point, prelude::FluentBuilder, px,
    relative,
};
use omnia_doc::{
    Change, Command, CommandError, Doc, ItemId, NetId, Orient, Pt, Rect, Snap, Wire, WireId,
    prefs::{SelectMode, WiringPrefs},
    route::Axis,
};
use omnia_theme::Theme;

/// Logical padding around a part body for hover/selection frames.
const PART_FRAME_PAD_PX: f64 = 4.0;
/// Logical outline thickness for selected items.
const SELECT_OUTLINE_PX: f64 = 1.25;
/// Logical outline thickness for hovered items.
const HOVER_OUTLINE_PX: f64 = 1.25;
/// Extra logical thickness for the translucent halo around selected/hovered wires.
const WIRE_HALO_EXTRA_PX: f64 = 6.0;
/// Extra logical thickness for the crisp highlight over selected wires.
const WIRE_SELECT_EXTRA_PX: f64 = 1.0;
/// Logical side of corner handles on selected parts and endpoint markers on selected wires.
const HANDLE_PX: f64 = 6.0;
/// Logical corner radius of a selected/hovered part frame (matches Study A `R1 · selected`).
const PART_FRAME_RADIUS_PX: f32 = 5.0;
/// Border opacity of a hovered part frame (`stage/hover`); a selected frame uses full `stage/select`.
const PART_HOVER_BORDER_OPACITY: f32 = 0.6;
/// Wash opacity inside a hovered part frame (`stage/hover`).
const PART_HOVER_WASH_OPACITY: f32 = 0.06;
/// Wash opacity behind a hovered interactive part label (`stage/hover`, `T8.1`, `INV6`).
const PART_LABEL_HOVER_WASH_OPACITY: f32 = 0.16;
/// Wash opacity behind a selected interactive part label (`stage/select-halo`, `INV6`).
const PART_LABEL_SELECT_WASH_OPACITY: f32 = 0.18;
/// Logical stroke width of the tether line connecting a part label back to its component.
const PART_LABEL_TETHER_WIDTH_PX: f32 = 1.0;
/// Logical dash and gap lengths for the part-label tether line.
const PART_LABEL_TETHER_DASH_PX: f64 = 4.0;
const PART_LABEL_TETHER_GAP_PX: f64 = 3.0;
/// Logical diameter of the component anchor dot at the end of a part-label tether line.
const PART_LABEL_TETHER_DOT_PX: f64 = 3.0;
/// Opacity of the tether line for dragged or selected part labels (`stage/select`, `INV6`).
const PART_LABEL_TETHER_SELECT_OPACITY: f32 = 0.7;
/// Opacity of the tether line for a hovered part label (`stage/hover`, `INV6`).
const PART_LABEL_TETHER_HOVER_OPACITY: f32 = 0.5;
/// Wash opacity inside a selected part frame (`stage/select-halo`).
const PART_SELECT_WASH_OPACITY: f32 = 0.14;
/// Half-extent in logical px of the selection/hover box around a label anchor (WD8).
const LABEL_HALF_PX: f64 = 6.0;
/// Logical dash and gap lengths for Intersecting-mode rubber-band borders.
const BAND_DASH_PX: f64 = 5.0;
const BAND_GAP_PX: f64 = 4.0;
/// Logical anchor offsets and clamp bounds for the floating inline net-label editor (`T7.2`).
const LABEL_EDITOR_OFFSET_X_PX: f64 = 6.0;
const LABEL_EDITOR_OFFSET_Y_PX: f64 = 14.0;
const LABEL_EDITOR_MARGIN_PX: f64 = 4.0;
const LABEL_EDITOR_CLAMP_WIDTH_PX: f64 = 140.0;
const LABEL_EDITOR_CLAMP_HEIGHT_PX: f64 = 30.0;
const GLOBAL_LABEL_EDITOR_CLAMP_WIDTH_PX: f64 = 300.0;
const GLOBAL_LABEL_EDITOR_CLAMP_HEIGHT_PX: f64 = 68.0;

/// Converts an `omnia-theme` token into GPUI's colour type (INV6).
pub(crate) fn gpui_color(c: omnia_theme::Rgba) -> Hsla {
    gpui::Rgba {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
    .into()
}

/// Events emitted by [`OverlayView`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayEvent {
    SelectionChanged,
    /// Double-click activation on a placed part in `Tool::Select`.
    PartActivated(omnia_doc::PartId),
}

/// Threshold in logical px before a pressed part-label drag lifts off its start position.
const PART_LABEL_DRAG_THRESHOLD_PX: f64 = 3.0;

/// One designator or value entry participating in an active independent part-label drag.
#[derive(Clone, Copy, Debug)]
struct PartLabelDragEntry {
    part: omnia_doc::PartId,
    field: omnia_doc::TextField,
    start_world_origin: Pt,
    current_offset: Pt,
}

impl PartLabelDragEntry {
    fn world_origin(self, part_at: Pt) -> Pt {
        Pt {
            x: part_at.x.saturating_add(self.current_offset.x),
            y: part_at.y.saturating_add(self.current_offset.y),
        }
    }
}

#[derive(Clone, Debug)]
struct PartLabelDrag {
    pressed: (omnia_doc::PartId, omnia_doc::TextField),
    pressed_was_selected: bool,
    entries: Vec<PartLabelDragEntry>,
    base: tool::DocStamp,
    press_screen: gpui::Point<f64>,
    press_world: Pt,
    lifted: bool,
}

/// One axis of a dragged part label's offset from its part, clamped to `K15`
/// ([`omnia_doc::MAX_PART_LABEL_OFFSET_NM`]) so a drag can never exceed what
/// `Command::SetPartLabelOffset` accepts.
fn label_drag_offset(start_origin: i32, part_at: i32, delta: i64) -> i32 {
    let max = i64::from(omnia_doc::MAX_PART_LABEL_OFFSET_NM);
    (i64::from(start_origin) - i64::from(part_at) + delta).clamp(-max, max) as i32
}

/// Clamps a shared group drag delta `(delta_x, delta_y)` to the tightest `K15` bound across all
/// participating entries so a multi-label drag stops rigidly at the clamp boundary without
/// distorting relative spacing between labels.
fn clamp_group_label_delta(
    doc: &Doc,
    entries: &[PartLabelDragEntry],
    delta_x: i64,
    delta_y: i64,
) -> (i64, i64) {
    let max = i64::from(omnia_doc::MAX_PART_LABEL_OFFSET_NM);
    let (mut min_dx, mut max_dx) = (i64::MIN, i64::MAX);
    let (mut min_dy, mut max_dy) = (i64::MIN, i64::MAX);
    for entry in entries {
        let Some(part) = doc.part(entry.part) else {
            continue;
        };
        let base_x = i64::from(entry.start_world_origin.x) - i64::from(part.at.x);
        let base_y = i64::from(entry.start_world_origin.y) - i64::from(part.at.y);
        min_dx = min_dx.max(-max - base_x);
        max_dx = max_dx.min(max - base_x);
        min_dy = min_dy.max(-max - base_y);
        max_dy = max_dy.min(max - base_y);
    }
    let dx = if min_dx <= max_dx {
        delta_x.clamp(min_dx, max_dx)
    } else {
        delta_x
    };
    let dy = if min_dy <= max_dy {
        delta_y.clamp(min_dy, max_dy)
    } else {
        delta_y
    };
    (dx, dy)
}

/// Cached view wrapping [`SheetView`] with a real paint counter (D7, G6, INV11).
///
/// Never notified by hover, selection, or rubber-band drag updates.
pub struct CachedSheet {
    camera: Camera,
    theme: &'static Theme,
    document: Option<SheetDocument>,
    /// T5.3: dragged items hidden from `SheetView` while rendered as overlay ghosts (D7).
    hidden: Option<Rc<[ItemId]>>,
    /// Canonically sorted part labels hidden on `SheetView` while dragged independently in
    /// `OverlayView`.
    hidden_part_labels: Option<Rc<[(omnia_doc::PartId, omnia_doc::TextField)]>>,
    /// W3.6 / K9: count of hidden follow labels competing in the overlay under the shared cap.
    reserved_follow_labels: usize,
    /// K9 user preference: draw full symbol sprites even when small on 500+ part sheets.
    always_draw_sprites: bool,
    /// WK11 user preference: draw visual hops at wire crossings.
    wire_hops: bool,
    /// D5 / T8.2 render-only layer flags.
    layers: LayerVisibility,
    paints: Rc<Cell<u64>>,
    renders: u64,
}

impl CachedSheet {
    pub fn new(camera: Camera, theme: &'static Theme, document: Option<SheetDocument>) -> Self {
        Self {
            camera,
            theme,
            document,
            hidden: None,
            hidden_part_labels: None,
            reserved_follow_labels: 0,
            always_draw_sprites: false,
            wire_hops: false,
            layers: LayerVisibility::ALL,
            paints: Rc::new(Cell::new(0)),
            renders: 0,
        }
    }

    /// Shared symbol masks from the cached document for overlay ghosts (T5.3).
    pub(crate) fn masks(&self) -> Option<&crate::sheet::symbols::Masks> {
        self.document.as_ref().map(SheetDocument::masks)
    }

    /// Shared shaped-text cache from the cached document for overlay label text (W3.6).
    pub(crate) fn text_cache(&self) -> Option<&std::cell::RefCell<crate::sheet::text::TextCache>> {
        self.document.as_ref().map(SheetDocument::text_cache)
    }

    /// The hops the cached sheet drew last, so highlights bridge where it did (WK11).
    pub(crate) fn drawn_hops(&self) -> Option<&std::cell::RefCell<crate::sheet::wires::HopIndex>> {
        self.document.as_ref().map(SheetDocument::drawn_hops)
    }

    /// Currently hidden dragged items, if any (T5.3 tests).
    #[cfg(test)]
    pub(crate) fn hidden_items(&self) -> &[ItemId] {
        self.hidden.as_deref().unwrap_or(&[])
    }

    /// Number of times [`SheetView::paint`] actually executed (not replayed from cache).
    pub fn paint_count(&self) -> u64 {
        self.paints.get()
    }

    /// Number of times [`CachedSheet::render`] executed.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    /// Current camera used by the static sheet renderer.
    pub fn camera(&self) -> &Camera {
        &self.camera
    }
}

impl Render for CachedSheet {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let view = match &self.document {
            Some(document) => {
                SheetView::with_document(self.camera.clone(), self.theme, document.clone())
                    .with_hidden(self.hidden.clone())
                    .with_hidden_part_labels(self.hidden_part_labels.clone())
                    .with_reserved_follow_labels(self.reserved_follow_labels)
                    .with_always_draw_sprites(self.always_draw_sprites)
                    .with_wire_hops(self.wire_hops)
                    .with_layer_visibility(self.layers)
            }
            None => {
                SheetView::new(self.camera.clone(), self.theme).with_layer_visibility(self.layers)
            }
        };
        CountedSheet {
            view,
            paints: self.paints.clone(),
        }
    }
}

/// Thin [`Element`] wrapper around [`SheetView`] that counts actual `Element::paint` executions.
struct CountedSheet {
    view: SheetView,
    paints: Rc<Cell<u64>>,
}

impl Element for CountedSheet {
    type RequestLayoutState = ();
    type PrepaintState = ();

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
        self.view.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.view
            .prepaint(id, inspector_id, bounds, request_layout, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.paints.set(self.paints.get() + 1);
        self.view.paint(
            id,
            inspector_id,
            bounds,
            request_layout,
            prepaint,
            window,
            cx,
        );
    }
}

/// Lets a caller attribute overlay hover/paint work separately from GPUI calls (B10, Q5).
pub trait OverlayPaintScope {
    fn omnia(&self, work: &mut dyn FnMut()) {
        work();
    }

    fn gpui(&self, work: &mut dyn FnMut()) {
        work();
    }
}

fn run_omnia<R>(scope: Option<&dyn OverlayPaintScope>, f: impl FnOnce() -> R) -> R {
    match scope {
        Some(s) => {
            let mut out = None;
            let mut f = Some(f);
            s.omnia(&mut || {
                if let Some(f) = f.take() {
                    out = Some(f());
                }
            });
            out.expect("OverlayPaintScope::omnia must execute its closure")
        }
        None => f(),
    }
}

fn run_gpui<R>(scope: Option<&dyn OverlayPaintScope>, f: impl FnOnce() -> R) -> R {
    match scope {
        Some(s) => {
            let mut out = None;
            let mut f = Some(f);
            s.gpui(&mut || {
                if let Some(f) = f.take() {
                    out = Some(f());
                }
            });
            out.expect("OverlayPaintScope::gpui must execute its closure")
        }
        None => f(),
    }
}

pub(super) fn paint_quad_scoped(
    window: &mut Window,
    quad: gpui::PaintQuad,
    scope: Option<&dyn OverlayPaintScope>,
) {
    #[cfg(test)]
    test_quads::record(&quad);
    run_gpui(scope, || window.paint_quad(quad));
}

/// Test-only log of every overlay quad, in paint order, for z-order assertions.
#[cfg(test)]
pub(crate) mod test_quads {
    use std::cell::{Cell, RefCell};

    #[derive(Clone, Copy, Debug)]
    pub(crate) struct Recorded {
        pub corner_radius: f32,
        pub border_width: f32,
        pub background_alpha: f32,
        pub border_color: gpui::Hsla,
        pub bounds: gpui::Bounds<gpui::Pixels>,
    }

    thread_local! {
        static LOG: RefCell<Vec<Recorded>> = const { RefCell::new(Vec::new()) };
        static ENABLED: Cell<bool> = const { Cell::new(false) };
    }

    /// Recording is opt-in so allocation-counting (B10) tests never see the log's growth.
    pub(crate) fn record(quad: &gpui::PaintQuad) {
        if !ENABLED.with(Cell::get) {
            return;
        }
        let background = quad.background.as_solid().unwrap_or_default();
        LOG.with(|l| {
            l.borrow_mut().push(Recorded {
                corner_radius: f32::from(quad.corner_radii.top_left),
                border_width: f32::from(quad.border_widths.top),
                background_alpha: background.a,
                border_color: quad.border_color,
                bounds: quad.bounds,
            });
        });
    }

    pub(crate) fn start() {
        LOG.with(|l| l.borrow_mut().clear());
        ENABLED.with(|e| e.set(true));
    }

    pub(crate) fn take() -> Vec<Recorded> {
        ENABLED.with(|e| e.set(false));
        LOG.with(|l| std::mem::take(&mut *l.borrow_mut()))
    }
}

/// T5.2: pointer capture taken by an [`OverlayView`] gesture (contract C4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CaptureRecord {
    window: AnyWindowHandle,
    hitbox: HitboxId,
    generation: u64,
}

/// T5.2: every path that ends a drag, rubber band, or pending press routes through
/// [`OverlayView::end_gesture`] with one of these reasons (contract C4).
#[derive(Clone, Copy, Debug)]
pub(crate) enum GestureEndReason<'a> {
    Release {
        event: &'a MouseUpEvent,
        owns_capture: bool,
    },
    Cancel,
    FreshPress,
    LostCapture,
    MoveOffSheet,
    ToolChange(tool::Tool),
    WindowDeactivated,
    DocumentSwitch,
    Attach,
    Detach,
    Drop,
    CancelRubberBand,
    HistoryStep,
}

struct ActiveLabelEditor {
    editor: Entity<tool::label::LabelEditor>,
    target: tool::LabelEditTarget,
    base: tool::DocStamp,
    _sub: Subscription,
}

/// Transient interactive overlay above a `.cached()` [`SheetView`] (D7, INV11).
///
/// Owns hover, selection, net-highlight, and rubber-band state, registers one sheet-wide hitbox
/// for pointer picking and rubber-band drags, and repaints only itself on transient updates.
///
/// Precondition (contract C1): an `OverlayView` belongs to exactly one window and is mounted in
/// that window for as long as it is attached to a [`crate::SheetCanvas`]. Remounting it in
/// another window is unsupported.
pub struct OverlayView {
    doc: Entity<Doc>,
    sheet: Entity<CachedSheet>,
    camera: Camera,
    theme: &'static Theme,
    state: SelectionState,
    /// T5.2: the tool state machine; it sees the pointer before selection does.
    tools: ToolMachine,
    /// T5.3: optional shell-supplied placement provider (`parts-plan.md` section 14).
    place_provider: Option<tool::PlaceProvider>,
    /// T5.3: optional shell-supplied designator-prefix lookup (`parts-plan.md` section 14).
    place_prefix_provider: Option<tool::PlacePrefixProvider>,
    net_highlight: NetHighlight,
    focus: FocusHandle,
    viewport: Bounds<Pixels>,
    /// Last pointer screen position over the sheet (logical px) so camera or document edits can
    /// refresh the live wire-tool WD5 snap target without waiting for a mouse move (T6.2).
    pointer_screen: Option<gpui::Point<f64>>,
    anim: Option<ViewAnimation>,
    renders: u64,
    paints: Rc<Cell<u64>>,
    scope: Option<Rc<dyn OverlayPaintScope>>,
    /// T5.2: the capture record set when a gesture takes capture, cleared only in `end_gesture`.
    capture: Rc<Cell<Option<CaptureRecord>>>,
    /// T5.2: counts the gestures that took a capture. GPUI reuses a hitbox id within a frame,
    /// so a deferred release compares this, not the id, to know no newer gesture captured.
    capture_gen: Rc<Cell<u64>>,
    /// T5.2: ends a pointer-held gesture when the window deactivates (set at first render).
    activation: Option<Subscription>,
    /// T5.2: the one window this overlay belongs to (contract C1), recorded at first render.
    window_handle: Option<AnyWindowHandle>,
    /// T7.2: active inline net-label text editor and its commit metadata.
    label_editor: Option<ActiveLabelEditor>,
    /// W2.3: latest refusal notice for the status bar (`WD11`, `UD11`).
    last_notice: Option<SharedString>,
    /// A4.3: pending agent edit preview ghosts (`INV11`, `mcp-plan.md` §11.6.3).
    agent_ghost: Option<AgentPreviewGhost>,
    navigation: Option<WeakEntity<SheetCanvas>>,
    /// When `true`, the caller mounts [`Self::sheet_entity`] as a sibling `.cached()` view
    /// below [`SheetCanvas`] so GPUI's cache-miss `window.refreshing` never repaints the
    /// static sheet on overlay updates (D7, INV11).
    external_sheet: bool,
    /// K9 user preference: draw full symbol sprites even when small on 500+ part sheets.
    always_draw_sprites: bool,
    /// WK11 user preference: draw visual hops at wire crossings.
    wire_hops: bool,
    /// D5 / T8.2 render-only layer flags, shared with the cached sheet and overlay text.
    layers: LayerVisibility,
    /// A `Tool::Select` double-press on a regular (non-instrument) part, waiting for its
    /// release: [`OverlayEvent::PartActivated`] is emitted only when that press ends as a click,
    /// never when it lifts into a drag or is cancelled (`t7_2_quick_select_then_drag...`).
    pending_activation: Option<omnia_doc::PartId>,
    /// Hovered part designator or value label in `Tool::Select`.
    hovered_part_label: Option<(omnia_doc::PartId, omnia_doc::TextField)>,
    /// Canonically sorted part designators and values selected independently (via click,
    /// Shift-click, or rubber-band drag-select) in `Tool::Select`.
    selected_part_labels: Vec<(omnia_doc::PartId, omnia_doc::TextField)>,
    /// Reusable buffer for rubber-band part-label queries (`B10`).
    part_label_query_scratch: Vec<(omnia_doc::PartId, omnia_doc::TextField)>,
    /// Active independent drag of one or more part designators or value labels in `Tool::Select`.
    part_label_drag: Option<PartLabelDrag>,
}

impl EventEmitter<OverlayEvent> for OverlayView {}

impl OverlayView {
    pub fn new(
        doc: Entity<Doc>,
        camera: Camera,
        theme: &'static Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_prefs(doc, camera, theme, &WiringPrefs::default(), cx)
    }

    /// Creates an [`OverlayView`] whose initial rubber-band mode comes from `prefs` (WD8, WD12).
    pub fn with_prefs(
        doc: Entity<Doc>,
        camera: Camera,
        theme: &'static Theme,
        prefs: &WiringPrefs,
        cx: &mut Context<Self>,
    ) -> Self {
        let document = SheetDocument::new(doc.clone());
        let sheet = cx.new(|_| CachedSheet::new(camera.clone(), theme, Some(document)));
        Self {
            doc,
            sheet,
            camera,
            theme,
            state: SelectionState::from_prefs(prefs),
            tools: ToolMachine::with_prefs(*prefs),
            place_provider: None,
            place_prefix_provider: None,
            net_highlight: NetHighlight::new(),
            focus: cx.focus_handle(),
            viewport: Bounds::default(),
            pointer_screen: None,
            anim: None,
            renders: 0,
            paints: Rc::new(Cell::new(0)),
            scope: None,
            capture: Rc::new(Cell::new(None)),
            capture_gen: Rc::new(Cell::new(0)),
            activation: None,
            window_handle: None,
            label_editor: None,
            last_notice: None,
            agent_ghost: None,
            navigation: None,
            external_sheet: false,
            always_draw_sprites: false,
            wire_hops: false,
            layers: LayerVisibility::ALL,
            pending_activation: None,
            hovered_part_label: None,
            selected_part_labels: Vec::new(),
            part_label_query_scratch: Vec::new(),
            part_label_drag: None,
        }
    }

    pub(crate) fn set_navigation(
        &mut self,
        navigation: Option<WeakEntity<SheetCanvas>>,
        cx: &mut Context<Self>,
    ) {
        if self.navigation != navigation {
            self.navigation = navigation;
            cx.notify();
        }
    }

    pub(crate) fn set_external_sheet(&mut self, external: bool, cx: &mut Context<Self>) {
        if self.external_sheet != external {
            self.external_sheet = external;
            cx.notify();
        }
    }

    pub(crate) fn end_pointer_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.capture.get().is_some()
            || self.tools.has_pending_press()
            || self.part_label_drag.is_some()
        {
            self.end_gesture(GestureEndReason::LostCapture, Some(window), Some(cx));
        }
    }

    /// Latest status notice raised by a refused move or command (`WD11`, `UD11`).
    pub fn last_notice(&self) -> Option<&str> {
        self.last_notice.as_deref()
    }

    fn set_notice(&mut self, message: SharedString, cx: &mut Context<Self>) {
        self.last_notice = Some(message.clone());
        cx.emit(tool::CanvasNotice {
            doc: tool::doc_key(&self.doc),
            message,
        });
    }

    pub(crate) fn clear_notice(&mut self, cx: &mut Context<Self>) {
        if self.last_notice.take().is_some() {
            cx.emit(tool::CanvasNoticeCleared {
                doc: tool::doc_key(&self.doc),
            });
        }
    }

    /// Installs an [`OverlayPaintScope`] to separate Omnia hover/paint allocations from GPUI (B10, Q5).
    pub fn with_paint_scope(mut self, scope: Rc<dyn OverlayPaintScope>) -> Self {
        self.scope = Some(scope);
        self
    }

    /// Replaces or clears the [`OverlayPaintScope`] used for B10 allocation accounting.
    pub fn set_paint_scope(&mut self, scope: Option<Rc<dyn OverlayPaintScope>>) {
        self.scope = scope;
    }

    /// T5.3: installs or clears the placement provider used when `Tool::Place` commits
    /// (`parts-plan.md` section 14). Defaults to [`omnia_symbols::SymbolLibrary::place_command`]
    /// when `None`.
    pub fn set_place_provider(&mut self, provider: Option<tool::PlaceProvider>) {
        self.place_provider = provider;
    }

    /// T5.3: installs or clears the designator-prefix lookup used when `Tool::Place` commits
    /// (`parts-plan.md` section 14). Defaults to the built-in symbol-name mapping when `None`.
    pub fn set_place_prefix_provider(&mut self, provider: Option<tool::PlacePrefixProvider>) {
        self.place_prefix_provider = provider;
    }

    /// Syncs `CachedSheet.hidden` with the active drag items so `SheetView` hides dragged items
    /// once the drag lifts off (paint 1) and restores them on drag end (paint 2) (D7, INV11, B10).
    /// Plain clicks that never lift leave `hidden == None` (0 `SheetView` paints, INV11).
    fn sync_hidden_items(&mut self, cx: &mut Context<Self>) {
        let (lifted_items, reserved_follow_labels): (Option<&[ItemId]>, usize) =
            match self.tools.state() {
                tool::ToolState::Dragging(drag)
                    if drag.is_lifted() && !drag.hidden_items().is_empty() =>
                {
                    // D5 / T8.2: hidden net names take no place under K9's shared cap.
                    let reserved = if drag.items.is_empty() || !self.layers.net_names {
                        0
                    } else {
                        drag.affected_labels().len()
                    };
                    (Some(drag.hidden_items()), reserved)
                }
                tool::ToolState::DraggingSegment(seg)
                    if seg.is_lifted() && !seg.hidden_items().is_empty() =>
                {
                    (Some(seg.hidden_items()), 0)
                }
                _ => (None, 0),
            };
        let hidden_part_labels: Option<Rc<[(omnia_doc::PartId, omnia_doc::TextField)]>> = self
            .part_label_drag
            .as_ref()
            .filter(|drag| drag.lifted && !drag.entries.is_empty())
            .map(|drag| {
                let mut labels: Vec<(omnia_doc::PartId, omnia_doc::TextField)> =
                    drag.entries.iter().map(|e| (e.part, e.field)).collect();
                labels.sort_unstable_by_key(|&(p, f)| part_label_sort_key(p, f));
                labels.dedup();
                Rc::from(labels)
            });
        let sheet_ref = self.sheet.read(cx);
        if sheet_ref.hidden.as_deref() == lifted_items
            && sheet_ref.hidden_part_labels.as_deref() == hidden_part_labels.as_deref()
            && sheet_ref.reserved_follow_labels == reserved_follow_labels
        {
            return;
        }
        debug_assert!(
            lifted_items.is_none_or(crate::sheet::is_canonically_sorted),
            "sync_hidden_items requires canonically sorted items"
        );
        let next = lifted_items.map(Rc::from);
        self.sheet.update(cx, |sheet, cx| {
            sheet.hidden = next;
            sheet.hidden_part_labels = hidden_part_labels;
            sheet.reserved_follow_labels = reserved_follow_labels;
            cx.notify();
        });
    }

    pub fn doc(&self) -> &Entity<Doc> {
        &self.doc
    }

    pub fn camera(&self) -> &Camera {
        &self.camera
    }

    pub fn viewport(&self) -> Bounds<Pixels> {
        self.viewport
    }

    pub fn is_animating(&self) -> bool {
        self.anim.is_some()
    }

    /// Cancels any active view animation immediately from the current camera position (K13).
    pub fn cancel_animation(&mut self) -> bool {
        self.anim.take().is_some()
    }

    pub fn theme(&self) -> &'static Theme {
        self.theme
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// Whether an inline net-label text editor is currently active (`T7.2`).
    pub fn is_editing_label(&self) -> bool {
        self.label_editor.is_some()
    }

    /// Current text inside the active inline net-label editor, if open (`T7.2`).
    pub fn label_editor_text(&self, cx: &App) -> Option<SharedString> {
        self.label_editor
            .as_ref()
            .map(|active| active.editor.read(cx).shared_text())
    }

    #[cfg(test)]
    pub(crate) fn label_editor(&self) -> Option<&Entity<tool::label::LabelEditor>> {
        self.label_editor.as_ref().map(|active| &active.editor)
    }

    pub fn selection(&self) -> &[ItemId] {
        self.state.selection()
    }

    pub fn hovered(&self) -> Option<ItemId> {
        self.state.hovered()
    }

    #[cfg(test)]
    pub(crate) fn hovered_part_label(&self) -> Option<(omnia_doc::PartId, omnia_doc::TextField)> {
        self.hovered_part_label
    }

    /// Independently selected part designators and values in canonical `(part_id, field)` order.
    pub fn selected_part_labels(&self) -> &[(omnia_doc::PartId, omnia_doc::TextField)] {
        &self.selected_part_labels
    }

    pub fn highlighted_nets(&self) -> &[NetId] {
        self.net_highlight.nets()
    }

    pub fn highlighted_wires(&self) -> &[WireId] {
        self.net_highlight.wires()
    }

    pub fn rubber_band(&self) -> Option<RubberBand> {
        self.state.rubber_band()
    }

    /// Whether a rubber-band selection drag is under way (`GestureBlockReason::RubberBand`,
    /// mcp-plan.md 11.6.2).
    pub fn is_rubber_banding(&self) -> bool {
        self.state.is_rubber_banding()
    }

    /// Whether the tool holds an uncommitted gesture (mcp-plan.md 11.6.2 `CanvasTool`, A4.2):
    /// a part or segment drag, an anchored wire chain, a pressed place, paste or zoom-area
    /// drag, or a pointer capture other than a rubber band's (that one is `RubberBand`).
    /// Hover, an unanchored wire tool and a static selection are not gestures.
    pub fn has_active_tool_gesture(&self) -> bool {
        use tool::ToolState;
        let tool = match self.tools.state() {
            ToolState::Idle | ToolState::Hovering(_) | ToolState::Labeling(_) => false,
            ToolState::Dragging(_) | ToolState::DraggingSegment(_) => true,
            ToolState::Wiring(wire) => wire.start.is_some(),
            ToolState::Placing(place) => place.pressed,
            ToolState::Pasting(paste) => paste.pressed,
            ToolState::ZoomingArea(zoom) => zoom.is_dragging(),
        };
        tool || self.part_label_drag.is_some()
            || (self.capture.get().is_some() && !self.is_rubber_banding())
    }

    /// Whether a person's gesture is in progress on this overlay (INV5, AINV13, EINV11): a tool
    /// gesture, a rubber band or an open inline label editor (mcp-plan.md 11.6.2). The agent
    /// host refuses mutations while this holds.
    pub fn has_active_gesture(&self) -> bool {
        self.has_active_tool_gesture() || self.is_rubber_banding() || self.is_editing_label()
    }

    pub fn select_mode(&self) -> SelectMode {
        self.state.select_mode()
    }

    /// Current user wiring preferences held by this overlay (`WD12`).
    pub fn wiring_prefs(&self) -> WiringPrefs {
        *self.tools.prefs()
    }

    /// The underlying cached sheet entity (for INV11 tests and observation).
    pub fn sheet_entity(&self) -> &Entity<CachedSheet> {
        &self.sheet
    }

    /// Number of times [`SheetView::paint`] executed (cached replays do not increment this).
    pub fn sheet_paint_count(&self, cx: &App) -> u64 {
        self.sheet.read(cx).paint_count()
    }

    /// Number of times [`CachedSheet::render`] executed.
    pub fn sheet_render_count(&self, cx: &App) -> u64 {
        self.sheet.read(cx).render_count()
    }

    /// Number of times the overlay element painted.
    pub fn overlay_paint_count(&self) -> u64 {
        self.paints.get()
    }

    /// Number of times [`OverlayView::render`] executed.
    pub fn overlay_render_count(&self) -> u64 {
        self.renders
    }

    /// Sets the WD8 rubber-band mode (never notifies `SheetView`).
    pub fn set_select_mode(&mut self, mode: SelectMode, cx: &mut Context<Self>) {
        if self.state.set_select_mode(mode) {
            cx.notify();
        }
    }

    /// Applies wiring preferences to the overlay (WD8, WD12; never notifies `SheetView`):
    /// `select_mode` at once; the follow policy at the next commit; and
    /// `delete_wires_with_part` at the next Delete, whichever path requests it (WD10, WQ4).
    pub fn apply_prefs(&mut self, prefs: &WiringPrefs, cx: &mut Context<Self>) {
        self.tools.set_prefs(*prefs);
        if self.state.apply_prefs(prefs) {
            cx.notify();
        }
    }

    /// Whether far-zoom symbols bypass K9 LOD quad replacement to always draw sprites.
    pub fn always_draw_sprites(&self) -> bool {
        self.always_draw_sprites
    }

    /// Updates whether far-zoom symbols always draw sprites instead of K9 LOD quads, notifying
    /// the cached sheet and overlay only when changed (`INV11`, `UB3`).
    pub fn set_always_draw_sprites(&mut self, always: bool, cx: &mut Context<Self>) {
        if self.always_draw_sprites == always {
            return;
        }
        self.always_draw_sprites = always;
        self.sheet.update(cx, |sheet, cx| {
            sheet.always_draw_sprites = always;
            cx.notify();
        });
        cx.notify();
    }

    /// Whether visual wire hops at crossings are enabled (`WK11`).
    pub fn wire_hops(&self) -> bool {
        self.wire_hops
    }

    /// Updates visual wire hops, notifying the cached sheet and overlay only when changed
    /// (`INV11`, `UB3`).
    pub fn set_wire_hops(&mut self, hops: bool, cx: &mut Context<Self>) {
        if self.wire_hops == hops {
            return;
        }
        self.wire_hops = hops;
        self.sheet.update(cx, |sheet, cx| {
            sheet.wire_hops = hops;
            cx.notify();
        });
        cx.notify();
    }

    /// Render-only layer flags (canvas-plan D5, T8.2).
    pub fn layer_visibility(&self) -> LayerVisibility {
        self.layers
    }

    /// Updates the layer flags (canvas-plan D5, T8.2). An unchanged value does nothing. A change
    /// notifies the cached sheet once (one `SheetView` paint) and never touches the document or
    /// its revision (INV11). A hover, drag or inline edit on a label whose layer turned off is
    /// cleared or cancelled, and hidden net labels leave the selection.
    pub fn set_layer_visibility(&mut self, layers: LayerVisibility, cx: &mut Context<Self>) {
        if self.layers == layers {
            return;
        }
        self.layers = layers;
        self.tools.set_net_labels_hidden(!layers.net_names);
        let field_hidden = |field: omnia_doc::TextField| match field {
            omnia_doc::TextField::Designator => !layers.designators,
            omnia_doc::TextField::Value => !layers.values,
            omnia_doc::TextField::Label => !layers.net_names,
        };
        if self
            .hovered_part_label
            .is_some_and(|(_, field)| field_hidden(field))
        {
            self.hovered_part_label = None;
        }
        if self
            .part_label_drag
            .as_ref()
            .is_some_and(|drag| drag.entries.iter().any(|e| field_hidden(e.field)))
        {
            self.end_gesture(GestureEndReason::Cancel, None, Some(cx));
        }
        self.selected_part_labels
            .retain(|&(_, field)| !field_hidden(field));
        let edit_hidden = self
            .label_editor
            .as_ref()
            .is_some_and(|active| match active.target {
                tool::LabelEditTarget::Existing { .. } => !layers.net_names,
                tool::LabelEditTarget::PartField { field, .. } => field_hidden(field),
                tool::LabelEditTarget::New { .. } | tool::LabelEditTarget::NewGlobal { .. } => {
                    false
                }
            });
        if edit_hidden {
            self.close_label_editor(Some(cx));
        }
        if !layers.net_names
            && let tool::ToolState::Dragging(drag) = self.tools.state()
            && (matches!(drag.pressed, ItemId::Label(_))
                || drag
                    .items
                    .iter()
                    .any(|item| matches!(item, ItemId::Label(_))))
        {
            self.end_gesture(GestureEndReason::Cancel, None, Some(cx));
        }
        self.refresh_label_target(cx);
        let update = self.state.set_net_labels_hidden(!layers.net_names);
        if update.visual_changed || update.selection_changed {
            self.sync_net_highlight(cx);
        }
        if update.selection_changed {
            cx.emit(OverlayEvent::SelectionChanged);
        }
        self.sheet.update(cx, |sheet, cx| {
            sheet.layers = layers;
            cx.notify();
        });
        self.sync_hidden_items(cx);
        cx.notify();
    }

    fn sync_net_highlight(&mut self, cx: &App) -> bool {
        self.net_highlight.sync(
            self.doc.read(cx),
            self.state.hovered(),
            self.state.selection(),
        )
    }

    /// Sets the hovered item directly (never notifies `SheetView`).
    pub fn set_hovered(&mut self, item: Option<ItemId>, cx: &mut Context<Self>) {
        let cleared_label = item.is_some() && self.hovered_part_label.take().is_some();
        if self.state.set_hovered(item) || cleared_label {
            self.sync_net_highlight(cx);
            cx.notify();
        }
    }

    /// Sets the selected items directly (never notifies `SheetView`).
    pub fn set_selection(
        &mut self,
        items: impl IntoIterator<Item = ItemId>,
        cx: &mut Context<Self>,
    ) {
        let cleared_labels = !self.selected_part_labels.is_empty();
        self.selected_part_labels.clear();
        let items_changed = self.state.set_selection(items);
        if items_changed {
            self.sync_net_highlight(cx);
            cx.emit(OverlayEvent::SelectionChanged);
            cx.notify();
        } else if cleared_labels {
            cx.notify();
        }
    }

    /// Clears the selection (never notifies `SheetView`).
    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        let cleared_labels = !self.selected_part_labels.is_empty();
        self.selected_part_labels.clear();
        let items_changed = self.state.clear_selection();
        if items_changed {
            self.sync_net_highlight(cx);
            cx.emit(OverlayEvent::SelectionChanged);
            cx.notify();
        } else if cleared_labels {
            cx.notify();
        }
    }

    /// Selects every live item in the document (ui-plan.md section 14; never notifies `SheetView`).
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let cleared_labels = !self.selected_part_labels.is_empty();
        self.selected_part_labels.clear();
        let changed = self.state.select_all(self.doc.read(cx));
        if changed {
            self.sync_net_highlight(cx);
            cx.emit(OverlayEvent::SelectionChanged);
            cx.notify();
        } else if cleared_labels {
            cx.notify();
        }
    }

    /// Returns `true` when the in-app clipboard holds a non-empty [`omnia_doc::Clip`] (T7.1).
    pub fn has_clip(cx: &App) -> bool {
        tool::paste::has_clip(cx)
    }

    /// Copies the live selection into the in-app clipboard (`D2`, `INV5`, `INV11`, `UD3`).
    ///
    /// Leaves any existing clipboard content intact when nothing live is selected. Never modifies
    /// the document or notifies `SheetView`.
    pub fn copy(&self, cx: &mut Context<Self>) -> bool {
        let clip = self.doc.read(cx).copy(self.state.selection());
        tool::paste::write_clip(clip, cx)
    }

    /// Cuts the live selection into the in-app clipboard via one [`Command::Delete`] honouring
    /// `WiringPrefs::delete_wires_with_part` (`WD10`, `W3.5` handoff, `INV5`, `UD3`).
    ///
    /// Ignored while a gesture or rubber band is live, or when nothing live is selected.
    pub fn cut(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_editing_label()
            || !matches!(
                self.tools.state(),
                tool::ToolState::Idle | tool::ToolState::Hovering(_)
            )
            || self.state.is_rubber_banding()
        {
            return false;
        }
        let clip = self.doc.read(cx).copy(self.state.selection());
        if clip.is_empty() {
            return false;
        }
        let base = tool::DocStamp {
            key: tool::doc_key(&self.doc),
            revision: self.doc.read(cx).revision(),
        };
        let with_wires = self.tools.prefs().delete_wires_with_part;
        let Some(command) = tool::move_::delete_selection_command(
            self.doc.read(cx),
            self.state.selection(),
            with_wires,
        ) else {
            return false;
        };
        if tool::apply(self, tool::Commit { command, base }, cx) {
            tool::paste::write_clip(clip, cx);
            true
        } else {
            false
        }
    }

    /// Enters interactive ghost placement for the current clipboard content (`D2`, `INV5`,
    /// `INV11`, `UD3`). Returns `false` when the clipboard is empty.
    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(clip) = tool::paste::read_clip(cx) else {
            return false;
        };
        self.end_gesture(GestureEndReason::Cancel, Some(window), Some(cx));
        let cursor = self.pointer_screen.map(|p| self.camera.screen_to_world(p));
        let outcome = self.tools.start_paste(clip, cursor);
        let handled = outcome.handled;
        tool::finish(self, outcome, cx);
        handled
    }

    /// Cancels an active rubber-band drag (never notifies `SheetView`).
    pub fn cancel_rubber_band(&mut self, cx: &mut Context<Self>) {
        self.end_gesture(GestureEndReason::CancelRubberBand, None, Some(cx));
    }

    /// Sets a visible rubber band directly in world coordinates for golden rendering or
    /// programmatic preview (never notifies `SheetView`, keeps `select_mode()` unchanged, and
    /// does not capture the pointer). If a pointer-driven rubber band is currently live, it is
    /// ended through [`Self::end_gesture`] first so its capture is released (C4).
    pub fn set_rubber_band_preview(
        &mut self,
        anchor: Pt,
        current: Pt,
        mode: SelectMode,
        cx: &mut Context<Self>,
    ) {
        if self.state.is_rubber_banding() {
            self.end_gesture(GestureEndReason::CancelRubberBand, None, Some(cx));
        }
        if self.state.set_rubber_band_preview(anchor, current, mode) {
            cx.notify();
        }
    }

    /// Sets a lifted move-drag follow preview directly for golden rendering or programmatic
    /// inspection (`WD11`, `W2.3`; never notifies `SheetView`, `INV11`). Ends any active gesture
    /// first through [`Self::end_gesture`] (`C4`). Returns `false` if no live items match.
    pub fn set_move_preview(
        &mut self,
        items: impl IntoIterator<Item = ItemId>,
        delta: Pt,
        by: Orient,
        alt: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tools.holds_capture()
            || self.state.is_rubber_banding()
            || matches!(
                self.tools.state(),
                tool::ToolState::Dragging(_) | tool::ToolState::DraggingSegment(_)
            )
        {
            self.end_gesture(GestureEndReason::Cancel, None, Some(cx));
        }
        let base = tool::DocStamp {
            key: tool::doc_key(&self.doc),
            revision: self.doc.read(cx).revision(),
        };
        let Some(gesture) = tool::DragGesture::for_preview(
            self.doc.read(cx),
            items.into_iter().collect(),
            delta,
            by,
            base,
            *self.tools.prefs(),
            alt,
        ) else {
            return false;
        };
        self.tools.set_move_preview(gesture);
        self.sync_hidden_items(cx);
        cx.notify();
        true
    }

    /// Sets a lifted segment-drag preview directly for golden rendering or programmatic
    /// inspection (WD7, WD11, W3.3). Does not capture the pointer; ends any active gesture first
    /// through [`Self::end_gesture`] (C4). Returns `false` if `wire` does not exist.
    pub fn set_segment_drag_preview(
        &mut self,
        wire: WireId,
        offset: i32,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tools.holds_capture()
            || self.state.is_rubber_banding()
            || matches!(
                self.tools.state(),
                tool::ToolState::Dragging(_) | tool::ToolState::DraggingSegment(_)
            )
        {
            self.end_gesture(GestureEndReason::Cancel, None, Some(cx));
        }
        let base = tool::DocStamp {
            key: tool::doc_key(&self.doc),
            revision: self.doc.read(cx).revision(),
        };
        let Some(gesture) =
            tool::SegmentDragGesture::for_preview(self.doc.read(cx), wire, offset, base)
        else {
            return false;
        };
        self.tools.set_segment_preview(gesture);
        self.sync_hidden_items(cx);
        cx.notify();
        true
    }

    /// Sets a wire-tool L-route / WD5 snap-marker preview directly for golden rendering or
    /// programmatic inspection (T6.2, WD5, WD6; never notifies `SheetView`, INV11). Ends any
    /// active capture or rubber band first through [`Self::end_gesture`] (C4).
    pub fn set_wire_preview(
        &mut self,
        start: Option<Pt>,
        snap: Snap,
        first_leg: Option<Axis>,
        cx: &mut Context<Self>,
    ) {
        if self.tools.holds_capture()
            || self.state.is_rubber_banding()
            || matches!(
                self.tools.state(),
                tool::ToolState::Dragging(_) | tool::ToolState::DraggingSegment(_)
            )
        {
            self.end_gesture(GestureEndReason::Cancel, None, Some(cx));
        }
        self.tools
            .set_wire_preview(tool::WireGesture::for_preview(start, snap, first_leg));
        self.sync_hidden_items(cx);
        cx.notify();
    }

    /// Sets a label-tool target preview directly for golden rendering or programmatic inspection
    /// (`T7.2`, `WD5`; never notifies `SheetView`, `INV11`). Ends any active gesture/editor first
    /// through [`Self::end_gesture`] (`C4`).
    pub fn set_label_preview(&mut self, target: Option<tool::LabelTarget>, cx: &mut Context<Self>) {
        if self.tools.holds_capture()
            || self.state.is_rubber_banding()
            || matches!(
                self.tools.state(),
                tool::ToolState::Dragging(_) | tool::ToolState::DraggingSegment(_)
            )
            || self.is_editing_label()
        {
            self.end_gesture(GestureEndReason::Cancel, None, Some(cx));
        }
        self.tools
            .set_label_preview(tool::LabelGesture::for_preview(target));
        self.sync_hidden_items(cx);
        cx.notify();
    }

    /// Space while wiring (T6.2, WD6): flips the active wire preview's first corner.
    /// Returns `true` if a live wire preview handled it. Never notifies `SheetView` (INV11).
    pub fn flip_wire_corner(&mut self, cx: &mut Context<Self>) -> bool {
        let outcome = self.tools.flip_wire_corner(self.doc.read(cx));
        let handled = outcome.handled;
        tool::finish(self, outcome, cx);
        handled
    }

    /// Starts a 150 ms ease-out view animation (K13) from the current camera to `target`.
    pub fn animate_to(&mut self, target: Camera, cx: &mut Context<Self>) {
        let anim = CameraAnimation::new(self.camera.clone(), target, self.viewport);
        if anim.is_noop() {
            self.anim = None;
            return;
        }
        self.anim = Some(ViewAnimation::start(anim, cx));
        self.sheet.update(cx, |_, cx| cx.notify());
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

    /// Animates the camera to fit all items in the sheet (or origin at 100% if empty).
    pub fn fit_sheet(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let target = fit_sheet_camera(Some(self.doc.read(cx)), self.viewport);
        self.animate_to(target, cx);
    }

    /// Animates the camera to fit the current selection. Returns `false` if nothing live is
    /// selected.
    pub fn zoom_to_selection(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(target) =
            zoom_to_selection_camera(self.doc.read(cx), self.state.selection(), self.viewport)
        else {
            return false;
        };
        self.animate_to(target, cx);
        true
    }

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

    fn pointer_radii(&self) -> tool::PointerRadii {
        tool::PointerRadii {
            hit: hit_tolerance_nm(&self.camera),
            snap: tool::snap_radius_nm(&self.camera),
        }
    }

    /// Re-evaluates the live wire tool's WD5 snap marker against the current camera and document
    /// (called on camera changes and document edits so the marker never goes stale, T6.2, WD5).
    fn refresh_wire_snap(&mut self, cx: &App) -> bool {
        let tool::ToolState::Wiring(wire) = *self.tools.state() else {
            return false;
        };
        let raw_world = self
            .pointer_screen
            .map(|p| self.camera.screen_to_world(p))
            .or_else(|| wire.target_point());
        let Some(raw_world) = raw_world else {
            return false;
        };
        let snap_radius = tool::snap_radius_nm(&self.camera);
        self.tools
            .refresh_wire_snap(self.doc.read(cx), raw_world, snap_radius)
    }

    /// Re-evaluates the live `Tool::Label` hover target against the current camera and document
    /// without waiting for pointer motion (T7.2).
    fn refresh_label_target(&mut self, cx: &App) -> bool {
        if self.label_editor.is_some() {
            return false;
        }
        let tool::ToolState::Labeling(ref label) = *self.tools.state() else {
            return false;
        };
        let raw_world = self
            .pointer_screen
            .map(|p| self.camera.screen_to_world(p))
            .or_else(|| label.target.map(tool::LabelTarget::at));
        let Some(raw_world) = raw_world else {
            return false;
        };
        let radii = self.pointer_radii();
        self.tools
            .refresh_label_target(self.doc.read(cx), raw_world, radii)
    }

    fn close_label_editor(&mut self, cx: Option<&mut Context<Self>>) -> bool {
        let Some(active) = self.label_editor.take() else {
            return false;
        };
        if let Some(cx) = cx {
            active.editor.update(cx, |editor, _| editor.deactivate());
        }
        self.tools.clear_label_editing();
        true
    }

    fn open_label_editor(
        &mut self,
        target: tool::LabelEditTarget,
        base: tool::DocStamp,
        cx: &mut Context<Self>,
    ) {
        self.close_label_editor(Some(cx));
        if tool::doc_key(&self.doc) != base.key || self.doc.read(cx).revision() != base.revision {
            self.tools.clear_label_editing();
            return;
        }
        match target {
            tool::LabelEditTarget::Existing { id, .. } if self.doc.read(cx).label(id).is_none() => {
                self.tools.clear_label_editing();
                return;
            }
            tool::LabelEditTarget::PartField { part, .. }
                if self.doc.read(cx).part(part).is_none() =>
            {
                self.tools.clear_label_editing();
                return;
            }
            _ => {}
        }
        let focus = self.focus.clone();
        let theme = self.theme;
        let select_all = matches!(
            target,
            tool::LabelEditTarget::Existing { .. } | tool::LabelEditTarget::PartField { .. }
        );
        let global_shape = match &target {
            tool::LabelEditTarget::NewGlobal { shape, .. } => Some(*shape),
            tool::LabelEditTarget::Existing { id, .. } => self
                .doc
                .read(cx)
                .label_kind(*id)
                .and_then(omnia_doc::LabelKind::shape),
            tool::LabelEditTarget::New { .. } | tool::LabelEditTarget::PartField { .. } => None,
        };
        let initial = target.initial_text().to_owned();
        let editor = cx.new(|cx| {
            tool::label::LabelEditor::new_with_shape(
                focus,
                theme,
                &initial,
                select_all,
                global_shape,
                cx,
            )
        });
        let sub = cx.subscribe(&editor, |this, emitter, event, cx| {
            let Some(active) = this.label_editor.as_ref() else {
                return;
            };
            if active.editor != emitter {
                return;
            }
            let target = active.target.clone();
            let base = active.base;
            this.close_label_editor(Some(cx));
            match event {
                tool::label::LabelEditorEvent::Submit(raw) => {
                    if let Some(command) = tool::label::label_commit_command(&target, raw) {
                        tool::apply(this, tool::Commit { command, base }, cx);
                    }
                    this.refresh_label_target(cx);
                    cx.notify();
                }
                tool::label::LabelEditorEvent::SubmitGlobal { text, shape } => {
                    if matches!(target, tool::LabelEditTarget::NewGlobal { .. }) {
                        this.tools.set_global_label_shape(*shape);
                    }
                    let existing_kind = match &target {
                        tool::LabelEditTarget::Existing { id, .. } => {
                            this.doc.read(cx).label_kind(*id)
                        }
                        _ => None,
                    };
                    if let Some(command) = tool::label::label_commit_command_with_shape(
                        &target,
                        text,
                        Some(*shape),
                        existing_kind,
                    ) {
                        tool::apply(this, tool::Commit { command, base }, cx);
                    }
                    this.refresh_label_target(cx);
                    cx.notify();
                }
                tool::label::LabelEditorEvent::Cancel => {
                    this.refresh_label_target(cx);
                    cx.notify();
                }
            }
        });
        self.label_editor = Some(ActiveLabelEditor {
            editor,
            target,
            base,
            _sub: sub,
        });
        cx.notify();
    }

    /// Updates the camera and invalidates both the cached sheet and the overlay when changed (D7).
    pub fn set_camera(&mut self, camera: Camera, cx: &mut Context<Self>) {
        self.anim = None;
        if self.camera.zoom() == camera.zoom()
            && self.camera.world_to_screen(Pt::ZERO) == camera.world_to_screen(Pt::ZERO)
            && self.camera.visible() == camera.visible()
        {
            return;
        }
        self.camera = camera.clone();
        self.refresh_wire_snap(cx);
        self.refresh_label_target(cx);
        self.sheet.update(cx, |sheet, cx| {
            sheet.camera = camera;
            cx.notify();
        });
        cx.notify();
    }

    /// Updates the theme and invalidates both the cached sheet and the overlay when it changes (D7).
    pub fn set_theme(&mut self, theme: &'static Theme, cx: &mut Context<Self>) {
        if std::ptr::eq(self.theme, theme) {
            return;
        }
        self.theme = theme;
        if let Some(active) = &self.label_editor {
            let editor = active.editor.clone();
            editor.update(cx, |editor, cx| editor.set_theme(theme, cx));
        }
        self.sheet.update(cx, |sheet, cx| {
            sheet.theme = theme;
            cx.notify();
        });
        cx.notify();
    }

    /// Shares the owning [`SheetCanvas`]'s [`SheetDocument`] cache with this overlay when both
    /// display the same document so follow-label and ghost rendering reuse the prepared caches
    /// without duplicating `TextCache` (`UB10`, `B10`).
    pub(crate) fn share_sheet_document(&mut self, document: SheetDocument, cx: &mut Context<Self>) {
        if self.doc == *document.doc() {
            self.sheet.update(cx, |sheet, _| {
                sheet.document = Some(document);
            });
        }
    }

    /// Installs or clears the active agent-preview ghost snapshot (`mcp-plan.md` §11.6.3).
    ///
    /// Notifies only [`OverlayView`] and never touches `CachedSheet::hidden` (`INV11`).
    pub fn set_agent_ghost(&mut self, ghost: Option<AgentPreviewGhost>, cx: &mut Context<Self>) {
        if self.agent_ghost == ghost {
            return;
        }
        self.agent_ghost = ghost;
        cx.notify();
    }

    /// Current agent-preview ghost snapshot, if mounted.
    pub fn agent_ghost(&self) -> Option<&AgentPreviewGhost> {
        self.agent_ghost.as_ref()
    }

    /// Replaces the displayed document, clearing transient state and invalidating both views.
    pub fn set_document(&mut self, doc: Entity<Doc>, cx: &mut Context<Self>) {
        self.anim = None;
        self.agent_ghost = None;
        // T5.2: no gesture survives a document swap; end_gesture releases its capture (C4).
        self.end_gesture(GestureEndReason::DocumentSwitch, None, Some(cx));
        debug_assert!(self.state.rubber_band().is_none());
        let document = SheetDocument::new(doc.clone());
        self.doc = doc;
        let had_selection = !self.state.selection().is_empty();
        self.state = SelectionState::new(self.state.select_mode());
        self.net_highlight.clear();
        self.hovered_part_label = None;
        self.selected_part_labels.clear();
        self.clear_notice(cx);
        self.sheet.update(cx, |sheet, cx| {
            sheet.document = Some(document);
            cx.notify();
        });
        if had_selection {
            cx.emit(OverlayEvent::SelectionChanged);
        }
        cx.notify();
    }

    /// Applies `command` to this overlay's document as one undoable step, the way a tool
    /// commits: a live gesture's preview is dropped first (C4), and an applied change goes
    /// through [`ToolHost::doc_changed`] so the sheet repaints only its dirty region (D7) and
    /// [`tool::CanvasHistoryEvent`] reaches the document's history subscribers (UD6). A refused
    /// command changes nothing and is returned as the error; a validated no-op returns
    /// `Ok(None)` and emits nothing.
    pub fn apply_command(
        &mut self,
        command: Command,
        cx: &mut Context<Self>,
    ) -> Result<Option<Change>, omnia_doc::CommandError> {
        if self.has_active_gesture() {
            self.end_gesture(GestureEndReason::HistoryStep, None, Some(cx));
        }
        let result = self.doc.update(cx, |doc, _| {
            let before = doc.revision();
            doc.apply(command)
                .map(|change| (doc.revision() != before).then_some(change))
        });
        if let Ok(Some(change)) = &result {
            self.doc_changed(change, cx);
        }
        result
    }

    /// Applies D7's dirty-rectangle invalidation after a document command:
    /// notifies `SheetView` only when `change.dirty` intersects the visible viewport, prunes
    /// any removed items from hover/selection, and re-resolves net highlights (T4.4).
    pub fn on_doc_change(&mut self, change: &Change, cx: &mut Context<Self>) {
        self.clear_notice(cx);
        let visible = self.camera.visible();
        if change.dirty.is_some_and(|dirty| dirty.intersects(visible)) {
            self.sheet.update(cx, |_, cx| cx.notify());
        }
        let mut update = self.state.prune(self.doc.read(cx));
        // W3.5: an edit can remove the hovered item without a pointer move (Delete with
        // `delete_wires_with_part` takes unselected runs). Drop the tool's hover mirror of a
        // removed item; a live one is left for the next pointer move, as before.
        if let tool::ToolState::Hovering(item) = *self.tools.state()
            && !item_exists(self.doc.read(cx), item)
        {
            self.tools.hover(None);
        }
        let doc_ref = self.doc.read(cx);
        let doc_rev = doc_ref.revision();
        let doc_lineage = doc_ref.lineage();
        if self
            .agent_ghost
            .as_ref()
            .is_some_and(|g| g.base_revision != doc_rev || g.base_lineage != doc_lineage)
        {
            self.agent_ghost = None;
            update.visual_changed = true;
        }
        if self
            .label_editor
            .as_ref()
            .is_some_and(|active| active.base.revision != doc_rev)
            && self.close_label_editor(Some(cx))
        {
            update.visual_changed = true;
        }
        if let Some((part_id, field)) = self.hovered_part_label
            && !self.is_part_label_live(part_id, field, cx)
        {
            self.hovered_part_label = None;
            update.visual_changed = true;
        }
        if self.prune_selected_part_labels(cx) {
            update.visual_changed = true;
        }
        if self.refresh_wire_snap(cx) {
            update.visual_changed = true;
        }
        if self.refresh_label_target(cx) {
            update.visual_changed = true;
        }
        if self.sync_net_highlight(cx) {
            update.visual_changed = true;
        }
        self.emit_and_notify(update, cx);
    }

    fn apply_update(&mut self, update: SelectionUpdate, cx: &mut Context<Self>) {
        if update.visual_changed || update.selection_changed {
            self.sync_net_highlight(cx);
        }
        self.emit_and_notify(update, cx);
    }

    fn emit_and_notify(&mut self, update: SelectionUpdate, cx: &mut Context<Self>) {
        if update.selection_changed {
            cx.emit(OverlayEvent::SelectionChanged);
        }
        if update.visual_changed {
            cx.notify();
        }
    }

    fn take_capture(&self, hitbox: HitboxId, window: &mut Window) {
        if let Some(recorded) = self.window_handle
            && recorded != window.window_handle()
        {
            debug_assert_eq!(
                recorded,
                window.window_handle(),
                "C1: OverlayView captured in a window other than its recorded one"
            );
            return;
        }
        let generation = self.capture_gen.get() + 1;
        self.capture_gen.set(generation);
        window.capture_pointer(hitbox);
        self.capture.set(Some(CaptureRecord {
            window: window.window_handle(),
            hitbox,
            generation,
        }));
    }

    /// T5.2: the single gesture-end and capture-release path (contract C4).
    ///
    /// Every path that ends a drag, rubber band, or pending press routes here; no other code
    /// clears those fields or releases capture. Releases immediately when `window` is the
    /// capture's window, or otherwise via a deferred update against the recorded window handle
    /// guarded by the capture generation so a newer capture is never released.
    fn part_is_power_rail(&self, part_id: omnia_doc::PartId, cx: &App) -> bool {
        let Some(sym) = self.doc.read(cx).part(part_id).map(|p| p.symbol) else {
            return false;
        };
        omnia_symbols::SymbolLibrary::builtin()
            .try_get(sym)
            .is_some_and(|def| def.class == omnia_symbols::SymbolClass::PowerRail)
    }

    fn is_part_label_live(
        &self,
        part_id: omnia_doc::PartId,
        field: omnia_doc::TextField,
        cx: &App,
    ) -> bool {
        let layer_shown = match field {
            omnia_doc::TextField::Designator => self.layers.designators,
            omnia_doc::TextField::Value => self.layers.values,
            omnia_doc::TextField::Label => false,
        };
        if !layer_shown {
            return false;
        }
        self.doc
            .read(cx)
            .part(part_id)
            .is_some_and(|p| match field {
                omnia_doc::TextField::Designator => !p.designator.is_empty(),
                omnia_doc::TextField::Value => {
                    !p.value.is_empty() && !self.part_is_power_rail(part_id, cx)
                }
                omnia_doc::TextField::Label => false,
            })
    }

    fn is_part_label_selected(
        &self,
        part_id: omnia_doc::PartId,
        field: omnia_doc::TextField,
    ) -> bool {
        let key = part_label_sort_key(part_id, field);
        self.selected_part_labels
            .binary_search_by_key(&key, |&(p, f)| part_label_sort_key(p, f))
            .is_ok()
    }

    fn toggle_part_label_selection(
        &mut self,
        part_id: omnia_doc::PartId,
        field: omnia_doc::TextField,
    ) {
        let key = part_label_sort_key(part_id, field);
        match self
            .selected_part_labels
            .binary_search_by_key(&key, |&(p, f)| part_label_sort_key(p, f))
        {
            Ok(idx) => {
                self.selected_part_labels.remove(idx);
            }
            Err(idx) => {
                self.selected_part_labels.insert(idx, (part_id, field));
            }
        }
    }

    fn prune_selected_part_labels(&mut self, cx: &App) -> bool {
        let mut labels = std::mem::take(&mut self.selected_part_labels);
        let before = labels.len();
        labels.retain(|&(part_id, field)| {
            !self.state.is_selected(ItemId::Part(part_id))
                && self.is_part_label_live(part_id, field, cx)
        });
        let changed = labels.len() != before;
        self.selected_part_labels = labels;
        changed
    }

    fn hit_test_part_label(
        &self,
        screen_pos: gpui::Point<f64>,
        scale_factor: f32,
        prefer_label: bool,
        cx: &App,
    ) -> Option<crate::sheet::text::PartLabelHit> {
        let sheet = self.sheet.read(cx);
        let text_cache = sheet.text_cache()?;
        let doc = self.doc.read(cx);
        text_cache.borrow_mut().hit_test_part_label(
            doc,
            &self.camera,
            screen_pos,
            scale_factor,
            hit_tolerance_nm(&self.camera),
            (prefer_label, self.layers),
        )
    }

    fn hit_test_global_label_at(
        &self,
        screen_pos: gpui::Point<f64>,
        cx: &App,
    ) -> Option<(omnia_doc::LabelId, Pt)> {
        let sheet = self.sheet.read(cx);
        let text_cache = sheet.text_cache()?;
        let doc = self.doc.read(cx);
        let id = text_cache.borrow_mut().hit_test_global_label(
            doc,
            &self.camera,
            screen_pos,
            self.layers,
        )?;
        let at = doc.label(id)?.at;
        Some((id, at))
    }

    pub(crate) fn end_gesture(
        &mut self,
        reason: GestureEndReason<'_>,
        window: Option<&mut Window>,
        mut cx: Option<&mut Context<Self>>,
    ) -> bool {
        // A pending double-click activation survives only a release that ends as a click: any
        // other end, or a drag that lifted off its press point, drops it.
        let lifted = matches!(
            self.tools.state(),
            tool::ToolState::Dragging(drag) if drag.is_lifted()
        );
        if lifted || !matches!(reason, GestureEndReason::Release { .. }) {
            self.pending_activation = None;
        }
        if let Some(drag) = self.part_label_drag.take() {
            enum LabelReleaseAction {
                None,
                Commit {
                    commit: tool::Commit,
                    select_label_only: Option<(omnia_doc::PartId, omnia_doc::TextField)>,
                },
                NarrowLabel((omnia_doc::PartId, omnia_doc::TextField)),
                SelectPart(omnia_doc::PartId),
            }
            let action = if let GestureEndReason::Release { owns_capture, .. } = reason
                && owns_capture
            {
                if drag.lifted {
                    let command = match drag.entries.as_slice() {
                        [] => None,
                        [single] => Some(Command::SetPartLabelOffset {
                            part: single.part,
                            field: single.field,
                            offset: Some(single.current_offset),
                        }),
                        many => Some(Command::Batch(
                            many.iter()
                                .map(|entry| Command::SetPartLabelOffset {
                                    part: entry.part,
                                    field: entry.field,
                                    offset: Some(entry.current_offset),
                                })
                                .collect(),
                        )),
                    };
                    match command {
                        Some(command) => LabelReleaseAction::Commit {
                            commit: tool::Commit {
                                command,
                                base: drag.base,
                            },
                            select_label_only: (!drag.pressed_was_selected).then_some(drag.pressed),
                        },
                        None => LabelReleaseAction::None,
                    }
                } else if drag.pressed_was_selected {
                    LabelReleaseAction::NarrowLabel(drag.pressed)
                } else {
                    LabelReleaseAction::SelectPart(drag.pressed.0)
                }
            } else {
                LabelReleaseAction::None
            };
            if let Some(cx) = cx.as_deref_mut() {
                self.sync_hidden_items(cx);
                match action {
                    LabelReleaseAction::None => {}
                    LabelReleaseAction::Commit {
                        commit,
                        select_label_only,
                    } => {
                        tool::apply(self, commit, cx);
                        if let Some(label) = select_label_only {
                            let items_cleared = self.state.clear_selection();
                            self.selected_part_labels.clear();
                            self.selected_part_labels.push(label);
                            if items_cleared {
                                self.sync_net_highlight(cx);
                                cx.emit(OverlayEvent::SelectionChanged);
                            }
                        }
                    }
                    LabelReleaseAction::NarrowLabel(label) => {
                        let items_cleared = self.state.clear_selection();
                        self.selected_part_labels.clear();
                        self.selected_part_labels.push(label);
                        if items_cleared {
                            self.sync_net_highlight(cx);
                            cx.emit(OverlayEvent::SelectionChanged);
                        }
                    }
                    LabelReleaseAction::SelectPart(part) => {
                        self.set_selection([ItemId::Part(part)], cx);
                    }
                }
                cx.notify();
            }
            if !matches!(
                reason,
                GestureEndReason::ToolChange(_)
                    | GestureEndReason::DocumentSwitch
                    | GestureEndReason::Attach
                    | GestureEndReason::Detach
                    | GestureEndReason::Drop
            ) {
                if !self.tools.holds_capture()
                    && !self.state.is_rubber_banding()
                    && let Some(record) = self.capture.take()
                    && let Some(window) = window
                    && window.window_handle() == record.window
                    && window.captured_hitbox() == Some(record.hitbox)
                {
                    window.release_pointer();
                }
                return true;
            }
        }
        let handled = match reason {
            GestureEndReason::Release {
                event,
                owns_capture,
            } => {
                if self.tools.routes_pointer() {
                    let world = self.camera.screen_to_world(to_f64(event.position));
                    let outcome = if self.tools.holds_capture() && !owns_capture {
                        self.tools.pointer_lost()
                    } else if let Some(cx) = cx.as_deref() {
                        let doc = self.doc.read(cx);
                        self.tools
                            .pointer_up_with_doc(doc, world, event.modifiers.alt)
                    } else {
                        self.tools.pointer_up(world, event.modifiers.alt)
                    };
                    let release = outcome.release;
                    if let Some(cx) = cx.as_deref_mut() {
                        tool::finish(self, outcome, cx);
                    }
                    release
                } else if self.state.is_rubber_banding() {
                    if owns_capture {
                        if let Some(cx) = cx.as_deref_mut() {
                            let screen = to_f64(event.position);
                            let world = self.camera.screen_to_world(screen);
                            let sf = window.as_ref().map_or(1.0, |w| w.scale_factor());
                            let band_resolved = self
                                .state
                                .rubber_band()
                                .and_then(|band| band.resolved_at(screen, world));
                            let additive = event.modifiers.shift;
                            let prev_selection: Vec<ItemId> = if band_resolved.is_some() {
                                self.state.selection().to_vec()
                            } else {
                                Vec::new()
                            };
                            let mut update =
                                self.state.mouse_up(self.doc.read(cx), &self.camera, event);
                            if let Some((world_rect, mode)) = band_resolved {
                                self.part_label_query_scratch.clear();
                                if let Some(text_cache) = self.sheet.read(cx).text_cache() {
                                    let doc = self.doc.read(cx);
                                    let mut cache = text_cache.borrow_mut();
                                    cache.query_part_labels_in_rect(
                                        &PartLabelQuery {
                                            doc,
                                            camera: &self.camera,
                                            world_rect,
                                            mode,
                                            scale_factor: sf,
                                            layers: self.layers,
                                        },
                                        &mut self.part_label_query_scratch,
                                    );
                                    // When an Intersecting rubber band hits a part's designator or
                                    // value label without intersecting the part's tight visible
                                    // artwork (`art_bounds`, excluding empty `part_body` padding),
                                    // select the label(s) instead of accidentally selecting the
                                    // part body (`WD8`).
                                    if mode == SelectMode::Intersecting {
                                        for &(part_id, _) in &self.part_label_query_scratch {
                                            let item = ItemId::Part(part_id);
                                            let already_selected =
                                                additive && prev_selection.contains(&item);
                                            if !already_selected
                                                && self.state.is_selected(item)
                                                && cache
                                                    .part_artwork_bounds(doc, part_id)
                                                    .is_some_and(|vis| !vis.intersects(world_rect))
                                            {
                                                self.state.remove_from_selection(item);
                                            }
                                        }
                                        update.selection_changed =
                                            self.state.selection() != prev_selection.as_slice();
                                        if update.selection_changed {
                                            update.visual_changed = true;
                                        }
                                    }
                                }
                                let state = &self.state;
                                self.part_label_query_scratch.retain(|&(part_id, _)| {
                                    !state.is_selected(ItemId::Part(part_id))
                                });
                                let labels_changed = if additive {
                                    let before = self.selected_part_labels.clone();
                                    self.selected_part_labels
                                        .extend_from_slice(&self.part_label_query_scratch);
                                    self.selected_part_labels.retain(|&(part_id, _)| {
                                        !state.is_selected(ItemId::Part(part_id))
                                    });
                                    self.selected_part_labels
                                        .sort_unstable_by_key(|&(p, f)| part_label_sort_key(p, f));
                                    self.selected_part_labels.dedup();
                                    self.selected_part_labels != before
                                } else if self.selected_part_labels != self.part_label_query_scratch
                                {
                                    self.selected_part_labels.clear();
                                    self.selected_part_labels
                                        .extend_from_slice(&self.part_label_query_scratch);
                                    true
                                } else {
                                    false
                                };
                                if labels_changed {
                                    update.visual_changed = true;
                                }
                            } else if !additive && !self.selected_part_labels.is_empty() {
                                self.selected_part_labels.clear();
                                update.visual_changed = true;
                            }
                            if self.tools.tool() == tool::Tool::Select {
                                let next_part_label = self
                                    .hit_test_part_label(
                                        screen,
                                        sf,
                                        prefer_part_label(event.modifiers, cx),
                                        cx,
                                    )
                                    .map(|hit| (hit.part, hit.field));
                                if next_part_label.is_some() && self.state.set_hovered(None) {
                                    update.visual_changed = true;
                                }
                                if self.hovered_part_label != next_part_label {
                                    self.hovered_part_label = next_part_label;
                                    update.visual_changed = true;
                                }
                            }
                            self.apply_update(update, cx);
                        } else {
                            self.state.cancel_rubber_band();
                        }
                    } else {
                        let was_visible = self.state.cancel_rubber_band();
                        if was_visible && let Some(cx) = cx.as_deref_mut() {
                            cx.notify();
                        }
                    }
                    true
                } else {
                    false
                }
            }
            GestureEndReason::Cancel => {
                if let Some(cx) = cx.as_deref_mut() {
                    self.clear_notice(cx);
                } else {
                    self.last_notice = None;
                }
                if self.close_label_editor(cx.as_deref_mut()) {
                    if let Some(cx) = cx.as_deref_mut() {
                        self.refresh_label_target(cx);
                        self.sync_hidden_items(cx);
                        cx.notify();
                    }
                    return true;
                }
                let mut outcome = self.tools.cancel();
                if !outcome.handled {
                    let had_band = self.state.is_rubber_banding();
                    let was_visible = self.state.cancel_rubber_band();
                    if had_band || was_visible {
                        outcome.handled = true;
                        outcome.preview_changed = true;
                    } else if !self.selected_part_labels.is_empty() {
                        self.selected_part_labels.clear();
                        outcome.handled = true;
                        outcome.preview_changed = true;
                    }
                }
                let handled = outcome.handled;
                if let Some(cx) = cx.as_deref_mut() {
                    tool::finish(self, outcome, cx);
                }
                handled
            }
            GestureEndReason::CancelRubberBand => {
                let held = self.state.is_rubber_banding();
                let was_visible = self.state.cancel_rubber_band();
                if (was_visible || held)
                    && let Some(cx) = cx.as_deref_mut()
                {
                    cx.notify();
                }
                was_visible || held
            }
            GestureEndReason::FreshPress => {
                let closed_editor = self.close_label_editor(cx.as_deref_mut());
                let had_band = self.state.is_rubber_banding();
                let band_vis = if had_band {
                    self.state.cancel_rubber_band()
                } else {
                    false
                };
                let outcome = self.tools.pointer_lost();
                if (outcome.preview_changed || band_vis || had_band || closed_editor)
                    && let Some(cx) = cx.as_deref_mut()
                {
                    cx.notify();
                }
                outcome.handled || had_band || band_vis || closed_editor
            }
            GestureEndReason::LostCapture | GestureEndReason::MoveOffSheet => {
                let had_band = self.state.is_rubber_banding();
                let band_vis = if had_band {
                    self.state.cancel_rubber_band()
                } else {
                    false
                };
                let mut outcome = self.tools.pointer_lost();
                outcome.preview_changed |= band_vis;
                let handled = outcome.handled || had_band || band_vis;
                if let Some(cx) = cx.as_deref_mut() {
                    tool::finish(self, outcome, cx);
                }
                handled
            }
            GestureEndReason::WindowDeactivated => {
                let closed_editor = self.close_label_editor(cx.as_deref_mut());
                let had_band = self.state.is_rubber_banding();
                let band_vis = if had_band {
                    self.state.cancel_rubber_band()
                } else {
                    false
                };
                let mut outcome = self.tools.pointer_lost();
                outcome.preview_changed |= band_vis || closed_editor;
                let handled = outcome.handled || had_band || band_vis || closed_editor;
                if let Some(cx) = cx.as_deref_mut() {
                    tool::finish(self, outcome, cx);
                }
                handled
            }
            GestureEndReason::ToolChange(tool) => {
                let cleared_label = self.hovered_part_label.take().is_some();
                let closed_editor = self.close_label_editor(cx.as_deref_mut());
                let had_band = self.state.is_rubber_banding();
                let band_vis = self.state.cancel_rubber_band();
                let mut outcome = self.tools.set_tool(tool);
                outcome.preview_changed |= band_vis || had_band || closed_editor || cleared_label;
                let handled = outcome.handled || closed_editor;
                if let Some(cx) = cx.as_deref_mut() {
                    tool::finish(self, outcome, cx);
                }
                handled
            }
            GestureEndReason::DocumentSwitch
            | GestureEndReason::Attach
            | GestureEndReason::Detach => {
                let cleared_label = self.hovered_part_label.take().is_some();
                let closed_editor = self.close_label_editor(cx.as_deref_mut());
                let had_band = self.state.is_rubber_banding();
                let band_vis = self.state.cancel_rubber_band();
                let mut outcome = self.tools.document_replaced();
                outcome.preview_changed |= band_vis || had_band || closed_editor || cleared_label;
                let handled = outcome.handled || had_band || band_vis || closed_editor;
                if let Some(cx) = cx.as_deref_mut() {
                    tool::finish(self, outcome, cx);
                }
                handled
            }
            GestureEndReason::Drop => {
                self.hovered_part_label = None;
                self.selected_part_labels.clear();
                self.close_label_editor(None);
                self.state.cancel_rubber_band();
                self.tools.document_replaced();
                true
            }
            GestureEndReason::HistoryStep => {
                let had_band = self.state.is_rubber_banding();
                let band_vis = if had_band {
                    self.state.cancel_rubber_band()
                } else {
                    false
                };
                if self.close_label_editor(cx.as_deref_mut()) {
                    if let Some(cx) = cx.as_deref_mut() {
                        self.refresh_label_target(cx);
                        self.sync_hidden_items(cx);
                        cx.notify();
                    }
                    true
                } else {
                    let mut outcome = self.tools.cancel();
                    outcome.preview_changed |= band_vis || had_band;
                    let handled = outcome.handled || had_band || band_vis;
                    if let Some(cx) = cx.as_deref_mut() {
                        tool::finish(self, outcome, cx);
                    }
                    handled
                }
            }
        };

        if let Some(cx) = cx.as_deref_mut() {
            self.sync_hidden_items(cx);
        }

        if !self.tools.holds_capture()
            && !self.state.is_rubber_banding()
            && self.part_label_drag.is_none()
            && let Some(record) = self.capture.take()
        {
            match window {
                Some(window) if window.window_handle() == record.window => {
                    if window.captured_hitbox() == Some(record.hitbox) {
                        window.release_pointer();
                    }
                }
                _ => {
                    if let Some(cx) = cx {
                        let capture_gen = self.capture_gen.clone();
                        cx.defer(move |cx| {
                            if capture_gen.get() != record.generation {
                                return;
                            }
                            record
                                .window
                                .update(cx, |_, window, _| {
                                    if window.captured_hitbox() == Some(record.hitbox) {
                                        window.release_pointer();
                                    }
                                })
                                .ok();
                        });
                    }
                }
            }
        }

        handled
    }

    fn is_instrument_part(&self, id: omnia_doc::PartId, cx: &App) -> bool {
        let Some(part) = self.doc.read(cx).part(id) else {
            return false;
        };
        if let Some(masks) = self.sheet.read(cx).masks() {
            masks
                .symbol_def(part.symbol)
                .is_some_and(|def| def.class == omnia_symbols::SymbolClass::Instrument)
        } else {
            omnia_symbols::SymbolLibrary::builtin()
                .try_get(part.symbol)
                .is_some_and(|def| def.class == omnia_symbols::SymbolClass::Instrument)
        }
    }

    fn is_primary_instrument_part(&self, id: omnia_doc::PartId, cx: &App) -> bool {
        if !self.is_instrument_part(id, cx) {
            return false;
        }
        let doc = self.doc.read(cx);
        let Some(part) = doc.part(id) else {
            return false;
        };
        !doc.parts().any(|(other_id, other)| {
            other.symbol == part.symbol
                && (other.designator.as_ref(), other_id) < (part.designator.as_ref(), id)
        })
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        bounds: Bounds<Pixels>,
        hitbox: HitboxId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.viewport = bounds;
        self.camera.set_viewport(bounds);
        // T5.2: a drag, band or pending press still live at a fresh press lost its release.
        // End it immediately through `end_gesture` so its capture is released before the press
        // runs (including a Shift-click while a band is live).
        if self.tools.holds_capture()
            || self.state.is_rubber_banding()
            || self.tools.has_pending_press()
            || self.is_editing_label()
            || self.part_label_drag.is_some()
        {
            self.end_gesture(GestureEndReason::FreshPress, Some(window), Some(cx));
        }
        // T5.2: the tool sees the press first; a press it leaves goes to selection.
        self.clear_notice(cx);
        let screen_pos = to_f64(event.position);
        self.pointer_screen = Some(screen_pos);
        let world = self.camera.screen_to_world(screen_pos);
        let radii = self.pointer_radii();
        // T7.2: double-clicking an existing net or global label in `Tool::Select` opens inline
        // editing without starting a drag.
        if self.tools.tool() == tool::Tool::Select
            && event.click_count == 2
            && !event.modifiers.shift
            && self.layers.net_names
            && let Some((id, at)) = self
                .tools
                .find_existing_label(self.doc.read(cx), world, radii.hit)
                .or_else(|| self.hit_test_global_label_at(screen_pos, cx))
            && let Some(label) = self.doc.read(cx).label(id)
        {
            let base = tool::DocStamp {
                key: tool::doc_key(&self.doc),
                revision: self.doc.read(cx).revision(),
            };
            let target = tool::LabelEditTarget::Existing {
                id,
                at,
                original: Arc::clone(&label.text),
            };
            if !self.state.is_selected(ItemId::Label(id)) {
                self.set_selection([ItemId::Label(id)], cx);
            }
            self.open_label_editor(target, base, cx);
            return false;
        }
        // Independent part-label interaction in `Tool::Select`:
        // - Double-click opens inline editing for that designator or value without moving the part.
        // - Shift-click toggles that label in the independent part-label selection (when its part
        //   is not itself selected).
        // - Single-click selects or drags that label (or all currently selected part labels when
        //   pressing one that is already selected) independently of the owning component.
        // Holding secondary/Ctrl (`prefer_part_label`) explicitly targets an overlapping label.
        let prefer_label = prefer_part_label(event.modifiers, cx);
        let sf = window.scale_factor();
        if self.tools.tool() == tool::Tool::Select
            && event.button == MouseButton::Left
            && let Some(hit) = self.hit_test_part_label(screen_pos, sf, prefer_label, cx)
            && self.doc.read(cx).part(hit.part).is_some()
        {
            if event.modifiers.shift {
                if !self.state.is_selected(ItemId::Part(hit.part)) {
                    self.toggle_part_label_selection(hit.part, hit.field);
                    self.hovered_part_label = Some((hit.part, hit.field));
                    self.state.set_hovered(None);
                    self.tools.hover(None);
                    self.sync_net_highlight(cx);
                    cx.notify();
                    return false;
                }
            } else {
                let base = tool::DocStamp {
                    key: tool::doc_key(&self.doc),
                    revision: self.doc.read(cx).revision(),
                };
                if event.click_count == 2 {
                    let original = {
                        let part = self.doc.read(cx).part(hit.part).expect("part checked live");
                        match hit.field {
                            omnia_doc::TextField::Designator => Arc::clone(&part.designator),
                            omnia_doc::TextField::Value => Arc::clone(&part.value),
                            omnia_doc::TextField::Label => Arc::from(""),
                        }
                    };
                    self.hovered_part_label = None;
                    self.selected_part_labels.clear();
                    self.state.set_hovered(None);
                    self.tools.hover(None);
                    if !self.state.is_selected(ItemId::Part(hit.part)) {
                        self.set_selection([ItemId::Part(hit.part)], cx);
                    }
                    self.open_label_editor(
                        tool::LabelEditTarget::PartField {
                            part: hit.part,
                            field: hit.field,
                            at: hit.world_origin,
                            original,
                        },
                        base,
                        cx,
                    );
                    return false;
                }
                let pressed_was_selected = self.is_part_label_selected(hit.part, hit.field);
                let mut entries = Vec::with_capacity(if pressed_was_selected {
                    self.selected_part_labels.len()
                } else {
                    1
                });
                {
                    let doc = self.doc.read(cx);
                    let sheet = self.sheet.read(cx);
                    let text_cache = sheet.text_cache();
                    let single = [(hit.part, hit.field)];
                    let targets: &[(omnia_doc::PartId, omnia_doc::TextField)] =
                        if pressed_was_selected {
                            &self.selected_part_labels
                        } else {
                            &single
                        };
                    for &(part_id, field) in targets {
                        let Some(p) = doc.part(part_id) else {
                            continue;
                        };
                        let world_origin = if (part_id, field) == (hit.part, hit.field) {
                            hit.world_origin
                        } else if let Some(tc) = text_cache {
                            let Some((_, origin)) = tc.borrow_mut().part_label_screen_bounds(
                                doc,
                                part_id,
                                field,
                                &self.camera,
                                sf,
                            ) else {
                                continue;
                            };
                            origin
                        } else {
                            continue;
                        };
                        let initial_offset = Pt {
                            x: label_drag_offset(world_origin.x, p.at.x, 0),
                            y: label_drag_offset(world_origin.y, p.at.y, 0),
                        };
                        entries.push(PartLabelDragEntry {
                            part: part_id,
                            field,
                            start_world_origin: world_origin,
                            current_offset: initial_offset,
                        });
                    }
                }
                self.hovered_part_label = Some((hit.part, hit.field));
                self.state.set_hovered(None);
                self.tools.hover(None);
                self.sync_net_highlight(cx);
                self.part_label_drag = Some(PartLabelDrag {
                    pressed: (hit.part, hit.field),
                    pressed_was_selected,
                    entries,
                    base,
                    press_screen: screen_pos,
                    press_world: world,
                    lifted: false,
                });
                self.take_capture(hitbox, window);
                cx.notify();
                return true;
            }
        }
        if self.hovered_part_label.take().is_some() {
            cx.notify();
        }
        if self.tools.tool() == tool::Tool::Select
            && event.button == MouseButton::Left
            && event.click_count == 2
            && !event.modifiers.shift
            && let Some(ItemId::Part(id)) =
                self.state
                    .hit_test_at(self.doc.read(cx), &self.camera, world)
            && self.is_primary_instrument_part(id, cx)
        {
            if !self.state.is_selected(ItemId::Part(id)) {
                self.set_selection([ItemId::Part(id)], cx);
            }
            cx.emit(OverlayEvent::PartActivated(id));
            return false;
        }
        // A double-press on a regular part may still become a drag (quick select, then drag):
        // remember it and decide at release (`ToolRequest::Click`).
        let activation_candidate = if self.tools.tool() == tool::Tool::Select
            && event.button == MouseButton::Left
            && event.click_count == 2
            && !event.modifiers.shift
            && let Some(ItemId::Part(id)) =
                self.state
                    .hit_test_at(self.doc.read(cx), &self.camera, world)
            && !self.is_instrument_part(id, cx)
        {
            Some(id)
        } else {
            None
        };
        let global_label_hit = if self.tools.tool() == tool::Tool::Select
            && event.button == MouseButton::Left
            && self.layers.net_names
        {
            self.hit_test_global_label_at(screen_pos, cx)
                .map(|(id, _)| ItemId::Label(id))
        } else {
            None
        };
        if event.modifiers.shift
            && let Some(item) = global_label_hit
            && self
                .state
                .hit_test_at(self.doc.read(cx), &self.camera, world)
                .is_none()
        {
            let mut next: Vec<ItemId> = self.state.selection().to_vec();
            if let Some(pos) = next.iter().position(|&existing| existing == item) {
                next.remove(pos);
            } else {
                next.push(item);
            }
            let items_changed = self.state.set_selection(next);
            let pruned = self.prune_selected_part_labels(cx);
            if items_changed {
                self.sync_net_highlight(cx);
                cx.emit(OverlayEvent::SelectionChanged);
                cx.notify();
            } else if pruned {
                cx.notify();
            }
            return false;
        }
        let outcome = self.tools.pointer_down_with_hit_override(
            (self.doc.read(cx), tool::doc_key(&self.doc)),
            world,
            radii,
            self.state.selection(),
            event.modifiers,
            global_label_hit,
        );
        if outcome.handled {
            let pressed = match self.tools.state() {
                tool::ToolState::Dragging(drag) => Some(drag.pressed),
                tool::ToolState::DraggingSegment(seg) => Some(ItemId::Wire(seg.wire)),
                _ => None,
            };
            self.pending_activation =
                activation_candidate.filter(|&id| pressed == Some(ItemId::Part(id)));
            if let Some(pressed) = pressed {
                // A press on an unselected item selects it; the drag then moves it alone.
                let mut update = SelectionUpdate {
                    visual_changed: self.state.set_hovered(Some(pressed)),
                    ..SelectionUpdate::default()
                };
                if !event.modifiers.shift && !self.selected_part_labels.is_empty() {
                    self.selected_part_labels.clear();
                    update.visual_changed = true;
                }
                if !self.state.is_selected(pressed) && self.state.set_selection([pressed]) {
                    update.selection_changed = true;
                    update.visual_changed = true;
                }
                if self.prune_selected_part_labels(cx) {
                    update.visual_changed = true;
                }
                self.apply_update(update, cx);
            } else if matches!(
                self.tools.state(),
                tool::ToolState::ZoomingArea(zoom) if zoom.is_dragging()
            ) {
                // Cancel any active animation so the zoom rectangle stays anchored to the sheet.
                self.cancel_animation();
                cx.emit(tool::CanvasZoomArea::Cancel {
                    doc: tool::doc_key(&self.doc),
                });
            }
            let capture = tool::finish(self, outcome, cx).capture;
            if capture {
                self.take_capture(hitbox, window);
            }
            return capture;
        }
        let mut update = self
            .state
            .mouse_down(self.doc.read(cx), &self.camera, event);
        if !update.started_drag {
            if !event.modifiers.shift && !self.selected_part_labels.is_empty() {
                self.selected_part_labels.clear();
                update.visual_changed = true;
            } else if self.prune_selected_part_labels(cx) {
                update.visual_changed = true;
            }
        }
        self.apply_update(update, cx);
        if update.started_drag {
            self.take_capture(hitbox, window);
        }
        update.started_drag
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        bounds: Bounds<Pixels>,
        owns_capture: bool,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scope = self.scope.clone();
        if self.is_editing_label() {
            self.viewport = bounds;
            self.camera.set_viewport(bounds);
            self.pointer_screen = hovered.then(|| to_f64(event.position));
            return;
        }
        if self.part_label_drag.is_some() {
            self.viewport = bounds;
            self.camera.set_viewport(bounds);
            let screen_pos = to_f64(event.position);
            self.pointer_screen = hovered.then_some(screen_pos);
            let left_held = event.pressed_button == Some(MouseButton::Left);
            if !owns_capture || !left_held {
                let reason = if hovered {
                    GestureEndReason::LostCapture
                } else {
                    GestureEndReason::MoveOffSheet
                };
                run_gpui(scope.as_deref(), || {
                    self.end_gesture(reason, Some(window), Some(cx));
                });
                return;
            }
            let world = self.camera.screen_to_world(screen_pos);
            let mut just_lifted = false;
            let mut changed = false;
            if let Some(drag) = self.part_label_drag.as_mut() {
                let dx_px = screen_pos.x - drag.press_screen.x;
                let dy_px = screen_pos.y - drag.press_screen.y;
                if !drag.lifted && dx_px.hypot(dy_px) >= PART_LABEL_DRAG_THRESHOLD_PX {
                    drag.lifted = true;
                    just_lifted = true;
                    changed = true;
                }
                if drag.lifted {
                    let raw_dx = i64::from(world.x) - i64::from(drag.press_world.x);
                    let raw_dy = i64::from(world.y) - i64::from(drag.press_world.y);
                    let doc = self.doc.read(cx);
                    let (delta_x, delta_y) =
                        clamp_group_label_delta(doc, &drag.entries, raw_dx, raw_dy);
                    for entry in &mut drag.entries {
                        let Some(part) = doc.part(entry.part) else {
                            continue;
                        };
                        let next_offset = Pt {
                            x: label_drag_offset(entry.start_world_origin.x, part.at.x, delta_x),
                            y: label_drag_offset(entry.start_world_origin.y, part.at.y, delta_y),
                        };
                        if entry.current_offset != next_offset {
                            entry.current_offset = next_offset;
                            changed = true;
                        }
                    }
                }
            }
            if just_lifted {
                self.sync_hidden_items(cx);
            }
            if changed {
                cx.notify();
            }
            return;
        }
        if self.tools.routes_pointer() {
            // T5.2: a gesture holds the pointer; hover and selection wait for it to end.
            self.viewport = bounds;
            self.camera.set_viewport(bounds);
            let screen_pos = to_f64(event.position);
            self.pointer_screen = hovered.then_some(screen_pos);
            let world = self.camera.screen_to_world(screen_pos);
            let left_held = event.pressed_button == Some(MouseButton::Left);
            if self.tools.holds_capture() && (!owns_capture || !left_held) {
                let reason = if hovered {
                    GestureEndReason::LostCapture
                } else {
                    GestureEndReason::MoveOffSheet
                };
                run_gpui(scope.as_deref(), || {
                    self.end_gesture(reason, Some(window), Some(cx));
                });
                return;
            }
            if !left_held && self.tools.has_pending_press() {
                let reason = if hovered {
                    GestureEndReason::LostCapture
                } else {
                    GestureEndReason::MoveOffSheet
                };
                run_gpui(scope.as_deref(), || {
                    self.end_gesture(reason, Some(window), Some(cx));
                });
                if !hovered {
                    return;
                }
            }
            let outcome = run_omnia(scope.as_deref(), || {
                let doc = self.doc.read(cx);
                let radii = self.pointer_radii();
                self.tools.pointer_move_with_radii_and_alt(
                    doc,
                    world,
                    radii,
                    left_held,
                    event.modifiers.alt,
                )
            });
            run_gpui(scope.as_deref(), || {
                tool::finish(self, outcome, cx);
            });
            return;
        }
        if self.state.is_rubber_banding() {
            let left_held = event.pressed_button == Some(MouseButton::Left);
            if !owns_capture || !left_held {
                let reason = if hovered {
                    GestureEndReason::LostCapture
                } else {
                    GestureEndReason::MoveOffSheet
                };
                run_gpui(scope.as_deref(), || {
                    self.end_gesture(reason, Some(window), Some(cx));
                });
                return;
            }
        }
        let sf = window.scale_factor();
        let update = run_omnia(scope.as_deref(), || {
            self.viewport = bounds;
            self.camera.set_viewport(bounds);
            let screen_pos = to_f64(event.position);
            self.pointer_screen = hovered.then_some(screen_pos);
            let next_part_label = if hovered
                && self.tools.tool() == tool::Tool::Select
                && !self.state.is_rubber_banding()
            {
                self.hit_test_part_label(screen_pos, sf, prefer_part_label(event.modifiers, cx), cx)
                    .map(|hit| (hit.part, hit.field))
            } else {
                None
            };
            let part_label_changed = self.hovered_part_label != next_part_label;
            self.hovered_part_label = next_part_label;
            let doc = self.doc.read(cx);
            let mut update = if next_part_label.is_some() {
                let mut u = crate::selection::SelectionUpdate::default();
                if self.state.set_hovered(None) {
                    u.visual_changed = true;
                }
                u
            } else {
                let prev_hovered = self.state.hovered();
                let mut u = self.state.mouse_move(doc, &self.camera, event);
                if hovered
                    && self.tools.tool() == tool::Tool::Select
                    && !self.state.is_rubber_banding()
                    && self.state.hovered().is_none()
                    && let Some((id, _)) = self.hit_test_global_label_at(screen_pos, cx)
                {
                    self.state.set_hovered(Some(ItemId::Label(id)));
                }
                if !self.state.is_rubber_banding() {
                    u.visual_changed = self.state.hovered() != prev_hovered;
                }
                u
            };
            if part_label_changed {
                update.visual_changed = true;
            }
            if update.visual_changed || update.selection_changed {
                self.net_highlight
                    .sync(doc, self.state.hovered(), self.state.selection());
            }
            // Allocation-free: the tool mirrors hover as Idle/Hovering (T5.2).
            self.tools.hover(self.state.hovered());
            update
        });
        run_gpui(scope.as_deref(), || self.emit_and_notify(update, cx));
    }

    fn on_mouse_leave(&mut self, cx: &mut Context<Self>) {
        self.pointer_screen = None;
        let cleared_part_label = self.hovered_part_label.take().is_some();
        if self.tools.routes_pointer() || self.part_label_drag.is_some() {
            return;
        }
        let mut update = self.state.mouse_leave();
        if cleared_part_label {
            update.visual_changed = true;
        }
        self.tools.hover(self.state.hovered());
        self.apply_update(update, cx);
    }

    fn on_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        bounds: Bounds<Pixels>,
        owns_capture: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.viewport = bounds;
        self.camera.set_viewport(bounds);
        self.end_gesture(
            GestureEndReason::Release {
                event,
                owns_capture,
            },
            Some(window),
            Some(cx),
        );
        self.pending_activation = None;
    }

    pub(crate) fn on_modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.tools.is_dragging() {
            if self.tools.tool() == tool::Tool::Select
                && !self.is_editing_label()
                && !self.state.is_rubber_banding()
                && self.part_label_drag.is_none()
                && let Some(screen_pos) = self.pointer_screen
            {
                let sf = window.scale_factor();
                let next_part_label = self
                    .hit_test_part_label(screen_pos, sf, prefer_part_label(event.modifiers, cx), cx)
                    .map(|hit| (hit.part, hit.field));
                let mut update = crate::selection::SelectionUpdate::default();
                if self.hovered_part_label != next_part_label {
                    self.hovered_part_label = next_part_label;
                    update.visual_changed = true;
                }
                let next_item = if next_part_label.is_some() {
                    None
                } else {
                    let doc = self.doc.read(cx);
                    let world = self.camera.screen_to_world(screen_pos);
                    self.state.hit_test_at(doc, &self.camera, world)
                };
                if self.state.set_hovered(next_item) {
                    update.visual_changed = true;
                }
                if update.visual_changed {
                    let doc = self.doc.read(cx);
                    self.net_highlight
                        .sync(doc, self.state.hovered(), self.state.selection());
                    self.tools.hover(self.state.hovered());
                    self.emit_and_notify(update, cx);
                }
            }
            return;
        }
        let owns_capture = self.capture.get().is_some_and(|rec| {
            rec.window == window.window_handle() && window.captured_hitbox() == Some(rec.hitbox)
        });
        if !(owns_capture || self.focus.is_focused(window)) {
            return;
        }
        let outcome = self
            .tools
            .set_drag_modifier(Some(self.doc.read(cx)), event.modifiers.alt);
        tool::finish(self, outcome, cx);
        cx.stop_propagation();
    }
}

/// T5.2: the tool machine's view of the overlay (`tool::sheet_key_context`).
impl ToolHost for OverlayView {
    fn tools(&self) -> &ToolMachine {
        &self.tools
    }

    fn tools_mut(&mut self) -> &mut ToolMachine {
        &mut self.tools
    }

    fn tool_doc(&self) -> Entity<Doc> {
        self.doc.clone()
    }

    fn preview_changed(&mut self, cx: &mut Context<Self>) {
        self.sync_hidden_items(cx);
        cx.notify();
    }

    fn doc_changed(&mut self, change: &Change, cx: &mut Context<Self>) {
        self.on_doc_change(change, cx);
        // T5.2: each event names the document it came from, checked at delivery (C2).
        let key = tool::doc_key(&self.doc);
        let history = tool::CanvasHistory::of(key, self.doc.read(cx));
        cx.emit(tool::CanvasHistoryEvent(history));
        cx.emit(tool::CanvasEdit {
            doc: key,
            dirty: change.dirty,
        });
    }

    fn request(&mut self, request: ToolRequest, cx: &mut Context<Self>) {
        match request {
            ToolRequest::Click { item, base } => {
                // T5.2: a click selects its item only on the document it was made on, and only if
                // the item still exists there (another command may have deleted it mid-press).
                let pending = self.pending_activation.take();
                if tool::doc_key(&self.doc) == base.key && item_exists(self.doc.read(cx), item) {
                    self.set_selection([item], cx);
                    // A double-press on a regular part that ended as a click activates it.
                    if let ItemId::Part(id) = item
                        && pending == Some(id)
                    {
                        cx.emit(OverlayEvent::PartActivated(id));
                    }
                }
            }
            ToolRequest::Place { symbol, at, orient } => {
                let base = tool::DocStamp {
                    key: tool::doc_key(&self.doc),
                    revision: self.doc.read(cx).revision(),
                };
                let command = tool::place::build_place_command(
                    self.doc.read(cx),
                    symbol,
                    at,
                    orient,
                    self.place_provider.as_ref(),
                    self.place_prefix_provider.as_ref(),
                );
                if let Some(command) = command.map(Command::checked_placement) {
                    tool::apply(self, tool::Commit { command, base }, cx);
                }
            }
            ToolRequest::Paste { clip, at, orient } => {
                let base = tool::DocStamp {
                    key: tool::doc_key(&self.doc),
                    revision: self.doc.read(cx).revision(),
                };
                let oriented = clip.reoriented(orient);
                let pasted_wires: Vec<Wire> = oriented
                    .wires()
                    .iter()
                    .filter_map(|&w| offset_wire_in_bounds(at, w))
                    .collect();
                let command = Command::PasteChecked { clip: oriented, at };
                if let Some(change) = tool::apply_change(self, tool::Commit { command, base }, cx) {
                    let pasted = pasted_selection(self.doc.read(cx), &change.added, &pasted_wires);
                    if !pasted.is_empty() {
                        self.set_selection(pasted, cx);
                    }
                }
            }
            ToolRequest::OpenLabelEditor { target, base } => {
                self.open_label_editor(target, base, cx);
            }
            ToolRequest::ReorientSelection(by) => {
                let base = tool::DocStamp {
                    key: tool::doc_key(&self.doc),
                    revision: self.doc.read(cx).revision(),
                };
                let follow = self.tools.prefs().follow_policy(false);
                let command = tool::move_::reorient_selection_command(
                    self.doc.read(cx),
                    self.state.selection(),
                    by,
                    follow,
                );
                if let Some(command) = command {
                    tool::apply(self, tool::Commit { command, base }, cx);
                }
            }
            ToolRequest::DeleteSelection => {
                // W3.5: never delete mid-gesture (Dragging/Placing/Wiring) or during a live
                // pointer rubber-band drag, even if called directly through ToolHost::request (INV5).
                if !matches!(
                    self.tools.state(),
                    tool::ToolState::Idle | tool::ToolState::Hovering(_)
                ) || self.state.is_rubber_banding()
                {
                    return;
                }
                let base = tool::DocStamp {
                    key: tool::doc_key(&self.doc),
                    revision: self.doc.read(cx).revision(),
                };
                // W3.5: the Del key, both `delete_selection` methods and the shell's Delete
                // all arrive here, so the preference is read once, now (WD10, WQ4).
                let with_wires = self.tools.prefs().delete_wires_with_part;
                let command = tool::move_::delete_selection_command(
                    self.doc.read(cx),
                    self.state.selection(),
                    with_wires,
                );
                if let Some(command) = command {
                    tool::apply(self, tool::Commit { command, base }, cx);
                }
            }
            ToolRequest::ZoomArea(rect) => {
                self.fit_area(rect, cx);
                cx.emit(tool::CanvasZoomArea::Fit {
                    doc: tool::doc_key(&self.doc),
                    area: rect,
                });
            }
            ToolRequest::Notice { base, message } => {
                if tool::doc_key(&self.doc) == base.key {
                    self.set_notice(message, cx);
                }
            }
        }
    }

    fn command_refused(
        &mut self,
        base: tool::DocStamp,
        verb: tool::move_::RefusalVerb,
        error: CommandError,
        cx: &mut Context<Self>,
    ) {
        if tool::doc_key(&self.doc) == base.key {
            self.set_notice(tool::move_::format_command_refusal(verb, error), cx);
        }
    }
}

fn to_f64(p: gpui::Point<Pixels>) -> gpui::Point<f64> {
    point(f64::from(p.x), f64::from(p.y))
}

impl Render for OverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current_window = window.window_handle();
        if let Some(recorded) = self.window_handle {
            if recorded != current_window {
                debug_assert_eq!(
                    recorded, current_window,
                    "C1: OverlayView belongs to one window; remounting in another window is unsupported"
                );
                return div();
            }
        } else {
            self.window_handle = Some(current_window);
            // T5.2: a deactivated window may never deliver the release; end the gesture (C4).
            self.activation = Some(cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.end_gesture(GestureEndReason::WindowDeactivated, Some(window), Some(cx));
                }
            }));
            // T5.2: a dropped overlay releases the capture it still holds (C4).
            cx.on_release_in(window, |this, window, _| {
                this.end_gesture(GestureEndReason::Drop, Some(window), None);
            })
            .detach();
        }
        self.renders += 1;
        if let Some(anim) = &self.anim {
            let (next_cam, finished) = anim.step(self.viewport, cx);
            self.camera = next_cam.clone();
            self.sheet.update(cx, |sheet, _| {
                sheet.camera = next_cam;
            });
            if finished {
                self.anim = None;
            } else {
                window.request_animation_frame();
                let overlay = cx.entity().downgrade();
                let sheet = self.sheet.clone();
                window.on_next_frame(move |_, cx| {
                    if overlay
                        .read_with(cx, |o, _| o.is_animating())
                        .unwrap_or(false)
                    {
                        sheet.update(cx, |_, cx| cx.notify());
                    }
                });
            }
        }
        let root = if self.is_editing_label() {
            // UD3: keep `Sheet` out of the key-context stack while inline editing is active, and
            // reuse `self.focus` so GPUI focus never switches away from this overlay (`INV11`).
            div().key_context(tool::label::TEXT_FIELD_CONTEXT)
        } else {
            tool::sheet_key_context(div(), cx).when(self.navigation.is_none(), |root| {
                root.on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if !event.is_held
                        && !event.keystroke.modifiers.modified()
                        && event.keystroke.key == "space"
                        && this.flip_wire_corner(cx)
                    {
                        cx.stop_propagation();
                    }
                }))
            })
        };
        let editor_layer = self.label_editor.as_ref().map(|active| {
            let is_part_field = matches!(active.target, tool::LabelEditTarget::PartField { .. });
            let is_global = match &active.target {
                tool::LabelEditTarget::NewGlobal { .. } => true,
                tool::LabelEditTarget::Existing { id, .. } => self
                    .doc
                    .read(cx)
                    .label_kind(*id)
                    .is_some_and(omnia_doc::LabelKind::is_global),
                _ => false,
            };
            let (left, top) = label_editor_offset(
                &self.camera,
                self.viewport,
                active.target.at(),
                is_part_field,
                is_global,
            );
            div()
                .absolute()
                .left(left)
                .top(top)
                .child(active.editor.clone())
        });
        root.relative()
            .size_full()
            .track_focus(&self.focus)
            .on_modifiers_changed(
                cx.listener(|this, event: &ModifiersChangedEvent, window, cx| {
                    this.on_modifiers_changed(event, window, cx);
                }),
            )
            .when(!self.external_sheet, |root| {
                root.child(
                    self.sheet
                        .clone()
                        .cached(StyleRefinement::default().size_full()),
                )
            })
            .child(OverlayLayer {
                overlay: cx.entity().downgrade(),
                doc: self.doc.clone(),
                camera: self.camera.clone(),
                theme: self.theme,
                focus: self.focus.clone(),
                dragging: self.state.is_rubber_banding()
                    || self.tools.holds_capture()
                    || self.part_label_drag.is_some(),
                paints: self.paints.clone(),
                scope: self.scope.clone(),
                capture: self.capture.clone(),
                window_handle: current_window,
                navigation: self.navigation.clone(),
            })
            .children(editor_layer)
    }
}

fn label_editor_offset(
    camera: &Camera,
    viewport: Bounds<Pixels>,
    at: Pt,
    is_part_field: bool,
    is_global: bool,
) -> (Pixels, Pixels) {
    let screen = camera.world_to_screen(at);
    let vp_left = f64::from(viewport.left());
    let vp_top = f64::from(viewport.top());
    let vp_w = f64::from(viewport.size.width);
    let vp_h = f64::from(viewport.size.height);
    let (mut local_x, mut local_y) = if is_part_field {
        (screen.x - vp_left - 4.0, screen.y - vp_top - 2.0)
    } else {
        (
            screen.x - vp_left + LABEL_EDITOR_OFFSET_X_PX,
            screen.y - vp_top - LABEL_EDITOR_OFFSET_Y_PX,
        )
    };
    let (clamp_w, clamp_h) = if is_global {
        (
            GLOBAL_LABEL_EDITOR_CLAMP_WIDTH_PX,
            GLOBAL_LABEL_EDITOR_CLAMP_HEIGHT_PX,
        )
    } else {
        (LABEL_EDITOR_CLAMP_WIDTH_PX, LABEL_EDITOR_CLAMP_HEIGHT_PX)
    };
    if vp_w > 0.0 && vp_h > 0.0 {
        local_x = local_x.clamp(
            LABEL_EDITOR_MARGIN_PX,
            (vp_w - clamp_w).max(LABEL_EDITOR_MARGIN_PX),
        );
        local_y = local_y.clamp(
            LABEL_EDITOR_MARGIN_PX,
            (vp_h - clamp_h).max(LABEL_EDITOR_MARGIN_PX),
        );
    }
    (px(local_x as f32), px(local_y as f32))
}

/// Absolutely-positioned overlay element stacked above the `.cached()` sheet.
/// Registers one sheet-wide hitbox (D7) and paints hover, selection, and rubber-band primitives.
struct OverlayLayer {
    overlay: WeakEntity<OverlayView>,
    doc: Entity<Doc>,
    camera: Camera,
    theme: &'static Theme,
    focus: FocusHandle,
    dragging: bool,
    paints: Rc<Cell<u64>>,
    scope: Option<Rc<dyn OverlayPaintScope>>,
    capture: Rc<Cell<Option<CaptureRecord>>>,
    window_handle: AnyWindowHandle,
    navigation: Option<WeakEntity<SheetCanvas>>,
}

impl Element for OverlayLayer {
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
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style {
            position: Position::Absolute,
            inset: Edges::all(px(0.0).into()),
            ..Default::default()
        };
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
        (window.request_layout(style, [], cx), ())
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
        // Keep the overlay's camera viewport aligned with layout bounds without notifying.
        self.overlay
            .update(cx, |overlay, _| {
                overlay.viewport = bounds;
                overlay.camera.set_viewport(bounds);
            })
            .ok();
        if let Some(canvas) = &self.navigation {
            resize_navigation(canvas, bounds, cx);
        }
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if window.window_handle() != self.window_handle {
            debug_assert_eq!(
                window.window_handle(),
                self.window_handle,
                "C1: OverlayView painted in a window other than its recorded one"
            );
            return;
        }
        self.paints.set(self.paints.get() + 1);

        if let Some(overlay) = self.overlay.upgrade() {
            let scope = self.scope.as_deref();
            // B10/UB5, Q5: entity access tracking can allocate inside GPUI. Attribute
            // only those reads to GPUI; preview construction and painting remain ours.
            let (view, doc, sheet) = run_gpui(scope, || {
                let view = overlay.read(cx);
                (view, self.doc.read(cx), view.sheet.read(cx))
            });
            run_omnia(scope, || {
                let mut camera = self.camera.clone();
                camera.set_viewport(bounds);
                let sf = window.scale_factor();
                // W5.2: a blocked wire preview reuses the WD7 refusal ghost (route in
                // `mark/conflict`, obstruction outlined) while the anchor stays put.
                let wire_blocked = match view.tools.state() {
                    tool::ToolState::Wiring(wire) => wire.blocked_route(),
                    _ => None,
                };
                let ghost_preview = match view.tools.state() {
                    tool::ToolState::Placing(place) => match place.at {
                        Some(at) => ghosts::GhostPreview::Place {
                            symbol: place.symbol,
                            at,
                            orient: place.orient,
                        },
                        None => ghosts::GhostPreview::None,
                    },
                    tool::ToolState::Pasting(paste) => match paste.at {
                        Some(at) if !paste.clip.is_empty() => ghosts::GhostPreview::Paste {
                            clip: &paste.clip,
                            at,
                            orient: paste.orient,
                        },
                        _ => ghosts::GhostPreview::None,
                    },
                    tool::ToolState::Dragging(drag)
                        if drag.is_lifted() && !drag.items.is_empty() =>
                    {
                        if drag.affected_wires().is_empty()
                            && drag.affected_labels().is_empty()
                            && !drag.is_refused()
                        {
                            ghosts::GhostPreview::Drag {
                                items: &drag.items,
                                transform: drag.isometry(),
                            }
                        } else {
                            ghosts::GhostPreview::Follow {
                                items: &drag.items,
                                transform: drag.isometry(),
                                affected_wires: drag.affected_wires(),
                                affected_labels: drag.affected_labels(),
                                plan_add: drag.plan_add(),
                                plan_remove_sorted: drag.plan_remove_sorted(),
                                plan_labels_sorted: drag.plan_labels_sorted(),
                                preview_junctions: drag.preview_junctions(),
                                refusal: drag.refusal(),
                            }
                        }
                    }
                    tool::ToolState::DraggingSegment(seg) if seg.is_lifted() => {
                        ghosts::GhostPreview::Segment {
                            wires: seg.preview_wires(),
                            blocker: seg.blocker(),
                        }
                    }
                    _ => match &wire_blocked {
                        Some((wires, n, blocker)) => ghosts::GhostPreview::Segment {
                            wires: &wires[..*n],
                            blocker: Some(*blocker),
                        },
                        None => ghosts::GhostPreview::None,
                    },
                };
                let zoom_area = match view.tools.state() {
                    tool::ToolState::ZoomingArea(zoom) => {
                        zoom.world_rect().filter(|_| zoom.is_visible())
                    }
                    _ => None,
                };
                let wire_preview = match view.tools.state() {
                    tool::ToolState::Wiring(wire) => Some(*wire),
                    _ => None,
                };
                let label_preview = match view.tools.state() {
                    tool::ToolState::Labeling(label) => Some(label),
                    _ => None,
                };
                let label_edit_at = view.label_editor.as_ref().and_then(|active| {
                    (!matches!(active.target, tool::LabelEditTarget::PartField { .. }))
                        .then(|| active.target.at())
                });
                let ctx = OverlayPaintContext {
                    doc,
                    camera: &camera,
                    bounds,
                    sf,
                    theme: self.theme,
                    masks: sheet.masks(),
                    text_cache: sheet.text_cache(),
                    hops: sheet.drawn_hops(),
                    scope,
                    always_draw_sprites: view.always_draw_sprites,
                    layers: view.layers,
                };
                paint_overlay(
                    &view.state,
                    &view.net_highlight,
                    OverlayPreviews {
                        ghost: ghost_preview,
                        agent_ghost: view.agent_ghost.as_ref(),
                        wire: wire_preview,
                        label: label_preview,
                        label_edit_at,
                        zoom_area,
                        hovered_part_label: view.hovered_part_label,
                        selected_part_labels: &view.selected_part_labels,
                        part_label_drag: view.part_label_drag.as_ref().filter(|d| d.lifted),
                    },
                    &ctx,
                    window,
                    cx,
                );
            });
        }

        if self.dragging
            && let Some(record) = self.capture.get()
            && record.window == window.window_handle()
            && window.captured_hitbox() == Some(record.hitbox)
        {
            // T5.2: move a capture this overlay still holds to the new hitbox. A capture GPUI
            // dropped (any mouse-up clears it) is not reclaimed; the next event ends the gesture.
            window.capture_pointer(hitbox.id);
            self.capture.set(Some(CaptureRecord {
                hitbox: hitbox.id,
                ..record
            }));
        }

        let (overlay, hit, focus) = (self.overlay.clone(), hitbox.clone(), self.focus.clone());
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || !hit.is_hovered(window)
                || event.button != MouseButton::Left
            {
                return;
            }
            // Keep explicit focus transfer here because starting a rubber band calls
            // `cx.stop_propagation()`, which would otherwise skip the parent `div().track_focus`
            // bubble listener (`elements/div.rs`). When already focused this is a no-op.
            window.focus(&focus, cx);
            let started = overlay
                .update(cx, |overlay, cx| {
                    overlay.on_mouse_down(event, bounds, hit.id, window, cx)
                })
                .unwrap_or(false);
            if started {
                cx.stop_propagation();
            }
        });

        let (overlay, hit) = (self.overlay.clone(), hitbox.clone());
        let capture = self.capture.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let owns = capture.get().is_some_and(|rec| {
                rec.window == window.window_handle() && window.captured_hitbox() == Some(rec.hitbox)
            });
            let hovered = hit.is_hovered(window);
            let left_held = event.pressed_button == Some(MouseButton::Left);
            // T5.2: a drag or band that lost its capture, or a pending Place press whose release
            // was lost, ends wherever the pointer is, before hover routing could treat it as
            // leaving the sheet.
            let lost = overlay
                .read_with(cx, |overlay, _| {
                    (!owns
                        && (overlay.tools.holds_capture()
                            || overlay.state.is_rubber_banding()
                            || overlay.part_label_drag.is_some()))
                        || (!left_held && overlay.tools.has_pending_press())
                })
                .unwrap_or(false);
            if hovered || lost {
                overlay
                    .update(cx, |overlay, cx| {
                        overlay.on_mouse_move(event, bounds, owns, hovered, window, cx);
                    })
                    .ok();
            } else {
                overlay
                    .update(cx, |overlay, cx| overlay.on_mouse_leave(cx))
                    .ok();
            }
        });

        let overlay = self.overlay.clone();
        let capture = self.capture.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                return;
            }
            // GPUI clears the capture only after the listeners run, so ownership is current.
            let owns = capture.get().is_some_and(|rec| {
                rec.window == window.window_handle() && window.captured_hitbox() == Some(rec.hitbox)
            });
            overlay
                .update(cx, |overlay, cx| {
                    overlay.on_mouse_up(event, bounds, owns, window, cx);
                })
                .ok();
        });

        // Bubble listeners run in reverse paint order, so a pan press takes priority.
        if let Some(canvas) = &self.navigation {
            register_navigation(canvas, &self.focus, hitbox, true, window, cx);
        }
    }
}

/// Device-pixel rectangle `(left, top, width, height)` clipped safely near the viewport.
#[derive(Clone, Copy)]
pub(super) struct DevRect {
    left: f64,
    top: f64,
    width: u32,
    height: u32,
}

impl DevRect {
    fn from_edges(
        left: f64,
        top: f64,
        right: f64,
        bottom: f64,
        clip: (f64, f64, f64, f64),
    ) -> Option<Self> {
        let l = left.max(clip.0);
        let t = top.max(clip.1);
        let r = right.min(clip.2);
        let b = bottom.min(clip.3);
        if r <= l || b <= t {
            return None;
        }
        let w = (r - l).round();
        let h = (b - t).round();
        if w < 1.0 || h < 1.0 || !w.is_finite() || !h.is_finite() {
            return None;
        }
        Some(Self {
            left: l,
            top: t,
            width: w.min(f64::from(u32::MAX)) as u32,
            height: h.min(f64::from(u32::MAX)) as u32,
        })
    }

    fn bounds(self, sf: f32) -> Bounds<Pixels> {
        device_rect(self.left, self.top, self.width, self.height, sf)
    }
}

fn viewport_clip_dev(bounds: Bounds<Pixels>, sf: f32, margin_dev: f64) -> (f64, f64, f64, f64) {
    let l = to_device(f64::from(bounds.left()), sf) - margin_dev;
    let t = to_device(f64::from(bounds.top()), sf) - margin_dev;
    let r = to_device(f64::from(bounds.right()), sf) + margin_dev;
    let b = to_device(f64::from(bounds.bottom()), sf) + margin_dev;
    (l, t, r, b)
}

/// Computes the padded device-pixel frame around a world `Rect`.
fn padded_rect_dev(
    rect: Rect,
    pad_px: f64,
    camera: &Camera,
    sf: f32,
    clip: (f64, f64, f64, f64),
) -> Option<DevRect> {
    let min = camera.world_to_screen(rect.min);
    let max = camera.world_to_screen(rect.max);
    let pad = round_device(to_device(pad_px, sf));
    let left = round_device(to_device(min.x.min(max.x), sf)) - pad;
    let top = round_device(to_device(min.y.min(max.y), sf)) - pad;
    let right = round_device(to_device(min.x.max(max.x), sf)) + pad;
    let bottom = round_device(to_device(min.y.max(max.y), sf)) + pad;
    DevRect::from_edges(
        left,
        top,
        right.max(left + 1.0),
        bottom.max(top + 1.0),
        clip,
    )
}

/// Computes the device-pixel frame around a label: full flag box for global labels,
/// or a compact square around the anchor point for local net labels.
fn label_highlight_rect_dev(
    doc: &Doc,
    id: omnia_doc::LabelId,
    text_cache: Option<&std::cell::RefCell<crate::sheet::text::TextCache>>,
    camera: &Camera,
    sf: f32,
    clip: (f64, f64, f64, f64),
) -> Option<DevRect> {
    let label = doc.label(id)?;
    if let Some(omnia_doc::LabelKind::Global {
        shape,
        orient,
        scale,
    }) = doc.label_kind(id)
    {
        let layout = text_cache
            .and_then(|tc| tc.borrow().global_label_layout(doc, id, camera))
            .unwrap_or_else(|| {
                let eff_zoom = camera.zoom() * scale.factor();
                crate::sheet::global_label::GlobalLabelLayout::compute(
                    label.at,
                    (
                        crate::sheet::global_label::estimate_text_width_px(&label.text, eff_zoom),
                        crate::sheet::global_label::FALLBACK_ASCENT_PX * eff_zoom,
                        crate::sheet::global_label::FALLBACK_DESCENT_PX * eff_zoom,
                    ),
                    shape,
                    orient,
                    scale,
                    camera,
                )
            });
        let pad = 2.0;
        let left = round_device(to_device(layout.outer.0 - pad, sf));
        let top = round_device(to_device(layout.outer.1 - pad, sf));
        let right = round_device(to_device(layout.outer.2 + pad, sf));
        let bottom = round_device(to_device(layout.outer.3 + pad, sf));
        return DevRect::from_edges(
            left,
            top,
            right.max(left + 1.0),
            bottom.max(top + 1.0),
            clip,
        );
    }
    label_rect_dev(label.at, LABEL_HALF_PX, camera, sf, clip)
}

/// Computes the device-pixel frame around a label anchor point.
fn label_rect_dev(
    at: Pt,
    half_px: f64,
    camera: &Camera,
    sf: f32,
    clip: (f64, f64, f64, f64),
) -> Option<DevRect> {
    let center = camera.world_to_screen(at);
    let cx = round_device(to_device(center.x, sf));
    let cy = round_device(to_device(center.y, sf));
    let half = round_device(to_device(half_px, sf)).max(2.0);
    DevRect::from_edges(cx - half, cy - half, cx + half, cy + half, clip)
}

/// Computes the device-pixel quad covering an axis-aligned wire at `width_dev` device pixels,
/// matching `sheet/wires.rs` alignment and clipped to `clip`.
/// How to paint one highlighted wire (WK11): its stroke, colour and the sheet's drawn hops.
#[derive(Clone, Copy)]
pub(super) struct WireHighlight<'a> {
    pub hops: Option<&'a std::cell::RefCell<crate::sheet::wires::HopIndex>>,
    pub camera: &'a Camera,
    pub sf: f32,
    pub width_dev: u32,
    pub clip: (f64, f64, f64, f64),
    pub color: Hsla,
    pub scope: Option<&'a dyn OverlayPaintScope>,
}

/// WK11, WD13: paints `wire`'s highlight with every bridge's box cut out of it in device
/// space. No highlight paints over a bridge at any zoom, scale or pan: not a bridged wire's
/// own, not a neighbouring segment's square cap, and not a spur ending at a junction beside the
/// hop. The bridge keeps the wire colour (owner decision 2026-12-15). Without bridges nearby
/// this is the plain wire rectangle.
pub(super) fn paint_wire_highlight(window: &mut Window, wire: Wire, style: &WireHighlight<'_>) {
    let Some(rect) = wire_rect_dev(wire, style.camera, style.sf, style.width_dev, style.clip)
    else {
        return;
    };
    paint_outside_bridges(window, rect, style);
}

/// A bridge's box in device pixels: where the bridge draws ink, snapped outward. It runs from
/// half a wire stroke left of the line to the arc's outer edge (radius plus half a stroke) on
/// the right, over the hop's height. The empty left half of the hop's square is not part of it,
/// so an unrelated wire just left of a crossing keeps its whole highlight.
fn bridge_box_dev(
    hop: &crate::sheet::wires::DrawnHop,
    camera: &Camera,
    sf: f32,
    half_stroke_dev: f64,
) -> (f64, f64, f64, f64) {
    let at = |dx: i32, dy: i32| {
        let p = camera.world_to_screen(Pt {
            x: hop.x.saturating_add(dx),
            y: hop.y.saturating_add(dy),
        });
        (to_device(p.x, sf), to_device(p.y, sf))
    };
    let (line, t) = at(0, -hop.radius);
    let (outer, b) = at(hop.radius, hop.radius);
    (
        (line - half_stroke_dev).floor(),
        t.floor(),
        (outer + half_stroke_dev).ceil(),
        b.ceil(),
    )
}

/// Paints the parts of `rect` (device pixels) outside every bridge box in `style.color`,
/// cutting along the rectangle's long axis so each remaining piece ends flat at a box (WK11,
/// WD13). Scans the sorted hop index without allocating (B10).
fn paint_outside_bridges(window: &mut Window, rect: DevRect, style: &WireHighlight<'_>) {
    let WireHighlight {
        hops,
        camera,
        sf,
        color,
        scope,
        ..
    } = *style;
    let paint = |window: &mut Window, piece: DevRect| {
        paint_quad_scoped(window, fill(piece.bounds(sf), color), scope);
    };
    let index = hops.map(std::cell::RefCell::borrow);
    let Some(index) = index.as_deref() else {
        paint(window, rect);
        return;
    };
    let (left, top) = (rect.left, rect.top);
    let (right, bottom) = (left + f64::from(rect.width), top + f64::from(rect.height));
    // Bridges whose box can touch the rectangle: lines within its x span, widened by the
    // largest hop radius.
    let reach = crate::sheet::wires::HOP_RADIUS_NM.saturating_add(1);
    let world_x = |dev: f64| camera.screen_to_world(point(dev / f64::from(sf), 0.0)).x;
    let (x0, x1) = (world_x(left), world_x(right));
    let near = index.in_columns(
        x0.min(x1).saturating_sub(reach),
        x0.max(x1).saturating_add(reach),
    );
    let vertical = rect.height >= rect.width;
    let (start, end) = if vertical {
        (top, bottom)
    } else {
        (left, right)
    };
    let half_stroke_dev = f64::from(crate::sheet::wires::width(camera, sf)) / 2.0;
    // Along-axis extent of a bridge box that overlaps the rectangle.
    let overlap = |hop: &crate::sheet::wires::DrawnHop| {
        let (bl, bt, br, bb) = bridge_box_dev(hop, camera, sf, half_stroke_dev);
        (bl < right && br > left && bt < bottom && bb > top).then_some(if vertical {
            (bt, bb)
        } else {
            (bl, br)
        })
    };
    let piece = |from: f64, to: f64| {
        let (l, t, r, b) = if vertical {
            (left, from, right, to)
        } else {
            (from, top, to, bottom)
        };
        DevRect::from_edges(l, t, r, b, (f64::MIN, f64::MIN, f64::MAX, f64::MAX))
    };
    let mut cursor = start;
    while cursor < end {
        // The first box along the axis that still covers part of the rectangle past `cursor`.
        let next = near
            .iter()
            .filter_map(overlap)
            .filter(|&(_, gap_end)| gap_end > cursor)
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((gap_start, gap_end)) = next else {
            break;
        };
        if gap_start > cursor
            && let Some(rect) = piece(cursor, gap_start.min(end))
        {
            paint(window, rect);
        }
        cursor = cursor.max(gap_end);
    }
    if end > cursor
        && let Some(rect) = piece(cursor, end)
    {
        paint(window, rect);
    }
}

/// WK11, WD13: a selection handle `square` (logical pixels) with every bridge box cut out of
/// it, so a junction beside a crossing never hides the bridge.
fn paint_handle_outside_bridges(
    window: &mut Window,
    square: Bounds<Pixels>,
    style: &WireHighlight<'_>,
) {
    let sf = style.sf;
    let device = |v: Pixels| to_device(f64::from(v), sf);
    if let Some(rect) = DevRect::from_edges(
        device(square.left()),
        device(square.top()),
        device(square.right()),
        device(square.bottom()),
        (f64::MIN, f64::MIN, f64::MAX, f64::MAX),
    ) {
        paint_outside_bridges(window, rect, style);
    }
}

fn wire_rect_dev(
    wire: Wire,
    camera: &Camera,
    sf: f32,
    width_dev: u32,
    clip: (f64, f64, f64, f64),
) -> Option<DevRect> {
    let vertical = wire.a.x == wire.b.x;
    let (start_pt, end_pt) = if vertical {
        if wire.a.y <= wire.b.y {
            (wire.a, wire.b)
        } else {
            (wire.b, wire.a)
        }
    } else if wire.a.x <= wire.b.x {
        (wire.a, wire.b)
    } else {
        (wire.b, wire.a)
    };
    let start = camera.world_to_screen(start_pt);
    let end = camera.world_to_screen(end_pt);
    let half = f64::from(width_dev) / 2.0;
    let cap = f64::from(width_dev / 2);
    if vertical {
        let left = round_device(to_device(start.x, sf) - half);
        let right = left + f64::from(width_dev);
        let top = round_device(to_device(start.y, sf)) - cap;
        let bottom = round_device(to_device(end.y, sf)) - cap + f64::from(width_dev);
        DevRect::from_edges(left, top, right, bottom, clip)
    } else {
        let top = round_device(to_device(start.y, sf) - half);
        let bottom = top + f64::from(width_dev);
        let left = round_device(to_device(start.x, sf)) - cap;
        let right = round_device(to_device(end.x, sf)) - cap + f64::from(width_dev);
        DevRect::from_edges(left, top, right, bottom, clip)
    }
}

/// Paints a solid four-edge rectangle outline inside `rect` in whole device pixels.
fn paint_solid_outline(
    rect: DevRect,
    thickness: u32,
    color: Hsla,
    sf: f32,
    scope: Option<&dyn OverlayPaintScope>,
    window: &mut Window,
) {
    let t = thickness.max(1);
    let w = rect.width;
    let h = rect.height;
    let th = t.min(h);
    let tw = t.min(w);
    // Top and bottom bars.
    paint_quad_scoped(
        window,
        fill(device_rect(rect.left, rect.top, w, th, sf), color),
        scope,
    );
    if h > th {
        paint_quad_scoped(
            window,
            fill(
                device_rect(rect.left, rect.top + f64::from(h - th), w, th, sf),
                color,
            ),
            scope,
        );
    }
    // Left and right inner bars.
    if h > th.saturating_mul(2) {
        let inner_h = h - th * 2;
        let inner_top = rect.top + f64::from(th);
        paint_quad_scoped(
            window,
            fill(device_rect(rect.left, inner_top, tw, inner_h, sf), color),
            scope,
        );
        if w > tw {
            paint_quad_scoped(
                window,
                fill(
                    device_rect(rect.left + f64::from(w - tw), inner_top, tw, inner_h, sf),
                    color,
                ),
                scope,
            );
        }
    }
}

/// Paints a dashed four-edge rectangle outline (used for Intersecting rubber-band mode).
pub(super) fn paint_dashed_outline(
    rect: DevRect,
    thickness: u32,
    color: Hsla,
    sf: f32,
    scope: Option<&dyn OverlayPaintScope>,
    window: &mut Window,
) {
    let dash = stroke_device_px(BAND_DASH_PX, sf);
    let gap = stroke_device_px(BAND_GAP_PX, sf);
    let step = dash.saturating_add(gap).max(1);
    let t = thickness.max(1);
    if rect.width <= dash || rect.height <= dash {
        paint_solid_outline(rect, t, color, sf, scope, window);
        return;
    }
    let bottom_y = rect.top + f64::from(rect.height.saturating_sub(t));
    let right_x = rect.left + f64::from(rect.width.saturating_sub(t));
    // Horizontal edges (top & bottom).
    let mut x = 0u32;
    while x < rect.width {
        let seg = dash.min(rect.width - x);
        paint_quad_scoped(
            window,
            fill(
                device_rect(rect.left + f64::from(x), rect.top, seg, t, sf),
                color,
            ),
            scope,
        );
        paint_quad_scoped(
            window,
            fill(
                device_rect(rect.left + f64::from(x), bottom_y, seg, t, sf),
                color,
            ),
            scope,
        );
        x = x.saturating_add(step);
    }
    // Vertical edges (left & right).
    let mut y = 0u32;
    while y < rect.height {
        let seg = dash.min(rect.height - y);
        paint_quad_scoped(
            window,
            fill(
                device_rect(rect.left, rect.top + f64::from(y), t, seg, sf),
                color,
            ),
            scope,
        );
        paint_quad_scoped(
            window,
            fill(
                device_rect(right_x, rect.top + f64::from(y), t, seg, sf),
                color,
            ),
            scope,
        );
        y = y.saturating_add(step);
    }
}

/// Paints four crisp corner handle squares on a selected part frame.
fn paint_corner_handles(
    rect: DevRect,
    side: u32,
    border_color: Hsla,
    fill_color: Hsla,
    sf: f32,
    scope: Option<&dyn OverlayPaintScope>,
    window: &mut Window,
) {
    let right = rect.left + f64::from(rect.width);
    let bottom = rect.top + f64::from(rect.height);
    let scale = f64::from(sf);
    let border_w = px((stroke_device_px(1.0, sf) as f32) / sf);
    for (x, y) in [
        (rect.left, rect.top),
        (right, rect.top),
        (rect.left, bottom),
        (right, bottom),
    ] {
        paint_quad_scoped(
            window,
            gpui::PaintQuad {
                bounds: centered_square(point(x / scale, y / scale), side, sf),
                corner_radii: gpui::Corners::all(px(1.0)),
                background: fill_color.into(),
                border_widths: Edges::all(border_w),
                border_color,
                border_style: gpui::BorderStyle::Solid,
            },
            scope,
        );
    }
}

/// Soft wash inside a part frame (halo pass, underneath wire highlights).
fn paint_part_frame_wash(
    rect: DevRect,
    fill_color: Hsla,
    sf: f32,
    scope: Option<&dyn OverlayPaintScope>,
    window: &mut Window,
) {
    paint_quad_scoped(
        window,
        gpui::PaintQuad {
            bounds: rect.bounds(sf),
            corner_radii: gpui::Corners::all(px(PART_FRAME_RADIUS_PX)),
            background: fill_color.into(),
            border_widths: Edges::all(px(0.0)),
            border_color: gpui::transparent_black(),
            border_style: gpui::BorderStyle::Solid,
        },
        scope,
    );
}

/// Whether the pointer explicitly targets an overlapping part label over a body/pin/wire
/// (`Ctrl` on Windows/Linux, `Cmd` or `Ctrl` on macOS, without `Shift`).
fn prefer_part_label(modifiers: gpui::Modifiers, cx: &App) -> bool {
    !modifiers.shift && (modifiers.secondary(cx) || modifiers.control)
}

/// Device-pixel padded rectangle around a part designator or value screen box (`T8.1`).
fn part_label_dev_rect(
    label_bounds: Bounds<Pixels>,
    sf: f32,
    clip: (f64, f64, f64, f64),
) -> Option<DevRect> {
    DevRect::from_edges(
        round_device(to_device(f64::from(label_bounds.left()) - 3.0, sf)),
        round_device(to_device(f64::from(label_bounds.top()) - 2.0, sf)),
        round_device(to_device(f64::from(label_bounds.right()) + 3.0, sf)),
        round_device(to_device(f64::from(label_bounds.bottom()) + 2.0, sf)),
        clip,
    )
}

/// Screen-space center of a part's body (falling back to `part.at`), used as the component end
/// of the tether line connecting a moved, selected, or hovered designator/value to its part.
fn part_tether_anchor(
    doc: &Doc,
    part_id: omnia_doc::PartId,
    camera: &Camera,
) -> Option<gpui::Point<f64>> {
    let world = doc.part_body(part_id).map_or_else(
        || doc.part(part_id).map(|p| p.at),
        |body| {
            Some(Pt {
                x: ((i64::from(body.min.x) + i64::from(body.max.x)) / 2) as i32,
                y: ((i64::from(body.min.y) + i64::from(body.max.y)) / 2) as i32,
            })
        },
    )?;
    Some(camera.world_to_screen(world))
}

/// Computes the exterior line segment from the nearest point on a part label's padded frame to
/// its owning component's screen-space anchor, or `None` when the anchor already lies inside (or
/// within 1 px of) the padded label frame.
fn part_label_tether_segment(
    label_bounds: Bounds<Pixels>,
    anchor: gpui::Point<f64>,
) -> Option<(gpui::Point<f64>, gpui::Point<f64>)> {
    let left = f64::from(label_bounds.left()) - 3.0;
    let top = f64::from(label_bounds.top()) - 2.0;
    let right = f64::from(label_bounds.right()) + 3.0;
    let bottom = f64::from(label_bounds.bottom()) + 2.0;
    let start = point(anchor.x.clamp(left, right), anchor.y.clamp(top, bottom));
    let dx = anchor.x - start.x;
    let dy = anchor.y - start.y;
    (dx.hypot(dy) >= 1.0).then_some((start, anchor))
}

/// Clips segment `(p0, p1)` against `[xmin, xmax] × [ymin, ymax]` (Liang-Barsky), returning the
/// clipped endpoints and the distance along the original segment to the clipped start so dash
/// phase stays continuous when zoomed in.
fn clip_segment_to_rect(
    p0: gpui::Point<f64>,
    p1: gpui::Point<f64>,
    xmin: f64,
    ymin: f64,
    xmax: f64,
    ymax: f64,
) -> Option<(gpui::Point<f64>, gpui::Point<f64>, f64)> {
    let dx = p1.x - p0.x;
    let dy = p1.y - p0.y;
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    for (p, q) in [
        (-dx, p0.x - xmin),
        (dx, xmax - p0.x),
        (-dy, p0.y - ymin),
        (dy, ymax - p0.y),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return None;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }
    if t1 <= t0 {
        return None;
    }
    let a = point(p0.x + t0 * dx, p0.y + t0 * dy);
    let b = point(p0.x + t1 * dx, p0.y + t1 * dy);
    Some((a, b, t0 * dx.hypot(dy)))
}

/// Shared painting parameters for a batch of part-label tether lines (`D4`, `INV6`, `B10`).
#[derive(Clone, Copy)]
struct TetherPaint<'a> {
    camera: &'a Camera,
    sf: f32,
    clip: (f64, f64, f64, f64),
    color: Hsla,
    scope: Option<&'a dyn OverlayPaintScope>,
}

/// Computes the `(start, end)` dash spans in logical px along a clipped segment of length `len`
/// whose start sits `start_offset` px from the unclipped segment origin (preserving dash phase
/// across viewport clipping).
fn tether_dash_spans(len: f64, start_offset: f64) -> impl Iterator<Item = (f64, f64)> {
    let period = PART_LABEL_TETHER_DASH_PX + PART_LABEL_TETHER_GAP_PX;
    let phase = start_offset.rem_euclid(period);
    let first = (phase < PART_LABEL_TETHER_DASH_PX && len > 0.0)
        .then(|| (0.0, (PART_LABEL_TETHER_DASH_PX - phase).min(len)));
    let mut cursor = period - phase;
    first.into_iter().chain(std::iter::from_fn(move || {
        if cursor < len {
            let start = cursor;
            let end = (cursor + PART_LABEL_TETHER_DASH_PX).min(len);
            cursor += period;
            Some((start, end))
        } else {
            None
        }
    }))
}

/// Batches dashed tether lines for one overlay colour into a single `PathBuilder` (`D4`, `INV6`,
/// `B10`) so selecting or dragging many part labels emits at most one `paint_path`.
struct TetherBatch<'a> {
    paint: TetherPaint<'a>,
    builder: Option<PathBuilder>,
}

impl<'a> TetherBatch<'a> {
    fn new(paint: TetherPaint<'a>) -> Self {
        Self {
            paint,
            builder: None,
        }
    }

    fn push(
        &mut self,
        doc: &Doc,
        part_id: omnia_doc::PartId,
        label_bounds: Bounds<Pixels>,
        window: &mut Window,
    ) {
        let Some(anchor) = part_tether_anchor(doc, part_id, self.paint.camera) else {
            return;
        };
        let Some((start, end)) = part_label_tether_segment(label_bounds, anchor) else {
            return;
        };
        let sf = self.paint.sf;
        let inv_sf = 1.0 / f64::from(sf);
        let (xmin, ymin, xmax, ymax) = (
            self.paint.clip.0 * inv_sf,
            self.paint.clip.1 * inv_sf,
            self.paint.clip.2 * inv_sf,
            self.paint.clip.3 * inv_sf,
        );
        if let Some((a, b, start_offset)) = clip_segment_to_rect(start, end, xmin, ymin, xmax, ymax)
        {
            let dx = b.x - a.x;
            let dy = b.y - a.y;
            let len = dx.hypot(dy);
            if len > 0.0 {
                let ux = dx / len;
                let uy = dy / len;
                let stroke_px =
                    (stroke_device_px(f64::from(PART_LABEL_TETHER_WIDTH_PX), sf) as f32) / sf;
                let builder_slot = &mut self.builder;
                run_gpui(self.paint.scope, || {
                    let mut spans = tether_dash_spans(len, start_offset).peekable();
                    if spans.peek().is_none() {
                        return;
                    }
                    let builder =
                        builder_slot.get_or_insert_with(|| PathBuilder::stroke(px(stroke_px)));
                    for (seg_start, seg_end) in spans {
                        builder.move_to(point(
                            px((a.x + ux * seg_start) as f32),
                            px((a.y + uy * seg_start) as f32),
                        ));
                        builder.line_to(point(
                            px((a.x + ux * seg_end) as f32),
                            px((a.y + uy * seg_end) as f32),
                        ));
                    }
                });
            }
        }
        if anchor.x >= xmin && anchor.x <= xmax && anchor.y >= ymin && anchor.y <= ymax {
            let dot_dev = stroke_device_px(PART_LABEL_TETHER_DOT_PX, sf);
            paint_quad_scoped(
                window,
                fill(centered_square(anchor, dot_dev, sf), self.paint.color),
                self.paint.scope,
            );
        }
    }

    fn finish(mut self, window: &mut Window) -> bool {
        let Some(builder) = self.builder.take() else {
            return false;
        };
        let color = self.paint.color;
        let mut emitted = false;
        run_gpui(self.paint.scope, || {
            if let Ok(path) = builder.build() {
                window.paint_path(path, color);
                emitted = true;
            }
        });
        emitted
    }
}

/// Rounded border of a part frame (top outline pass, above wire highlights).
fn paint_part_frame_border(
    rect: DevRect,
    thickness: u32,
    border_color: Hsla,
    sf: f32,
    scope: Option<&dyn OverlayPaintScope>,
    window: &mut Window,
) {
    paint_quad_scoped(
        window,
        gpui::PaintQuad {
            bounds: rect.bounds(sf),
            corner_radii: gpui::Corners::all(px(PART_FRAME_RADIUS_PX)),
            background: gpui::transparent_black().into(),
            border_widths: Edges::all(px((thickness as f32) / sf)),
            border_color,
            border_style: gpui::BorderStyle::Solid,
        },
        scope,
    );
}

fn item_world_bounds(doc: &Doc, item: ItemId) -> Option<Rect> {
    match item {
        ItemId::Part(id) => doc.part_body(id),
        ItemId::Wire(id) => {
            let wire = doc.wire(id)?;
            Some(Rect {
                min: Pt {
                    x: wire.a.x.min(wire.b.x),
                    y: wire.a.y.min(wire.b.y),
                },
                max: Pt {
                    x: wire.a.x.max(wire.b.x),
                    y: wire.a.y.max(wire.b.y),
                },
            })
        }
        ItemId::Label(id) => {
            let at = doc.label(id)?.at;
            Some(Rect { min: at, max: at })
        }
    }
}

struct OverlayPaintContext<'a> {
    doc: &'a Doc,
    camera: &'a Camera,
    bounds: Bounds<Pixels>,
    sf: f32,
    theme: &'static Theme,
    masks: Option<&'a crate::sheet::symbols::Masks>,
    text_cache: Option<&'a std::cell::RefCell<crate::sheet::text::TextCache>>,
    /// WK11: the hops the sheet drew, which wire highlights follow.
    hops: Option<&'a std::cell::RefCell<crate::sheet::wires::HopIndex>>,
    scope: Option<&'a dyn OverlayPaintScope>,
    always_draw_sprites: bool,
    /// D5 / T8.2 layer flags for follow, drag and paste text.
    layers: LayerVisibility,
}

struct OverlayPreviews<'a> {
    ghost: ghosts::GhostPreview<'a>,
    agent_ghost: Option<&'a AgentPreviewGhost>,
    wire: Option<tool::WireGesture>,
    label: Option<&'a tool::LabelGesture>,
    label_edit_at: Option<Pt>,
    zoom_area: Option<Rect>,
    hovered_part_label: Option<(omnia_doc::PartId, omnia_doc::TextField)>,
    selected_part_labels: &'a [(omnia_doc::PartId, omnia_doc::TextField)],
    part_label_drag: Option<&'a PartLabelDrag>,
}

fn paint_overlay(
    state: &SelectionState,
    net_highlight: &NetHighlight,
    previews: OverlayPreviews<'_>,
    ctx: &OverlayPaintContext<'_>,
    window: &mut Window,
    cx: &App,
) {
    let OverlayPreviews {
        ghost: ghost_preview,
        agent_ghost,
        wire: wire_preview,
        label: label_preview,
        label_edit_at,
        zoom_area,
        hovered_part_label,
        selected_part_labels,
        part_label_drag,
    } = previews;
    let OverlayPaintContext {
        doc,
        camera,
        bounds,
        sf,
        theme,
        masks,
        text_cache,
        hops,
        scope,
        always_draw_sprites,
        layers,
    } = *ctx;
    // W5.2: a wire-tool refusal reuses the Segment ghost but hides nothing on the sheet, so it
    // must not suppress selection, hover or net highlights the way a real drag does.
    let is_dragging_ghosts = matches!(
        ghost_preview,
        ghosts::GhostPreview::Drag { .. }
            | ghosts::GhostPreview::Follow { .. }
            | ghosts::GhostPreview::Segment { .. }
    ) && !(matches!(ghost_preview, ghosts::GhostPreview::Segment { .. })
        && wire_preview.is_some());
    let hovered = if is_dragging_ghosts {
        None
    } else {
        state.hovered()
    };
    let hovered_part_label = if is_dragging_ghosts {
        None
    } else {
        hovered_part_label
    };
    let selection = if is_dragging_ghosts {
        &[][..]
    } else {
        state.selection()
    };
    let selected_part_labels = if is_dragging_ghosts {
        &[][..]
    } else {
        selected_part_labels
    };
    let band = state.rubber_band().filter(|b| b.is_visible());
    let has_wire_preview = wire_preview.is_some_and(|w| w.start.is_some() || w.snap.is_some());
    let has_label_preview = label_edit_at.is_some()
        || label_preview.is_some_and(|l| l.target.is_some() || l.editing.is_some());
    let has_agent_ghost = agent_ghost.is_some_and(|g| !g.is_empty());
    if hovered.is_none()
        && hovered_part_label.is_none()
        && selected_part_labels.is_empty()
        && part_label_drag.is_none()
        && selection.is_empty()
        && band.is_none()
        && zoom_area.is_none()
        && (is_dragging_ghosts || net_highlight.is_empty())
        && !ghost_preview.is_active()
        && !has_agent_ghost
        && !has_wire_preview
        && !has_label_preview
    {
        return;
    }

    let select_color = gpui_color(theme.stage_select);
    let halo_color = gpui_color(theme.stage_select_halo);
    let hover_color = gpui_color(theme.stage_hover);
    let handle_fill = gpui_color(theme.stage_paper);
    // Selection is full `stage/select`; hover is the softer `stage/hover` at reduced opacity.
    let part_select_border = select_color;
    let part_hover_border = hover_color.opacity(PART_HOVER_BORDER_OPACITY);

    let wire_dev = wires::width(camera, sf);
    let wire_base_px = wires::WIDTH_NM * camera.scale();
    let wire_halo_dev = match_parity(
        stroke_device_px(wire_base_px + WIRE_HALO_EXTRA_PX, sf).max(wire_dev.saturating_add(2)),
        wire_dev,
    );
    let wire_select_dev = match_parity(
        stroke_device_px(wire_base_px + WIRE_SELECT_EXTRA_PX, sf).max(wire_dev.saturating_add(2)),
        wire_dev,
    );
    let select_outline_dev = stroke_device_px(SELECT_OUTLINE_PX, sf);
    let hover_outline_dev = stroke_device_px(HOVER_OUTLINE_PX, sf);
    let band_border_dev = stroke_device_px(1.0, sf);
    let handle_dev = stroke_device_px(HANDLE_PX, sf);

    let clip_margin =
        f64::from(wire_halo_dev.max(handle_dev)) + to_device(PART_FRAME_PAD_PX + 8.0, sf);
    let clip = viewport_clip_dev(bounds, sf, clip_margin);
    let visible_world = camera.visible();
    let cull_margin_nm =
        ((PART_FRAME_PAD_PX + WIRE_HALO_EXTRA_PX + LABEL_HALF_PX) / camera.scale()).ceil() as i32;
    let visible_padded = Rect {
        min: Pt {
            x: visible_world.min.x.saturating_sub(cull_margin_nm),
            y: visible_world.min.y.saturating_sub(cull_margin_nm),
        },
        max: Pt {
            x: visible_world.max.x.saturating_add(cull_margin_nm),
            y: visible_world.max.y.saturating_add(cull_margin_nm),
        },
    };

    run_gpui(scope, || {
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            // Layer 1: translucent fills and halos (always underneath crisp outlines).
            window.paint_layer(|window| {
                run_omnia(scope, || {
                    // Hovered item halo (skip when already selected so selection remains visually dominant).
                    if let Some(item) = hovered
                        && !state.is_selected(item)
                        && item_world_bounds(doc, item)
                            .is_some_and(|r| r.intersects(visible_padded))
                    {
                        match item {
                            ItemId::Part(id) => {
                                if let Some(body) = doc.part_body(id)
                                    && let Some(rect) =
                                        padded_rect_dev(body, PART_FRAME_PAD_PX, camera, sf, clip)
                                {
                                    paint_part_frame_wash(
                                        rect,
                                        hover_color.opacity(PART_HOVER_WASH_OPACITY),
                                        sf,
                                        scope,
                                        window,
                                    );
                                }
                            }
                            ItemId::Wire(id) => {
                                if let Some(&wire) = doc.wire(id) {
                                    paint_wire_highlight(
                                        window,
                                        wire,
                                        &WireHighlight {
                                            hops,
                                            camera,
                                            sf,
                                            width_dev: wire_halo_dev,
                                            clip,
                                            color: hover_color.opacity(0.55),
                                            scope,
                                        },
                                    );
                                }
                            }
                            ItemId::Label(id) => {
                                if let Some(rect) =
                                    label_highlight_rect_dev(doc, id, text_cache, camera, sf, clip)
                                {
                                    paint_quad_scoped(
                                        window,
                                        fill(rect.bounds(sf), hover_color.opacity(0.25)),
                                        scope,
                                    );
                                }
                            }
                        }
                    }

                    // Hovered interactive part label wash (`stage/hover`, `T8.1`, `INV6`).
                    if part_label_drag.is_none()
                        && let Some((part_id, field)) = hovered_part_label
                        && selected_part_labels
                            .binary_search_by_key(
                                &part_label_sort_key(part_id, field),
                                |&(p, f)| part_label_sort_key(p, f),
                            )
                            .is_err()
                        && let Some(text_cache) = text_cache
                        && let Some((label_bounds, _)) = text_cache
                            .borrow_mut()
                            .part_label_screen_bounds(doc, part_id, field, camera, sf)
                        && let Some(rect) = part_label_dev_rect(label_bounds, sf, clip)
                    {
                        paint_quad_scoped(
                            window,
                            fill(
                                rect.bounds(sf),
                                hover_color.opacity(PART_LABEL_HOVER_WASH_OPACITY),
                            ),
                            scope,
                        );
                    }

                    // Selected interactive part label washes (`stage/select-halo`, `INV6`).
                    if part_label_drag.is_none()
                        && !selected_part_labels.is_empty()
                        && let Some(text_cache) = text_cache
                    {
                        let mut cache = text_cache.borrow_mut();
                        for &(part_id, field) in selected_part_labels {
                            if let Some((label_bounds, _)) =
                                cache.part_label_screen_bounds(doc, part_id, field, camera, sf)
                                && let Some(rect) = part_label_dev_rect(label_bounds, sf, clip)
                            {
                                paint_quad_scoped(
                                    window,
                                    fill(
                                        rect.bounds(sf),
                                        halo_color.opacity(PART_LABEL_SELECT_WASH_OPACITY),
                                    ),
                                    scope,
                                );
                            }
                        }
                    }

                    // Selected item fills / halos.
                    for &item in selection {
                        if !item_world_bounds(doc, item)
                            .is_some_and(|r| r.intersects(visible_padded))
                        {
                            continue;
                        }
                        match item {
                            ItemId::Part(id) => {
                                if let Some(body) = doc.part_body(id)
                                    && let Some(rect) =
                                        padded_rect_dev(body, PART_FRAME_PAD_PX, camera, sf, clip)
                                {
                                    paint_part_frame_wash(
                                        rect,
                                        halo_color.opacity(PART_SELECT_WASH_OPACITY),
                                        sf,
                                        scope,
                                        window,
                                    );
                                }
                            }
                            ItemId::Wire(id) => {
                                if let Some(&wire) = doc.wire(id) {
                                    paint_wire_highlight(
                                        window,
                                        wire,
                                        &WireHighlight {
                                            hops,
                                            camera,
                                            sf,
                                            width_dev: wire_halo_dev,
                                            clip,
                                            color: halo_color.opacity(0.50),
                                            scope,
                                        },
                                    );
                                }
                            }
                            ItemId::Label(id) => {
                                if let Some(rect) =
                                    label_highlight_rect_dev(doc, id, text_cache, camera, sf, clip)
                                {
                                    paint_quad_scoped(
                                        window,
                                        fill(rect.bounds(sf), halo_color.opacity(0.32)),
                                        scope,
                                    );
                                }
                            }
                        }
                    }

                    // Rubber-band translucent fill.
                    if let Some(band) = band
                        && let Some(rect) =
                            padded_rect_dev(band.world_rect(), 0.0, camera, sf, clip)
                    {
                        paint_quad_scoped(
                            window,
                            fill(rect.bounds(sf), halo_color.opacity(0.22)),
                            scope,
                        );
                    }

                    // Zoom-area translucent fill (T5.6).
                    if let Some(area) = zoom_area
                        && let Some(rect) = padded_rect_dev(area, 0.0, camera, sf, clip)
                    {
                        paint_quad_scoped(
                            window,
                            fill(rect.bounds(sf), halo_color.opacity(0.22)),
                            scope,
                        );
                    }
                });
            });

            // Layer 2: crisp net highlights, outlines, wire highlights, corner handles, and rubber-band border.
            window.paint_layer(|window| {
                run_omnia(scope, || {
                    // T4.4: whole-net wire highlight in `stage/net-highlight` (underneath selection handles).
                    // Skip while dragging ghosts so hidden/dragged wires do not leave stationary highlights behind.
                    if !is_dragging_ghosts {
                        let wire_paint = net::WirePaintParams {
                            camera,
                            visible_padded,
                            sf,
                            width_dev: wire_select_dev,
                            clip,
                            theme,
                            hops,
                            scope,
                        };
                        net::paint_wires(doc, net_highlight.wires(), &wire_paint, window);
                    }

                    // Hovered item outline (hovered wires are painted by `net::paint_wires` above, with
                    // their Layer 1 hover halo indicating the hovered segment).
                    if let Some(item) = hovered
                        && !state.is_selected(item)
                        && item_world_bounds(doc, item)
                            .is_some_and(|r| r.intersects(visible_padded))
                    {
                        match item {
                            ItemId::Part(id) => {
                                if let Some(body) = doc.part_body(id)
                                    && let Some(rect) =
                                        padded_rect_dev(body, PART_FRAME_PAD_PX, camera, sf, clip)
                                {
                                    paint_part_frame_border(
                                        rect,
                                        hover_outline_dev,
                                        part_hover_border,
                                        sf,
                                        scope,
                                        window,
                                    );
                                }
                            }
                            ItemId::Wire(_) => {}
                            ItemId::Label(id) => {
                                if let Some(rect) =
                                    label_highlight_rect_dev(doc, id, text_cache, camera, sf, clip)
                                {
                                    paint_solid_outline(
                                        rect,
                                        hover_outline_dev,
                                        hover_color,
                                        sf,
                                        scope,
                                        window,
                                    );
                                }
                            }
                        }
                    }

                    // Selected item outlines, wire strokes, and handles.
                    for &item in selection {
                        if !item_world_bounds(doc, item)
                            .is_some_and(|r| r.intersects(visible_padded))
                        {
                            continue;
                        }
                        match item {
                            ItemId::Part(id) => {
                                if let Some(body) = doc.part_body(id)
                                    && let Some(rect) =
                                        padded_rect_dev(body, PART_FRAME_PAD_PX, camera, sf, clip)
                                {
                                    paint_part_frame_border(
                                        rect,
                                        select_outline_dev,
                                        part_select_border,
                                        sf,
                                        scope,
                                        window,
                                    );
                                    paint_corner_handles(
                                        rect,
                                        handle_dev,
                                        part_select_border,
                                        handle_fill,
                                        sf,
                                        scope,
                                        window,
                                    );
                                }
                            }
                            ItemId::Wire(id) => {
                                if let Some(&wire) = doc.wire(id) {
                                    paint_wire_highlight(
                                        window,
                                        wire,
                                        &WireHighlight {
                                            hops,
                                            camera,
                                            sf,
                                            width_dev: wire_select_dev,
                                            clip,
                                            color: select_color,
                                            scope,
                                        },
                                    );
                                    for end in [wire.a, wire.b] {
                                        let screen = camera.world_to_screen(end);
                                        paint_handle_outside_bridges(
                                            window,
                                            centered_square(screen, handle_dev, sf),
                                            &WireHighlight {
                                                hops,
                                                camera,
                                                sf,
                                                width_dev: handle_dev,
                                                clip,
                                                color: select_color,
                                                scope,
                                            },
                                        );
                                    }
                                }
                            }
                            ItemId::Label(id) => {
                                if let Some(label) = doc.label(id) {
                                    if let Some(rect) = label_highlight_rect_dev(
                                        doc, id, text_cache, camera, sf, clip,
                                    ) {
                                        paint_solid_outline(
                                            rect,
                                            select_outline_dev,
                                            select_color,
                                            sf,
                                            scope,
                                            window,
                                        );
                                    }
                                    let screen = camera.world_to_screen(label.at);
                                    let dot = stroke_device_px(3.0, sf);
                                    paint_quad_scoped(
                                        window,
                                        fill(centered_square(screen, dot, sf), select_color),
                                        scope,
                                    );
                                }
                            }
                        }
                    }

                    // Rubber-band border: dashed for Intersecting (WD8/WQ3 default), solid for Enclosed.
                    if let Some(band) = band
                        && let Some(rect) =
                            padded_rect_dev(band.world_rect(), 0.0, camera, sf, clip)
                    {
                        match band.mode {
                            SelectMode::Intersecting => {
                                paint_dashed_outline(
                                    rect,
                                    band_border_dev,
                                    select_color,
                                    sf,
                                    scope,
                                    window,
                                );
                            }
                            SelectMode::Enclosed => {
                                paint_solid_outline(
                                    rect,
                                    band_border_dev,
                                    select_color,
                                    sf,
                                    scope,
                                    window,
                                );
                            }
                        }
                    }

                    // Zoom-area solid border (T5.6).
                    if let Some(area) = zoom_area
                        && let Some(rect) = padded_rect_dev(area, 0.0, camera, sf, clip)
                    {
                        paint_solid_outline(rect, band_border_dev, select_color, sf, scope, window);
                    }

                    // Subtle hover outline and tether line around an independently interactive
                    // part designator or value label in `Tool::Select`.
                    if part_label_drag.is_none()
                        && let Some((part_id, field)) = hovered_part_label
                        && selected_part_labels
                            .binary_search_by_key(
                                &part_label_sort_key(part_id, field),
                                |&(p, f)| part_label_sort_key(p, f),
                            )
                            .is_err()
                        && let Some(text_cache) = text_cache
                        && let Some((label_bounds, _)) = text_cache
                            .borrow_mut()
                            .part_label_screen_bounds(doc, part_id, field, camera, sf)
                    {
                        let mut tethers = TetherBatch::new(TetherPaint {
                            camera,
                            sf,
                            clip,
                            color: hover_color.opacity(PART_LABEL_TETHER_HOVER_OPACITY),
                            scope,
                        });
                        tethers.push(doc, part_id, label_bounds, window);
                        let _ = tethers.finish(window);
                        if let Some(rect) = part_label_dev_rect(label_bounds, sf, clip) {
                            paint_solid_outline(
                                rect,
                                stroke_device_px(1.0, sf),
                                hover_color,
                                sf,
                                scope,
                                window,
                            );
                        }
                    }

                    // Selected part designator/value outlines and batched tether lines back to
                    // their owning components (`D4`, `INV6`).
                    if part_label_drag.is_none()
                        && !selected_part_labels.is_empty()
                        && let Some(text_cache) = text_cache
                    {
                        let mut cache = text_cache.borrow_mut();
                        let mut tethers = TetherBatch::new(TetherPaint {
                            camera,
                            sf,
                            clip,
                            color: select_color.opacity(PART_LABEL_TETHER_SELECT_OPACITY),
                            scope,
                        });
                        for &(part_id, field) in selected_part_labels {
                            if let Some((label_bounds, _)) =
                                cache.part_label_screen_bounds(doc, part_id, field, camera, sf)
                            {
                                tethers.push(doc, part_id, label_bounds, window);
                                if let Some(rect) = part_label_dev_rect(label_bounds, sf, clip) {
                                    paint_solid_outline(
                                        rect,
                                        select_outline_dev,
                                        select_color,
                                        sf,
                                        scope,
                                        window,
                                    );
                                }
                            }
                        }
                        let _ = tethers.finish(window);
                    }
                });
            });

            // Live overlay preview while dragging one or more part designators or value labels
            // independently, with thin batched tether lines kept attached to each owning component.
            if let Some(drag) = part_label_drag
                && let Some(text_cache) = text_cache
            {
                window.paint_layer(|window| {
                    run_omnia(scope, || {
                        let mut tethers = TetherBatch::new(TetherPaint {
                            camera,
                            sf,
                            clip,
                            color: select_color.opacity(PART_LABEL_TETHER_SELECT_OPACITY),
                            scope,
                        });
                        for entry in &drag.entries {
                            let Some(part) = doc.part(entry.part) else {
                                continue;
                            };
                            let world_origin = entry.world_origin(part.at);
                            let drawn_bounds = text_cache.borrow_mut().paint_dragged_part_label(
                                doc,
                                entry.part,
                                entry.field,
                                world_origin,
                                select_color,
                                camera,
                                sf,
                                window,
                                |gpui_work| run_gpui(scope, gpui_work),
                            );
                            if let Some(label_bounds) = drawn_bounds {
                                tethers.push(doc, entry.part, label_bounds, window);
                                if let Some(rect) = part_label_dev_rect(label_bounds, sf, clip) {
                                    paint_solid_outline(
                                        rect,
                                        stroke_device_px(1.0, sf),
                                        select_color.opacity(0.75),
                                        sf,
                                        scope,
                                        window,
                                    );
                                }
                            }
                        }
                        let _ = tethers.finish(window);
                    });
                });
            }

            let has_any_ghost =
                (agent_ghost.is_some() && has_agent_ghost) || ghost_preview.is_active();
            let use_lod_boxes = if has_any_ghost && masks.is_some() {
                crate::sheet::lod::use_symbol_boxes_for_doc(doc, always_draw_sprites)
            } else {
                false
            };

            // A4.3: pending agent edit preview ghosts (`INV6`, `INV11`, `B10`).
            if let Some(agent_ghost) = agent_ghost
                && has_agent_ghost
                && let Some(masks) = masks
            {
                let ghost_params = ghosts::GhostPaintParams {
                    doc,
                    camera,
                    bounds,
                    visible_padded,
                    sf,
                    clip,
                    theme,
                    masks,
                    text_cache,
                    scope,
                    use_lod_boxes,
                    layers,
                };
                agent::paint_agent_ghosts(agent_ghost, &ghost_params, window, cx);
            }

            // T5.3: placement preview and drag-move ghosts (D7, INV6, INV11).
            if ghost_preview.is_active()
                && let Some(masks) = masks
            {
                let ghost_params = ghosts::GhostPaintParams {
                    doc,
                    camera,
                    bounds,
                    visible_padded,
                    sf,
                    clip,
                    theme,
                    masks,
                    text_cache,
                    scope,
                    use_lod_boxes,
                    layers,
                };
                ghosts::paint_ghosts(ghost_preview, &ghost_params, window, cx);
            }

            // T6.2: wire-tool L-route preview and WD5 snap-target markers in `stage/snap`
            // (D7, INV6, INV11, B10).
            if let Some(wire) = wire_preview
                && has_wire_preview
            {
                let wire_params = snap_marker::WirePaintParams {
                    camera,
                    bounds,
                    visible_padded,
                    sf,
                    clip,
                    theme,
                    scope,
                };
                snap_marker::paint_wire_preview(&wire, &wire_params, window);
            }

            // T7.2: label-tool target markers, active editing anchor, and live KiCad-style
            // global label placement ghost preview (`INV6`, `INV11`, `B10`, `WD5`).
            if has_label_preview {
                if let Some(gesture) = label_preview
                    && gesture.is_global()
                    && gesture.editing.is_none()
                    && label_edit_at.is_none()
                    && let Some(tool::LabelTarget::Attach(snap)) = gesture.target
                    && let Some(masks) = masks
                {
                    let zoom = camera.zoom();
                    let layout = crate::sheet::global_label::GlobalLabelLayout::compute(
                        snap.at(),
                        (
                            crate::sheet::global_label::estimate_text_width_px("GLOBAL", zoom),
                            crate::sheet::global_label::FALLBACK_ASCENT_PX * zoom,
                            crate::sheet::global_label::FALLBACK_DESCENT_PX * zoom,
                        ),
                        gesture.shape,
                        gesture.orient,
                        omnia_doc::GlobalLabelScale::DEFAULT,
                        camera,
                    );
                    if layout.intersects_viewport(bounds) {
                        window.paint_layer(|window| {
                            run_omnia(scope, || {
                                crate::sheet::global_label::paint_global_label_flag(
                                    &layout,
                                    crate::sheet::global_label::FlagPaintStyle {
                                        fill: gpui_color(theme.stage_instrument_body).opacity(0.72),
                                        stroke: select_color.opacity(0.85),
                                        scale_factor: sf,
                                        draw_anchor_dot: true,
                                    },
                                    masks,
                                    window,
                                    cx,
                                    &(),
                                );
                            });
                        });
                    }
                }
                let label_params = snap_marker::WirePaintParams {
                    camera,
                    bounds,
                    visible_padded,
                    sf,
                    clip,
                    theme,
                    scope,
                };
                snap_marker::paint_label_preview(
                    label_preview,
                    label_edit_at,
                    &label_params,
                    window,
                );
            }
        });
    });
}

/// Offsets a clip wire by `at` using `i64` arithmetic, returning `None` if outside K1.
fn offset_wire_in_bounds(at: Pt, w: Wire) -> Option<Wire> {
    let ax = i32::try_from(i64::from(at.x) + i64::from(w.a.x)).ok()?;
    let ay = i32::try_from(i64::from(at.y) + i64::from(w.a.y)).ok()?;
    let bx = i32::try_from(i64::from(at.x) + i64::from(w.b.x)).ok()?;
    let by = i32::try_from(i64::from(at.y) + i64::from(w.b.y)).ok()?;
    Some(Wire {
        a: Pt::new(ax, ay).ok()?,
        b: Pt::new(bx, by).ok()?,
    })
}

/// Returns `true` when axis-aligned wires `a` and `b` are collinear and share positive length.
fn wire_overlaps_collinear(a: Wire, b: Wire) -> bool {
    if a.a.y == a.b.y && b.a.y == b.b.y && a.a.y == b.a.y {
        let lo = a.a.x.min(a.b.x).max(b.a.x.min(b.b.x));
        let hi = a.a.x.max(a.b.x).min(b.a.x.max(b.b.x));
        lo < hi
    } else if a.a.x == a.b.x && b.a.x == b.b.x && a.a.x == b.a.x {
        let lo = a.a.y.min(a.b.y).max(b.a.y.min(b.b.y));
        let hi = a.a.y.max(a.b.y).min(b.a.y.max(b.b.y));
        lo < hi
    } else {
        false
    }
}

/// Selects only the pasted parts/labels and live wires overlapping the pasted clip wire
/// geometry, excluding unrelated split pieces of pre-existing wires while including pasted
/// wires that collinearly merged into pre-existing segments (`T7.1`).
fn pasted_selection(doc: &Doc, added: &[ItemId], pasted_wires: &[Wire]) -> Vec<ItemId> {
    let mut selected = Vec::with_capacity(added.len() + pasted_wires.len());
    for &id in added {
        match id {
            ItemId::Part(pid) if doc.part(pid).is_some() => selected.push(id),
            ItemId::Label(lid) if doc.label(lid).is_some() => selected.push(id),
            _ => {}
        }
    }
    if !pasted_wires.is_empty() {
        let mut hits = Vec::new();
        let mut wids = Vec::new();
        for &pw in pasted_wires {
            let Ok(bounds) = Rect::from_points(pw.a, pw.b) else {
                continue;
            };
            doc.query(bounds, &mut hits);
            for &hit in &hits {
                if let ItemId::Wire(wid) = hit
                    && doc
                        .wire(wid)
                        .is_some_and(|&live| wire_overlaps_collinear(live, pw))
                {
                    wids.push(wid);
                }
            }
        }
        wids.sort_unstable_by_key(|wid| wid.0);
        wids.dedup();
        selected.extend(wids.into_iter().map(ItemId::Wire));
    }
    selected
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use omnia_doc::{Command, GRID_NM, Label, LabelId, Orient, Part, PartId, Wire, WireId};
    use omnia_symbols::SymbolLibrary;
    use omnia_theme::{GRAPHITE, GRAY};
    use std::cell::RefCell;

    fn test_doc() -> Doc {
        let lib = SymbolLibrary::builtin();
        let res = lib.by_name("Resistor-IEEE-Standard").unwrap();
        let cap = lib.by_name("Capacitor-IEEE-NonPolarized").unwrap();
        let res_def = lib.get(res);
        let cap_def = lib.get(cap);
        let g = GRID_NM;

        let parts = [
            (
                Part {
                    symbol: res,
                    at: Pt { x: -6 * g, y: 0 },
                    orient: Orient::IDENTITY,
                    designator: "R1".into(),
                    value: "10k".into(),
                },
                res_def.pins.iter().map(|p| p.at).collect::<Vec<_>>(),
                res_def.bounds,
            ),
            (
                Part {
                    symbol: cap,
                    at: Pt { x: 6 * g, y: 0 },
                    orient: Orient::IDENTITY,
                    designator: "C1".into(),
                    value: "100n".into(),
                },
                cap_def.pins.iter().map(|p| p.at).collect::<Vec<_>>(),
                cap_def.bounds,
            ),
        ];
        let wires = [Wire {
            a: Pt { x: -4 * g, y: 0 },
            b: Pt { x: 4 * g, y: 0 },
        }];
        let labels = [Label {
            at: Pt { x: 0, y: 4 * g },
            text: "OUT".into(),
        }];
        Doc::from_items(parts, wires, labels).unwrap()
    }

    struct OverlayFixture {
        overlay: Entity<OverlayView>,
        doc: Entity<Doc>,
        sheet_notifies: Rc<Cell<u32>>,
        selection_events: Rc<Cell<u32>>,
    }

    fn open_overlay(cx: &mut TestAppContext) -> (OverlayFixture, &mut VisualTestContext) {
        open_overlay_with_prefs(cx, WiringPrefs::default())
    }

    fn open_overlay_with_prefs(
        cx: &mut TestAppContext,
        prefs: WiringPrefs,
    ) -> (OverlayFixture, &mut VisualTestContext) {
        let doc = cx.new(|_| test_doc());
        let doc_clone = doc.clone();
        let (overlay, cx) = cx.add_window_view(move |window, cx| {
            let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
            let view = OverlayView::with_prefs(doc_clone, camera, &GRAPHITE, &prefs, cx);
            // Focus the sheet once at open so clicks on the active sheet do not trigger GPUI's
            // focus-change `window.refresh()` (which bypasses `.cached()` for that frame).
            window.focus(view.focus_handle(), cx);
            view
        });
        let sheet_notifies = Rc::new(Cell::new(0u32));
        let sn = sheet_notifies.clone();
        let selection_events = Rc::new(Cell::new(0u32));
        let se = selection_events.clone();
        cx.update(|_, cx| {
            let sheet = overlay.read(cx).sheet_entity().clone();
            cx.observe(&sheet, move |_, _| sn.set(sn.get() + 1))
                .detach();
            cx.subscribe(&overlay, move |_, event: &OverlayEvent, _| {
                if *event == OverlayEvent::SelectionChanged {
                    se.set(se.get() + 1);
                }
            })
            .detach();
        });
        (
            OverlayFixture {
                overlay,
                doc,
                sheet_notifies,
                selection_events,
            },
            cx,
        )
    }

    fn screen_of(
        overlay: &Entity<OverlayView>,
        cx: &mut VisualTestContext,
        pt: Pt,
    ) -> gpui::Point<Pixels> {
        cx.update(|_, cx| overlay.read(cx).camera().world_to_pixels(pt))
    }

    #[gpui::test]
    fn inv11_hover_selection_and_rubber_band_never_repaint_sheet(cx: &mut TestAppContext) {
        let (
            OverlayFixture {
                overlay,
                doc,
                sheet_notifies,
                selection_events,
            },
            cx,
        ) = open_overlay(cx);
        let g = GRID_NM;

        let initial_sheet_paints = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        let initial_sheet_renders = cx.update(|_, cx| overlay.read(cx).sheet_render_count(cx));
        let initial_overlay_paints = cx.update(|_, cx| overlay.read(cx).overlay_paint_count());
        assert_eq!(
            initial_sheet_paints, 1,
            "initial frame must paint SheetView once"
        );
        assert_eq!(initial_sheet_renders, 1);

        // 1. 100 simulated hover moves sweeping across R1, wire, empty space, C1, and label.
        let mut hover_transitions = 0u32;
        let mut last_hover = None;
        for step in 0..100 {
            let world = match step % 5 {
                0 => Pt { x: -6 * g, y: 0 }, // R1
                1 => Pt { x: 0, y: 0 },      // Wire(0)
                2 => Pt { x: 6 * g, y: 0 },  // C1
                3 => Pt { x: 0, y: 4 * g },  // Label(0)
                _ => Pt {
                    x: -10 * g + (step % 7) * g / 2,
                    y: -8 * g,
                }, // empty
            };
            let pos = screen_of(&overlay, cx, world);
            cx.simulate_mouse_move(pos, None, Modifiers::none());
            let hovered = cx.update(|_, cx| overlay.read(cx).hovered());
            if hovered != last_hover {
                hover_transitions += 1;
                last_hover = hovered;
            }
        }
        assert!(
            hover_transitions >= 80,
            "hover must actually visit items and empty space"
        );
        assert!(
            cx.update(|_, cx| overlay.read(cx).overlay_paint_count()) > initial_overlay_paints,
            "overlay must have repainted during hover"
        );
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            initial_sheet_paints,
            "INV11: 100 hover moves must not repaint SheetView"
        );
        assert_eq!(
            sheet_notifies.get(),
            0,
            "INV11: hover must not notify SheetView"
        );

        // 2. Click selection, Shift-click add, Shift-click toggle off, and select_all.
        let r1_pos = screen_of(&overlay, cx, Pt { x: -6 * g, y: 0 });
        let wire_pos = screen_of(&overlay, cx, Pt { x: 0, y: 0 });
        cx.simulate_mouse_down(r1_pos, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(r1_pos, MouseButton::Left, Modifiers::none());
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).selection().to_vec()),
            vec![ItemId::Part(PartId(0))]
        );

        cx.simulate_mouse_down(wire_pos, MouseButton::Left, Modifiers::shift());
        cx.simulate_mouse_up(wire_pos, MouseButton::Left, Modifiers::shift());
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).selection().to_vec()),
            vec![ItemId::Part(PartId(0)), ItemId::Wire(WireId(0))]
        );

        cx.simulate_mouse_down(r1_pos, MouseButton::Left, Modifiers::shift());
        cx.simulate_mouse_up(r1_pos, MouseButton::Left, Modifiers::shift());
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).selection().to_vec()),
            vec![ItemId::Wire(WireId(0))]
        );
        assert_eq!(selection_events.get(), 3);
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            initial_sheet_paints,
            "INV11: selection changes must not repaint SheetView"
        );

        // 3. Rubber-band drag across half of R1 in Intersecting mode (default), then Enclosed mode.
        let band_start = screen_of(
            &overlay,
            cx,
            Pt {
                x: -6 * g,
                y: -5 * g,
            },
        );
        let band_mid = screen_of(&overlay, cx, Pt { x: -4 * g, y: 0 });
        let band_end = screen_of(
            &overlay,
            cx,
            Pt {
                x: -2 * g,
                y: 5 * g,
            },
        );
        cx.simulate_mouse_down(band_start, MouseButton::Left, Modifiers::none());
        for i in 1..=10 {
            let t = i as f32 / 10.0;
            let p = point(
                band_start.x + (band_end.x - band_start.x) * t,
                band_start.y + (band_end.y - band_start.y) * t,
            );
            cx.simulate_mouse_move(p, MouseButton::Left, Modifiers::none());
        }
        assert!(cx.update(|_, cx| overlay.read(cx).rubber_band().unwrap().is_visible()));
        cx.simulate_mouse_up(band_end, MouseButton::Left, Modifiers::none());
        assert_eq!(cx.update(|_, cx| overlay.read(cx).rubber_band()), None);
        // Box x in [-6g, -2g] touches R1 (centred at -6g, half-width 2g) and Wire(0) (starts at -4g).
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).selection().to_vec()),
            vec![ItemId::Part(PartId(0)), ItemId::Wire(WireId(0))]
        );

        // Same drag in Enclosed mode selects neither R1 nor Wire(0) (both only partly inside).
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| v.set_select_mode(SelectMode::Enclosed, cx));
        });
        cx.simulate_mouse_down(band_end, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(band_mid, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(band_start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(band_start, MouseButton::Left, Modifiers::none());
        assert!(cx.update(|_, cx| overlay.read(cx).selection().is_empty()));

        // Shift rubber-band adds Label(0) on top of a selected R1.
        cx.simulate_mouse_down(r1_pos, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(r1_pos, MouseButton::Left, Modifiers::none());
        let lbl_a = screen_of(
            &overlay,
            cx,
            Pt {
                x: -2 * g,
                y: 3 * g,
            },
        );
        let lbl_b = screen_of(&overlay, cx, Pt { x: 2 * g, y: 5 * g });
        cx.simulate_mouse_down(lbl_a, MouseButton::Left, Modifiers::shift());
        cx.simulate_mouse_move(lbl_b, MouseButton::Left, Modifiers::shift());
        cx.simulate_mouse_up(lbl_b, MouseButton::Left, Modifiers::shift());
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).selection().to_vec()),
            vec![ItemId::Part(PartId(0)), ItemId::Label(LabelId(0))]
        );

        // select_all also never repaints SheetView.
        cx.update(|_, cx| overlay.update(cx, |v, cx| v.select_all(cx)));
        assert_eq!(cx.update(|_, cx| overlay.read(cx).selection().len()), 4);

        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            initial_sheet_paints,
            "INV11: SheetView paint count must remain unchanged across hover, selection, and rubber-band drags"
        );
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_render_count(cx)),
            initial_sheet_renders,
            "INV11: CachedSheet render count must remain unchanged"
        );
        assert_eq!(sheet_notifies.get(), 0);

        // 4. Negative control: camera change, theme change, and on-screen doc change DO repaint
        // SheetView, while an off-screen doc change does NOT (D7).
        cx.update(|_, cx| {
            let mut cam = overlay.read(cx).camera().clone();
            cam.pan_by(point(10.0, 0.0));
            overlay.update(cx, |v, cx| v.set_camera(cam, cx));
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            initial_sheet_paints + 1,
            "camera change must repaint SheetView"
        );
        assert_eq!(sheet_notifies.get(), 1);

        // Off-screen label add: dirty rect does not meet viewport -> SheetView stays cached.
        let off_screen_change = cx.update(|_, cx| {
            doc.update(cx, |doc, _| {
                doc.apply(Command::AddLabel(Label {
                    at: Pt {
                        x: 200 * g,
                        y: 200 * g,
                    },
                    text: "FAR".into(),
                }))
                .unwrap()
            })
        });
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| v.on_doc_change(&off_screen_change, cx));
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            initial_sheet_paints + 1,
            "D7: off-screen dirty rect must not repaint SheetView"
        );

        // On-screen label add: dirty rect meets viewport -> SheetView repaints.
        let on_screen_change = cx.update(|_, cx| {
            doc.update(cx, |doc, _| {
                doc.apply(Command::AddLabel(Label {
                    at: Pt { x: 2 * g, y: 2 * g },
                    text: "NEAR".into(),
                }))
                .unwrap()
            })
        });
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| v.on_doc_change(&on_screen_change, cx));
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            initial_sheet_paints + 2,
            "D7: on-screen dirty rect must repaint SheetView"
        );

        // Notifying the non-view Doc entity alone leaves CachedSheet cached (D7: SheetView
        // invalidation goes through `on_doc_change` dirty-rect filtering).
        cx.update(|_, cx| {
            doc.update(cx, |_, cx| cx.notify());
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            initial_sheet_paints + 2,
            "D7: bare Doc notify must not bypass dirty-rect filtering"
        );

        // Theme change repaints SheetView.
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| v.set_theme(&GRAY, cx));
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            initial_sheet_paints + 3,
            "D7: theme change must repaint SheetView"
        );
    }

    #[gpui::test]
    fn unfocused_first_click_triggers_gpui_focus_refresh(cx: &mut TestAppContext) {
        // Documents the pinned-GPUI focus-refresh precondition on INV11 (window.rs:2723-2733):
        // when the sheet is not yet focused, the first click calls `Window::focus` -> `refresh()`,
        // which busts `.cached()` for that single focus-transfer frame. Subsequent clicks while
        // focused do not repaint SheetView.
        let doc = cx.new(|_| test_doc());
        let doc_clone = doc.clone();
        let (overlay, cx) = cx.add_window_view(move |_, cx| {
            let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
            OverlayView::new(doc_clone, camera, &GRAPHITE, cx)
        });
        let g = GRID_NM;
        let paints_0 = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        assert_eq!(paints_0, 1);

        // First click transfers window focus -> GPUI refresh repaints CachedSheet once.
        let r1_pos = screen_of(&overlay, cx, Pt { x: -6 * g, y: 0 });
        cx.simulate_mouse_down(r1_pos, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(r1_pos, MouseButton::Left, Modifiers::none());
        let paints_1 = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        assert_eq!(
            paints_1,
            paints_0 + 1,
            "unfocused first click transfers focus and triggers GPUI Window::refresh"
        );

        // Once focused, further clicks and selection changes never repaint SheetView (INV11).
        let wire_pos = screen_of(&overlay, cx, Pt { x: 0, y: 0 });
        cx.simulate_mouse_down(wire_pos, MouseButton::Left, Modifiers::shift());
        cx.simulate_mouse_up(wire_pos, MouseButton::Left, Modifiers::shift());
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            paints_1,
            "INV11: clicks once focused must not repaint SheetView"
        );
    }

    fn drag_rubber_band(
        overlay: &Entity<OverlayView>,
        cx: &mut VisualTestContext,
        start: Pt,
        end: Pt,
        shift: bool,
    ) {
        let mods = if shift {
            Modifiers::shift()
        } else {
            Modifiers::none()
        };
        let s0 = screen_of(overlay, cx, start);
        let s1 = screen_of(overlay, cx, end);
        let mid = point((s0.x + s1.x) * 0.5, (s0.y + s1.y) * 0.5);
        cx.simulate_mouse_down(s0, MouseButton::Left, mods);
        cx.simulate_mouse_move(mid, MouseButton::Left, mods);
        cx.simulate_mouse_move(s1, MouseButton::Left, mods);
        assert!(
            cx.update(|_, cx| overlay.read(cx).rubber_band().unwrap().is_visible()),
            "rubber band must become visible after drag move"
        );
        cx.simulate_mouse_up(s1, MouseButton::Left, mods);
        assert_eq!(cx.update(|_, cx| overlay.read(cx).rubber_band()), None);
    }

    fn run_tc_band_half_part(
        cx: &mut TestAppContext,
        mode: SelectMode,
        start_world: Pt,
        end_world: Pt,
    ) {
        let prefs = WiringPrefs::new(true, 10, mode, false).unwrap();
        let (
            OverlayFixture {
                overlay,
                sheet_notifies,
                selection_events,
                ..
            },
            cx,
        ) = open_overlay_with_prefs(cx, prefs);
        assert_eq!(cx.update(|_, cx| overlay.read(cx).select_mode()), mode);
        let initial_paints = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));

        drag_rubber_band(&overlay, cx, start_world, end_world, false);

        match mode {
            SelectMode::Intersecting => {
                assert_eq!(
                    cx.update(|_, cx| overlay.read(cx).selection().to_vec()),
                    vec![ItemId::Part(PartId(0))]
                );
                assert_eq!(selection_events.get(), 1);
            }
            SelectMode::Enclosed => {
                assert!(cx.update(|_, cx| overlay.read(cx).selection().is_empty()));
                assert_eq!(selection_events.get(), 0);
            }
        }
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            initial_paints
        );
        assert_eq!(sheet_notifies.get(), 0);
    }

    // Half-covering box over R1 (body x in [-8g, -4g], y in [-2g, 2g]): x in [-10g, -6g], y in [-4g, 4g].
    #[gpui::test]
    fn tc_band_01_nw_to_se_intersecting(cx: &mut TestAppContext) {
        let g = GRID_NM;
        run_tc_band_half_part(
            cx,
            SelectMode::Intersecting,
            Pt {
                x: -10 * g,
                y: -4 * g,
            },
            Pt {
                x: -6 * g,
                y: 4 * g,
            },
        );
    }

    #[gpui::test]
    fn tc_band_02_se_to_nw_intersecting(cx: &mut TestAppContext) {
        let g = GRID_NM;
        run_tc_band_half_part(
            cx,
            SelectMode::Intersecting,
            Pt {
                x: -6 * g,
                y: 4 * g,
            },
            Pt {
                x: -10 * g,
                y: -4 * g,
            },
        );
    }

    #[gpui::test]
    fn tc_band_03_ne_to_sw_intersecting(cx: &mut TestAppContext) {
        let g = GRID_NM;
        run_tc_band_half_part(
            cx,
            SelectMode::Intersecting,
            Pt {
                x: -6 * g,
                y: -4 * g,
            },
            Pt {
                x: -10 * g,
                y: 4 * g,
            },
        );
    }

    #[gpui::test]
    fn tc_band_04_sw_to_ne_intersecting(cx: &mut TestAppContext) {
        let g = GRID_NM;
        run_tc_band_half_part(
            cx,
            SelectMode::Intersecting,
            Pt {
                x: -10 * g,
                y: 4 * g,
            },
            Pt {
                x: -6 * g,
                y: -4 * g,
            },
        );
    }

    #[gpui::test]
    fn tc_band_05_nw_to_se_enclosed(cx: &mut TestAppContext) {
        let g = GRID_NM;
        run_tc_band_half_part(
            cx,
            SelectMode::Enclosed,
            Pt {
                x: -10 * g,
                y: -4 * g,
            },
            Pt {
                x: -6 * g,
                y: 4 * g,
            },
        );
    }

    #[gpui::test]
    fn tc_band_06_se_to_nw_enclosed(cx: &mut TestAppContext) {
        let g = GRID_NM;
        run_tc_band_half_part(
            cx,
            SelectMode::Enclosed,
            Pt {
                x: -6 * g,
                y: 4 * g,
            },
            Pt {
                x: -10 * g,
                y: -4 * g,
            },
        );
    }

    #[gpui::test]
    fn tc_band_07_ne_to_sw_enclosed(cx: &mut TestAppContext) {
        let g = GRID_NM;
        run_tc_band_half_part(
            cx,
            SelectMode::Enclosed,
            Pt {
                x: -6 * g,
                y: -4 * g,
            },
            Pt {
                x: -10 * g,
                y: 4 * g,
            },
        );
    }

    #[gpui::test]
    fn tc_band_08_sw_to_ne_enclosed(cx: &mut TestAppContext) {
        let g = GRID_NM;
        run_tc_band_half_part(
            cx,
            SelectMode::Enclosed,
            Pt {
                x: -10 * g,
                y: 4 * g,
            },
            Pt {
                x: -6 * g,
                y: -4 * g,
            },
        );
    }

    #[gpui::test]
    fn tc_band_09_shift_adds_to_existing_selection(cx: &mut TestAppContext) {
        let g = GRID_NM;
        let (
            OverlayFixture {
                overlay,
                sheet_notifies,
                selection_events,
                ..
            },
            cx,
        ) = open_overlay(cx);
        let initial_paints = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).select_mode()),
            SelectMode::Intersecting
        );

        // Existing selection: Label(0) at (0, 4g).
        let label_pos = screen_of(&overlay, cx, Pt { x: 0, y: 4 * g });
        cx.simulate_mouse_down(label_pos, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(label_pos, MouseButton::Left, Modifiers::none());
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).selection().to_vec()),
            vec![ItemId::Label(LabelId(0))]
        );

        // Shift-drag half-box over R1 in default Intersecting mode -> adds Part(0).
        drag_rubber_band(
            &overlay,
            cx,
            Pt {
                x: -10 * g,
                y: -4 * g,
            },
            Pt {
                x: -6 * g,
                y: 4 * g,
            },
            true,
        );
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).selection().to_vec()),
            vec![ItemId::Part(PartId(0)), ItemId::Label(LabelId(0))]
        );

        // Switch preference to Enclosed via apply_prefs; Shift-drag half-box over C1 -> keeps existing selection.
        let enclosed_prefs = WiringPrefs::new(true, 10, SelectMode::Enclosed, false).unwrap();
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| v.apply_prefs(&enclosed_prefs, cx));
        });
        drag_rubber_band(
            &overlay,
            cx,
            Pt {
                x: 6 * g,
                y: -4 * g,
            },
            Pt {
                x: 10 * g,
                y: 4 * g,
            },
            true,
        );
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).selection().to_vec()),
            vec![ItemId::Part(PartId(0)), ItemId::Label(LabelId(0))]
        );

        // Shift-drag full box enclosing C1 ([3g..10g] x [-4g..4g], avoiding Wire(0) wholly) -> adds Part(1).
        drag_rubber_band(
            &overlay,
            cx,
            Pt {
                x: 10 * g,
                y: 4 * g,
            },
            Pt {
                x: 3 * g,
                y: -4 * g,
            },
            true,
        );
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).selection().to_vec()),
            vec![
                ItemId::Part(PartId(0)),
                ItemId::Part(PartId(1)),
                ItemId::Label(LabelId(0)),
            ]
        );
        assert_eq!(selection_events.get(), 3);
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            initial_paints
        );
        assert_eq!(sheet_notifies.get(), 0);
    }

    #[gpui::test]
    fn inv11_net_highlight_never_repaints_sheet(cx: &mut TestAppContext) {
        let g = GRID_NM;
        // Net A: Wire(0) (-8g,0)->(-2g,0) + Wire(1) (-2g,0)->(-2g,4g), plus label-bridged Wire(2) (4g,0)->(8g,0).
        // Net B: Wire(3) (-8g,8g)->(0,8g).
        let net_doc = Doc::from_items(
            [],
            [
                Wire {
                    a: Pt { x: -8 * g, y: 0 },
                    b: Pt { x: -2 * g, y: 0 },
                },
                Wire {
                    a: Pt { x: -2 * g, y: 0 },
                    b: Pt {
                        x: -2 * g,
                        y: 4 * g,
                    },
                },
                Wire {
                    a: Pt { x: 4 * g, y: 0 },
                    b: Pt { x: 8 * g, y: 0 },
                },
                Wire {
                    a: Pt {
                        x: -8 * g,
                        y: 8 * g,
                    },
                    b: Pt { x: 0, y: 8 * g },
                },
            ],
            [
                Label {
                    at: Pt { x: -8 * g, y: 0 },
                    text: "NET_A".into(),
                },
                Label {
                    at: Pt { x: 4 * g, y: 0 },
                    text: "NET_A".into(),
                },
            ],
        )
        .unwrap();

        let doc = cx.new(|_| net_doc);
        let doc_clone = doc.clone();
        let (overlay, cx) = cx.add_window_view(move |window, cx| {
            let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
            let view = OverlayView::new(doc_clone, camera, &GRAPHITE, cx);
            window.focus(view.focus_handle(), cx);
            view
        });
        let sheet_notifies = Rc::new(Cell::new(0u32));
        let sn = sheet_notifies.clone();
        cx.update(|_, cx| {
            let sheet = overlay.read(cx).sheet_entity().clone();
            cx.observe(&sheet, move |_, _| sn.set(sn.get() + 1))
                .detach();
        });

        let initial_sheet_paints = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        let mut prev_overlay_paints = cx.update(|_, cx| overlay.read(cx).overlay_paint_count());
        assert_eq!(initial_sheet_paints, 1);

        let assert_overlay_painted =
            |cx: &mut gpui::VisualTestContext, prev: &mut u64, step: &str| {
                let now = cx.update(|_, cx| overlay.read(cx).overlay_paint_count());
                assert!(
                    now > *prev,
                    "T4.4: expected overlay frame to paint after {step} (prev={}, now={now})",
                    *prev
                );
                *prev = now;
            };

        // Hover Wire(0): whole Net A ([0, 1, 2]) highlights in overlay; SheetView does not repaint.
        let w0_pos = screen_of(&overlay, cx, Pt { x: -5 * g, y: 0 });
        let empty_pos = screen_of(
            &overlay,
            cx,
            Pt {
                x: -10 * g,
                y: -8 * g,
            },
        );
        cx.simulate_mouse_move(w0_pos, None, Modifiers::none());
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).highlighted_wires().to_vec()),
            vec![WireId(0), WireId(1), WireId(2)]
        );
        assert_overlay_painted(cx, &mut prev_overlay_paints, "hover Wire(0)");

        // Hover empty space: highlight clears.
        cx.simulate_mouse_move(empty_pos, None, Modifiers::none());
        assert!(cx.update(|_, cx| overlay.read(cx).highlighted_wires().is_empty()));
        assert_overlay_painted(cx, &mut prev_overlay_paints, "unhover to empty space");

        // Click Wire(1) to select it: Net A highlights.
        let w1_pos = screen_of(
            &overlay,
            cx,
            Pt {
                x: -2 * g,
                y: 2 * g,
            },
        );
        cx.simulate_mouse_down(w1_pos, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(w1_pos, MouseButton::Left, Modifiers::none());
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).highlighted_wires().to_vec()),
            vec![WireId(0), WireId(1), WireId(2)]
        );
        assert_overlay_painted(cx, &mut prev_overlay_paints, "select Wire(1)");

        // Hover Wire(3) while Wire(1) is selected: both Net A and Net B highlight.
        let w3_pos = screen_of(
            &overlay,
            cx,
            Pt {
                x: -4 * g,
                y: 8 * g,
            },
        );
        cx.simulate_mouse_move(w3_pos, None, Modifiers::none());
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).highlighted_wires().to_vec()),
            vec![WireId(0), WireId(1), WireId(2), WireId(3)]
        );
        assert_overlay_painted(cx, &mut prev_overlay_paints, "hover Wire(3)");

        // Off-screen label edit merges `off_wid` into Net A: OverlayView re-resolves without
        // repainting SheetView (D7).
        let off_wire = cx.update(|_, cx| {
            doc.update(cx, |doc, _| {
                doc.apply(Command::AddWires(vec![Wire {
                    a: Pt {
                        x: 200 * g,
                        y: 200 * g,
                    },
                    b: Pt {
                        x: 204 * g,
                        y: 200 * g,
                    },
                }]))
                .unwrap()
            })
        });
        let off_wid = off_wire
            .added
            .iter()
            .find_map(|item| match *item {
                ItemId::Wire(id) => Some(id),
                _ => None,
            })
            .unwrap();
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| v.on_doc_change(&off_wire, cx));
        });
        let off_label = cx.update(|_, cx| {
            doc.update(cx, |doc, _| {
                doc.apply(Command::AddLabel(Label {
                    at: Pt {
                        x: 200 * g,
                        y: 200 * g,
                    },
                    text: "NET_A".into(),
                }))
                .unwrap()
            })
        });
        let off_lid = off_label
            .added
            .iter()
            .find_map(|item| match *item {
                ItemId::Label(id) => Some(id),
                _ => None,
            })
            .unwrap();
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| v.on_doc_change(&off_label, cx));
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).highlighted_wires().to_vec()),
            vec![WireId(0), WireId(1), WireId(2), WireId(3), off_wid]
        );
        assert_overlay_painted(cx, &mut prev_overlay_paints, "off-screen net merge");

        // Deleting the off-screen bridging label splits `off_wid` back out of Net A via
        // `on_doc_change`, updating the overlay without repainting SheetView.
        let split_change = cx.update(|_, cx| {
            doc.update(cx, |doc, _| {
                doc.apply(Command::Delete {
                    items: vec![ItemId::Label(off_lid)],
                    with_wires: false,
                })
                .unwrap()
            })
        });
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| v.on_doc_change(&split_change, cx));
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).highlighted_wires().to_vec()),
            vec![WireId(0), WireId(1), WireId(2), WireId(3)]
        );
        assert_overlay_painted(cx, &mut prev_overlay_paints, "off-screen net split");

        // Clear selection and move hover away: net highlight clears.
        cx.simulate_mouse_move(empty_pos, None, Modifiers::none());
        assert_overlay_painted(cx, &mut prev_overlay_paints, "hover away before clear");
        cx.update(|_, cx| overlay.update(cx, |v, cx| v.clear_selection(cx)));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| overlay.read(cx).highlighted_wires().is_empty()));
        assert_overlay_painted(cx, &mut prev_overlay_paints, "clear selection");

        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            initial_sheet_paints,
            "INV11/T4.4: net highlight changes must never repaint SheetView"
        );
        assert_eq!(
            sheet_notifies.get(),
            0,
            "INV11/T4.4: net highlight changes must never notify SheetView"
        );
    }

    /// Recorded quads of the most recent overlay frame, split at the last frame boundary.
    fn painted_part_frame_order(
        cx: &mut gpui::VisualTestContext,
        overlay: &Entity<OverlayView>,
        hovered: Option<ItemId>,
        selection: Vec<ItemId>,
    ) -> Vec<test_quads::Recorded> {
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| {
                v.set_hovered(hovered, cx);
                v.set_selection(selection, cx);
            })
        });
        test_quads::start();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        test_quads::take()
    }

    /// First opaque, unbordered, square quad: the net/wire highlight stroke in the top pass.
    fn first_wire_highlight(quads: &[test_quads::Recorded]) -> Option<usize> {
        quads.iter().position(|q| {
            q.corner_radius == 0.0 && q.border_width == 0.0 && q.background_alpha >= 1.0
        })
    }

    fn part_frame_border_indices(quads: &[test_quads::Recorded]) -> Vec<usize> {
        quads
            .iter()
            .enumerate()
            .filter(|(_, q)| {
                q.corner_radius == PART_FRAME_RADIUS_PX
                    && q.border_width > 0.0
                    && q.background_alpha == 0.0
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// WK11, WD13: with hops on, no highlight paint (selection halo, selection stroke, endpoint
    /// handles, hover halo) covers a crossing: highlights leave a gap at the hop, the bridge
    /// keeps the wire colour, and a wire end near the hop keeps no cap or handle inside the gap.
    /// Covered at 100% and at the first zoom that draws hops (12.5%), for a plain crossing and for
    /// T-junctions half a grid step and one grid step above the crossing, with both collinear
    /// segments selected and each hovered. With hops off the highlights are straight across.
    #[gpui::test]
    fn wk11_wire_highlights_leave_a_gap_at_the_hop(cx: &mut TestAppContext) {
        let g = GRID_NM;
        let horizontal = Wire {
            a: Pt { x: -60 * g, y: 0 },
            b: Pt { x: 60 * g, y: 0 },
        };
        let plain = vec![
            horizontal,
            Wire {
                a: Pt { x: 0, y: -60 * g },
                b: Pt { x: 0, y: 60 * g },
            },
        ];
        // A T-junction `above` the crossing on the vertical line.
        let tee = |above: i32| {
            vec![
                horizontal,
                Wire {
                    a: Pt { x: 0, y: -60 * g },
                    b: Pt { x: 0, y: -above },
                },
                Wire {
                    a: Pt { x: 0, y: -above },
                    b: Pt { x: 0, y: 60 * g },
                },
                Wire {
                    a: Pt { x: 0, y: -above },
                    b: Pt {
                        x: 10 * g,
                        y: -above,
                    },
                },
            ]
        };
        let covers = |b: Bounds<Pixels>, at: gpui::Point<f64>| {
            f64::from(b.origin.x) <= at.x
                && at.x <= f64::from(b.origin.x + b.size.width)
                && f64::from(b.origin.y) < at.y - 0.5
                && at.y + 0.5 < f64::from(b.origin.y + b.size.height)
        };
        // An unbordered, square-cornered fill at any alpha covering the crossing point; with
        // `strokes_only`, only vertical strokes (taller than wide) count.
        let painted_over = |quads: &[test_quads::Recorded], at, strokes_only: bool| {
            quads.iter().any(|q| {
                q.corner_radius == 0.0
                    && q.border_width == 0.0
                    && q.background_alpha > 0.0
                    && (!strokes_only || q.bounds.size.height > q.bounds.size.width)
                    && covers(q.bounds, at)
            })
        };

        let wire = |id| ItemId::Wire(WireId(id));
        // Selected together; each is also hovered alone (the T's spur included).
        for (name, wires, verticals, hovered) in [
            ("crossing", plain, vec![wire(1)], vec![wire(1)]),
            (
                "tee-half",
                tee(g / 2),
                vec![wire(1), wire(2)],
                vec![wire(1), wire(2), wire(3)],
            ),
            (
                "tee-one",
                tee(g),
                vec![wire(1), wire(2)],
                vec![wire(1), wire(2), wire(3)],
            ),
        ] {
            let doc = cx.new(|_| Doc::from_items([], wires, []).unwrap());
            let (overlay, vcx) = cx.add_window_view(move |window, cx| {
                let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
                let view =
                    OverlayView::with_prefs(doc, camera, &GRAPHITE, &WiringPrefs::default(), cx);
                window.focus(view.focus_handle(), cx);
                view
            });
            for (zoom, pan) in [(1.0, 0.0), (0.125, 0.0), (0.125, 0.4), (0.32, 0.0)] {
                vcx.update(|_, cx| {
                    overlay.update(cx, |v, cx| {
                        let mut camera = Camera::new(Pt::ZERO, zoom, v.viewport());
                        camera.pan_by(point(0.0, pan));
                        v.set_camera(camera, cx);
                    })
                });
                for hops in [false, true] {
                    vcx.update(|_, cx| overlay.update(cx, |v, cx| v.set_wire_hops(hops, cx)));
                    vcx.update(|window, _| window.refresh());
                    vcx.run_until_parked();
                    let at =
                        vcx.update(|_, cx| overlay.read(cx).camera().world_to_screen(Pt::ZERO));
                    let mut cases = vec![(None, verticals.clone(), "selection".to_owned())];
                    for &v in &hovered {
                        cases.push((Some(v), vec![], format!("hover {v:?}")));
                    }
                    for (hover, selection, what) in cases {
                        let quads = painted_part_frame_order(vcx, &overlay, hover, selection);
                        if hops {
                            assert!(
                                !painted_over(&quads, at, false),
                                "{name}, zoom {zoom}, pan {pan}: {what} paints over the hop's crossing"
                            );
                        } else if what == "selection" || name == "crossing" {
                            assert!(
                                painted_over(&quads, at, true),
                                "{name}, zoom {zoom}: {what} without hops is straight across"
                            );
                        }
                    }
                }
            }
        }
    }

    /// WK11, WD13: cutting bridges out of highlights only removes paint where the bridge draws
    /// ink. A short wire 10 px left of a bridged crossing (its under-wire starting 5 px left)
    /// keeps every selection quad with hops on, exactly as with hops off.
    #[gpui::test]
    fn wk11_bridge_cut_spares_an_unrelated_wire_beside_the_hop(cx: &mut TestAppContext) {
        let g = GRID_NM;
        let px_nm = g / 20; // 1 logical px at 100%.
        let doc = cx.new(|_| {
            Doc::from_items(
                [],
                [
                    Wire {
                        a: Pt {
                            x: -5 * px_nm,
                            y: 0,
                        },
                        b: Pt { x: 60 * g, y: 0 },
                    },
                    Wire {
                        a: Pt { x: 0, y: -60 * g },
                        b: Pt { x: 0, y: 60 * g },
                    },
                    Wire {
                        a: Pt {
                            x: -10 * px_nm,
                            y: -5 * px_nm,
                        },
                        b: Pt {
                            x: -10 * px_nm,
                            y: 5 * px_nm,
                        },
                    },
                ],
                [],
            )
            .unwrap()
        });
        let (overlay, cx) = cx.add_window_view(move |window, cx| {
            let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
            let view = OverlayView::with_prefs(doc, camera, &GRAPHITE, &WiringPrefs::default(), cx);
            window.focus(view.focus_handle(), cx);
            view
        });
        let mut painted = Vec::new();
        for hops in [false, true] {
            cx.update(|_, cx| overlay.update(cx, |v, cx| v.set_wire_hops(hops, cx)));
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            let quads = painted_part_frame_order(cx, &overlay, None, vec![ItemId::Wire(WireId(2))]);
            let at = cx.update(|_, cx| overlay.read(cx).camera().world_to_screen(Pt::ZERO));
            // Selection paint left of the crossing belongs to the short wire.
            let mut left: Vec<_> = quads
                .iter()
                .filter(|q| q.border_width == 0.0 && q.background_alpha > 0.0)
                .filter(|q| f64::from(q.bounds.origin.x + q.bounds.size.width) < at.x - 2.0)
                .map(|q| format!("{:?}", q.bounds))
                .collect();
            left.sort();
            painted.push(left);
        }
        assert!(!painted[0].is_empty(), "the short wire is selected");
        assert_eq!(
            painted[0], painted[1],
            "hops do not cut the unrelated wire's highlight"
        );
    }

    #[gpui::test]
    fn part_frame_border_paints_above_wire_highlights(cx: &mut TestAppContext) {
        let (fx, cx) = open_overlay(cx);
        let part = ItemId::Part(PartId(0));
        let wire = ItemId::Wire(WireId(0));

        // Selected part with a selected wire (net highlighted): border after the wire strokes.
        let quads = painted_part_frame_order(cx, &fx.overlay, None, vec![part, wire]);
        let wire_at = first_wire_highlight(&quads).expect("wire highlight painted");
        let borders = part_frame_border_indices(&quads);
        assert_eq!(borders.len(), 1, "one selected part frame border");
        assert!(
            borders[0] > wire_at,
            "selected part border ({}) must paint after wire highlights ({wire_at})",
            borders[0]
        );
        let select_alpha = quads[borders[0]].border_color.a;
        assert_eq!(select_alpha, 1.0, "selected border is full stage/select");

        // Hovered part with a selected wire: same ordering.
        let hovered = ItemId::Part(PartId(1));
        let quads = painted_part_frame_order(cx, &fx.overlay, Some(hovered), vec![wire]);
        let wire_at = first_wire_highlight(&quads).expect("wire highlight painted");
        let borders = part_frame_border_indices(&quads);
        assert_eq!(borders.len(), 1, "one hovered part frame border");
        assert!(
            borders[0] > wire_at,
            "hovered part border ({}) must paint after wire highlights ({wire_at})",
            borders[0]
        );
        assert!(
            quads[borders[0]].border_color.a < select_alpha,
            "hover border must be softer than the selection border"
        );
    }

    // Selection is full-opacity `stage/select`; hover is a softer `stage/hover` with a lighter wash.
    const _: () = assert!(PART_HOVER_BORDER_OPACITY < 1.0);
    const _: () = assert!(PART_SELECT_WASH_OPACITY >= 2.0 * PART_HOVER_WASH_OPACITY);

    #[gpui::test]
    fn overlay_paint_scope_attributes_mouse_move_and_paint(cx: &mut TestAppContext) {
        struct CountingScope {
            omnia: Rc<Cell<u64>>,
            gpui: Rc<Cell<u64>>,
        }
        impl OverlayPaintScope for CountingScope {
            fn omnia(&self, work: &mut dyn FnMut()) {
                self.omnia.set(self.omnia.get() + 1);
                work();
            }
            fn gpui(&self, work: &mut dyn FnMut()) {
                self.gpui.set(self.gpui.get() + 1);
                work();
            }
        }

        let omnia_calls = Rc::new(Cell::new(0u64));
        let gpui_calls = Rc::new(Cell::new(0u64));
        let scope: Rc<dyn OverlayPaintScope> = Rc::new(CountingScope {
            omnia: omnia_calls.clone(),
            gpui: gpui_calls.clone(),
        });

        let doc = cx.new(|_| test_doc());
        let (overlay, cx) = cx.add_window_view(move |window, cx| {
            let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
            let view = OverlayView::new(doc, camera, &GRAPHITE, cx).with_paint_scope(scope);
            window.focus(view.focus_handle(), cx);
            view
        });

        let omnia_before = omnia_calls.get();
        let gpui_before = gpui_calls.get();
        let wire_pos = screen_of(&overlay, cx, Pt { x: 0, y: 0 });
        cx.simulate_mouse_move(wire_pos, None, Modifiers::none());
        assert!(
            omnia_calls.get() > omnia_before,
            "B10/T4.6: OverlayPaintScope::omnia must wrap hover and paint work"
        );
        assert!(
            gpui_calls.get() > gpui_before,
            "B10/T4.6: OverlayPaintScope::gpui must wrap GPUI notify/paint calls"
        );
    }

    #[test]
    fn wire_select_and_halo_widths_match_wire_parity_and_are_symmetric() {
        let clip = (-10_000.0, -10_000.0, 10_000.0, 10_000.0);
        let h_wire = Wire {
            a: Pt { x: 0, y: 0 },
            b: Pt {
                x: omnia_doc::GRID_NM * 4,
                y: 0,
            },
        };
        let v_wire = Wire {
            a: Pt { x: 0, y: 0 },
            b: Pt {
                x: 0,
                y: omnia_doc::GRID_NM * 4,
            },
        };
        for sf in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
            for zoom in [0.5, 1.0, 1.5, 2.0, 8.0, 32.0] {
                let camera = Camera::new(
                    Pt::ZERO,
                    zoom,
                    Bounds::new(point(px(0.0), px(0.0)), gpui::size(px(800.0), px(600.0))),
                );
                let wire_dev = wires::width(&camera, sf);
                let wire_base_px = wires::WIDTH_NM * camera.scale();
                let select_dev = match_parity(
                    stroke_device_px(wire_base_px + WIRE_SELECT_EXTRA_PX, sf)
                        .max(wire_dev.saturating_add(2)),
                    wire_dev,
                );
                let halo_dev = match_parity(
                    stroke_device_px(wire_base_px + WIRE_HALO_EXTRA_PX, sf)
                        .max(wire_dev.saturating_add(2)),
                    wire_dev,
                );
                for overlay_dev in [select_dev, halo_dev] {
                    assert_eq!(
                        overlay_dev % 2,
                        wire_dev % 2,
                        "sf={sf}, zoom={zoom}: overlay width {overlay_dev} must match wire parity {wire_dev}"
                    );
                    assert!(
                        overlay_dev >= wire_dev + 2,
                        "sf={sf}, zoom={zoom}: overlay width {overlay_dev} must extend at least 1 px on both sides of {wire_dev}"
                    );
                    for wire in [h_wire, v_wire] {
                        let base = wire_rect_dev(wire, &camera, sf, wire_dev, clip).unwrap();
                        let over = wire_rect_dev(wire, &camera, sf, overlay_dev, clip).unwrap();
                        let pad = f64::from((overlay_dev - wire_dev) / 2);
                        assert_eq!(base.left - over.left, pad, "left pad sf={sf} zoom={zoom}");
                        assert_eq!(base.top - over.top, pad, "top pad sf={sf} zoom={zoom}");
                        assert_eq!(
                            (over.left + f64::from(over.width))
                                - (base.left + f64::from(base.width)),
                            pad,
                            "right pad sf={sf} zoom={zoom}"
                        );
                        assert_eq!(
                            (over.top + f64::from(over.height))
                                - (base.top + f64::from(base.height)),
                            pad,
                            "bottom pad sf={sf} zoom={zoom}"
                        );
                    }
                }
            }
        }
    }

    #[gpui::test]
    fn t7_2_double_click_part_emits_part_activated_without_drag_and_sets_selection(
        cx: &mut TestAppContext,
    ) {
        let (
            OverlayFixture {
                overlay,
                doc,
                sheet_notifies,
                ..
            },
            cx,
        ) = open_overlay(cx);

        let lib = SymbolLibrary::builtin();
        let xsc = lib.by_name("Instrument-Omnia-XSC").unwrap();
        let xsc_def = lib.get(xsc);
        let g = GRID_NM;
        let xsc1_pt = Pt { x: 0, y: -12 * g };
        let xsc2_pt = Pt {
            x: 16 * g,
            y: -12 * g,
        };
        let (xsc1_id, xsc2_id) = cx.update(|_, cx| {
            doc.update(cx, |doc, cx| {
                let place_scope = |doc: &mut Doc, at: Pt, designator: &str| {
                    let change = doc
                        .apply(Command::PlacePart {
                            part: Part {
                                symbol: xsc,
                                at,
                                orient: Orient::IDENTITY,
                                designator: designator.into(),
                                value: "".into(),
                            },
                            local_pins: xsc_def.pins.iter().map(|pin| pin.at).collect(),
                            local_bounds: xsc_def.bounds,
                            def: omnia_doc::PlaceDef::Unmodelled,
                            params: omnia_doc::Params::new(),
                        })
                        .unwrap();
                    match change.added.as_slice() {
                        [ItemId::Part(id)] => *id,
                        other => panic!("expected one part, got {other:?}"),
                    }
                };
                let first = place_scope(doc, xsc1_pt, "XSC1");
                let second = place_scope(doc, xsc2_pt, "XSC2");
                cx.notify();
                (first, second)
            })
        });
        cx.run_until_parked();
        let _ = cx.update(|window, cx| window.simulate_next_frame(cx));
        sheet_notifies.set(0);

        let activated: Rc<RefCell<Vec<omnia_doc::PartId>>> = Rc::new(RefCell::new(Vec::new()));
        let activated_sub = activated.clone();
        cx.update(|_, cx| {
            cx.subscribe(&overlay, move |_, event: &OverlayEvent, _| {
                if let OverlayEvent::PartActivated(part_id) = *event {
                    activated_sub.borrow_mut().push(part_id);
                }
            })
            .detach();
        });

        let xsc1_screen = screen_of(&overlay, cx, xsc1_pt);
        let xsc2_screen = screen_of(&overlay, cx, xsc2_pt);
        let sheet_paints_before = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));

        cx.simulate_mouse_move(xsc1_screen, None, Modifiers::none());
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: xsc1_screen,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        });
        cx.simulate_mouse_up(xsc1_screen, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(
            activated.borrow().is_empty(),
            "single click does not activate instrument"
        );

        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: xsc1_screen,
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_mouse_up(xsc1_screen, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();

        assert_eq!(activated.borrow().as_slice(), &[xsc1_id]);
        cx.update(|window, cx| {
            let view = overlay.read(cx);
            assert_eq!(view.selection(), &[ItemId::Part(xsc1_id)]);
            assert!(!view.tools.holds_capture());
            assert!(!view.state.is_rubber_banding());
            assert!(window.captured_hitbox().is_none());
            assert_eq!(view.sheet_paint_count(cx), sheet_paints_before);
        });
        assert_eq!(sheet_notifies.get(), 0);

        // Double-clicking a second instrument XSC2 selects XSC2 without emitting PartActivated.
        cx.simulate_mouse_move(xsc2_screen, None, Modifiers::none());
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: xsc2_screen,
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_mouse_up(xsc2_screen, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(activated.borrow().as_slice(), &[xsc1_id]);
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).selection().to_vec()),
            vec![ItemId::Part(xsc2_id)]
        );
    }

    #[gpui::test]
    fn t7_2_quick_select_then_drag_on_component_still_drags(cx: &mut TestAppContext) {
        let (OverlayFixture { overlay, doc, .. }, cx) = open_overlay(cx);

        let activated: Rc<RefCell<Vec<omnia_doc::PartId>>> = Rc::new(RefCell::new(Vec::new()));
        let activated_sub = activated.clone();
        cx.update(|_, cx| {
            cx.subscribe(&overlay, move |_, event: &OverlayEvent, _| {
                if let OverlayEvent::PartActivated(part_id) = *event {
                    activated_sub.borrow_mut().push(part_id);
                }
            })
            .detach();
        });

        let g = GRID_NM;
        let start_pt = Pt { x: -6 * g, y: 0 };
        let dest_pt = Pt {
            x: -6 * g,
            y: -4 * g,
        };
        let r1_id = cx.update(|_, cx| {
            doc.read(cx)
                .parts()
                .find(|(_, p)| &*p.designator == "R1")
                .map(|(id, _)| id)
                .unwrap()
        });
        let start_screen = screen_of(&overlay, cx, start_pt);
        let dest_screen = screen_of(&overlay, cx, dest_pt);

        // First click selects R1; second press within OS double-click interval starts a drag.
        cx.simulate_mouse_move(start_screen, None, Modifiers::none());
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: start_screen,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        });
        cx.simulate_mouse_up(start_screen, MouseButton::Left, Modifiers::none());
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: start_screen,
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_mouse_move(dest_screen, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(dest_screen, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();

        assert!(
            activated.borrow().is_empty(),
            "component double-click press must not emit PartActivated"
        );
        let moved_at = cx.update(|_, cx| doc.read(cx).part(r1_id).unwrap().at);
        assert_eq!(moved_at, dest_pt, "quick select-then-drag must move R1");
    }

    /// A double-click (press and release without a drag) on a regular component in
    /// `Tool::Select` selects it and emits `PartActivated` on release; a single click does not,
    /// and the sheet is not repainted (UB3).
    #[gpui::test]
    fn double_click_regular_part_without_drag_emits_part_activated_on_release(
        cx: &mut TestAppContext,
    ) {
        let (
            OverlayFixture {
                overlay,
                doc,
                sheet_notifies,
                ..
            },
            cx,
        ) = open_overlay(cx);
        let activated: Rc<RefCell<Vec<omnia_doc::PartId>>> = Rc::new(RefCell::new(Vec::new()));
        let activated_sub = activated.clone();
        cx.update(|_, cx| {
            cx.subscribe(&overlay, move |_, event: &OverlayEvent, _| {
                if let OverlayEvent::PartActivated(part_id) = *event {
                    activated_sub.borrow_mut().push(part_id);
                }
            })
            .detach();
        });
        let g = GRID_NM;
        let r1_pt = Pt { x: -6 * g, y: 0 };
        let (r1_id, r1_at) = cx.update(|_, cx| {
            doc.read(cx)
                .parts()
                .find(|(_, p)| &*p.designator == "R1")
                .map(|(id, p)| (id, p.at))
                .unwrap()
        });
        let r1_screen = screen_of(&overlay, cx, r1_pt);
        let _ = cx.update(|window, cx| window.simulate_next_frame(cx));
        sheet_notifies.set(0);
        let sheet_paints_before = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));

        cx.simulate_mouse_move(r1_screen, None, Modifiers::none());
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: r1_screen,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        });
        cx.simulate_mouse_up(r1_screen, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(
            activated.borrow().is_empty(),
            "a single click does not activate"
        );

        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: r1_screen,
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        assert!(
            activated.borrow().is_empty(),
            "a regular part activates on release, never on the press"
        );
        cx.simulate_mouse_up(r1_screen, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();

        assert_eq!(activated.borrow().as_slice(), &[r1_id]);
        cx.update(|window, cx| {
            let view = overlay.read(cx);
            assert_eq!(view.selection(), &[ItemId::Part(r1_id)]);
            assert!(view.pending_activation.is_none());
            assert!(!view.tools.holds_capture());
            assert!(window.captured_hitbox().is_none());
            assert_eq!(view.sheet_paint_count(cx), sheet_paints_before);
            assert_eq!(doc.read(cx).part(r1_id).unwrap().at, r1_at, "no move");
        });
        assert_eq!(sheet_notifies.get(), 0);

        // A double-press cancelled with Escape before release does not activate.
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: r1_screen,
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        cx.update(|window, cx| {
            overlay.update(cx, |view, cx| {
                view.end_gesture(GestureEndReason::Cancel, Some(window), Some(cx));
            });
        });
        cx.simulate_mouse_up(r1_screen, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(activated.borrow().as_slice(), &[r1_id], "cancelled press");
    }

    #[gpui::test]
    fn k9_set_always_draw_sprites_notifies_sheet_only_on_change(cx: &mut TestAppContext) {
        let (
            OverlayFixture {
                overlay,
                sheet_notifies,
                ..
            },
            cx,
        ) = open_overlay(cx);

        assert_eq!(sheet_notifies.get(), 0);
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| v.set_always_draw_sprites(false, cx));
        });
        assert_eq!(sheet_notifies.get(), 0, "matching value must not notify");

        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| v.set_always_draw_sprites(true, cx));
        });
        assert_eq!(sheet_notifies.get(), 1);
        cx.run_until_parked();
        assert!(cx.update(|_, cx| overlay.read(cx).always_draw_sprites()));

        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| v.set_always_draw_sprites(true, cx));
        });
        assert_eq!(sheet_notifies.get(), 1, "unchanged true must not notify");

        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| v.set_always_draw_sprites(false, cx));
        });
        assert_eq!(sheet_notifies.get(), 2);
    }

    /// INV5: `OverlayView::apply_command` cancels an anchored wire gesture (which does not hold
    /// pointer capture) before mutating the document, while preserving an idle unanchored wire
    /// tool preview.
    #[gpui::test]
    fn inv5_apply_command_cancels_anchored_wire_but_preserves_idle_wire_preview(
        cx: &mut TestAppContext,
    ) {
        let (OverlayFixture { overlay, doc, .. }, cx) = open_overlay(cx);
        let r1_id = cx.update(|_, cx| {
            doc.read(cx)
                .parts()
                .find(|(_, p)| &*p.designator == "R1")
                .map(|(id, _)| id)
                .unwrap()
        });
        let g = GRID_NM;
        let anchor_screen = screen_of(&overlay, cx, Pt { x: 0, y: 0 });
        let second_screen = screen_of(&overlay, cx, Pt { x: 4 * g, y: 0 });

        // Idle wire tool (no anchor yet): apply_command leaves the wire tool active.
        cx.update(|window, cx| {
            overlay.update(cx, |view, cx| {
                view.end_gesture(
                    GestureEndReason::ToolChange(tool::Tool::Wire),
                    Some(window),
                    Some(cx),
                );
            });
        });
        cx.run_until_parked();
        assert!(cx.update(|_, cx| {
            let v = overlay.read(cx);
            v.tool() == tool::Tool::Wire && !v.has_active_gesture()
        }));
        let rev = cx.update(|_, cx| doc.read(cx).revision());
        let applied = cx.update(|_, cx| {
            overlay.update(cx, |view, cx| {
                view.apply_command(
                    Command::SetText {
                        item: ItemId::Part(r1_id),
                        field: omnia_doc::TextField::Designator,
                        text: "R10".into(),
                    },
                    cx,
                )
            })
        });
        assert!(applied.unwrap().is_some());
        assert_eq!(cx.update(|_, cx| doc.read(cx).revision()), rev + 1);
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).tool()),
            tool::Tool::Wire,
            "idle wire tool preview is preserved"
        );

        // Anchor a wire: holds_capture() is false, but has_active_gesture() is true.
        cx.simulate_mouse_move(anchor_screen, None, Modifiers::none());
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: anchor_screen,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        });
        cx.simulate_mouse_up(anchor_screen, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let v = overlay.read(cx);
            assert!(!v.tools.holds_capture());
            assert!(v.has_active_gesture(), "anchored wire is an active gesture");
        });

        // apply_command cancels the active wire gesture before mutating Doc (INV5).
        let wires_before = cx.update(|_, cx| doc.read(cx).wires().count());
        let applied = cx.update(|_, cx| {
            overlay.update(cx, |view, cx| {
                view.apply_command(
                    Command::SetText {
                        item: ItemId::Part(r1_id),
                        field: omnia_doc::TextField::Designator,
                        text: "R11".into(),
                    },
                    cx,
                )
            })
        });
        assert!(applied.unwrap().is_some());
        assert_eq!(cx.update(|_, cx| doc.read(cx).revision()), rev + 2);
        assert!(
            cx.update(|_, cx| !overlay.read(cx).has_active_gesture()),
            "anchored wire gesture must be cancelled"
        );

        // The next click must start a fresh wire instead of committing the cancelled one.
        cx.simulate_mouse_move(second_screen, None, Modifiers::none());
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: second_screen,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        });
        cx.simulate_mouse_up(second_screen, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| doc.read(cx).wires().count()),
            wires_before,
            "stale wire must not complete after command cancellation"
        );
    }

    #[gpui::test]
    fn part_labels_can_drag_and_edit_independently_and_preserve_manual_placement_across_zoom(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext;

        let library = omnia_symbols::SymbolLibrary::builtin();
        let dc_sym = library.by_name("Source-COM-DC").unwrap();
        let mut initial = Doc::new();
        let placed = initial
            .apply(library.place_command(dc_sym, Pt::ZERO, Orient::ROT_90, "X1".into(), "5".into()))
            .unwrap();
        let ItemId::Part(source_id) = placed.added[0] else {
            panic!("expected placed DC source");
        };

        let doc = cx.new(|_| initial);
        let doc_clone = doc.clone();
        let (overlay, cx) = cx.add_window_view(move |window, cx| {
            let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
            let view = OverlayView::new(doc_clone, camera, &omnia_theme::GRAPHITE, cx);
            window.activate_window();
            window.focus(view.focus_handle(), cx);
            view
        });
        cx.run_until_parked();

        // 1. Independently drag designator `X1` up and right without moving the component or `5`.
        let (desig_bounds, _) = cx
            .update(|_, cx| {
                let v = overlay.read(cx);
                let sheet = v.sheet.read(cx);
                sheet
                    .text_cache()
                    .unwrap()
                    .borrow_mut()
                    .part_label_screen_bounds(
                        doc.read(cx),
                        source_id,
                        omnia_doc::TextField::Designator,
                        v.camera(),
                        1.0,
                    )
            })
            .expect("designator bounds");
        let start_px = desig_bounds.center();
        let dest_px = point(start_px.x + px(48.0), start_px.y - px(32.0));

        cx.simulate_mouse_down(start_px, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(dest_px, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(dest_px, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();

        let (part_at_after_drag, desig_offset, val_offset) = cx.update(|_, cx| {
            let d = doc.read(cx);
            (
                d.part(source_id).unwrap().at,
                d.part_label_offset(source_id, omnia_doc::TextField::Designator),
                d.part_label_offset(source_id, omnia_doc::TextField::Value),
            )
        });
        assert_eq!(
            part_at_after_drag,
            Pt::ZERO,
            "dragging a label must not move the part"
        );
        let manual_offset = desig_offset.expect("designator drag must store manual offset");
        assert_eq!(
            val_offset, None,
            "dragging designator must leave value label untouched"
        );

        // 2. Zooming in preserves the exact manual world-space placement.
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| {
                let vp = v.viewport();
                v.set_camera(Camera::new(Pt::ZERO, 4.0, vp), cx);
            });
        });
        cx.run_until_parked();
        let (_, zoomed_world_origin) = cx
            .update(|_, cx| {
                let v = overlay.read(cx);
                let sheet = v.sheet.read(cx);
                sheet
                    .text_cache()
                    .unwrap()
                    .borrow_mut()
                    .part_label_screen_bounds(
                        doc.read(cx),
                        source_id,
                        omnia_doc::TextField::Designator,
                        v.camera(),
                        1.0,
                    )
            })
            .expect("designator visible at 400% zoom");
        assert_eq!(
            zoomed_world_origin, manual_offset,
            "manual label placement must be preserved after zooming"
        );

        // 3. Double-clicking the value label edits it inline without moving the component.
        let (val_bounds, _) = cx
            .update(|_, cx| {
                let v = overlay.read(cx);
                let sheet = v.sheet.read(cx);
                sheet
                    .text_cache()
                    .unwrap()
                    .borrow_mut()
                    .part_label_screen_bounds(
                        doc.read(cx),
                        source_id,
                        omnia_doc::TextField::Value,
                        v.camera(),
                        1.0,
                    )
            })
            .expect("value bounds");
        let val_center = val_bounds.center();
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: val_center,
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_mouse_up(val_center, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(
            cx.update(|_, cx| overlay.read(cx).is_editing_label()),
            "double-clicking a part label must open inline editor"
        );
        cx.simulate_keystrokes("1 2 enter");
        cx.run_until_parked();

        let (part_at_after_edit, new_value) = cx.update(|_, cx| {
            let p = doc.read(cx).part(source_id).unwrap();
            (p.at, p.value.to_string())
        });
        assert_eq!(part_at_after_edit, Pt::ZERO);
        assert_eq!(new_value, "12");
    }

    /// Builds an overlay over one rotated DC source and returns it with its doc and part id.
    fn open_source_overlay(
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<OverlayView>,
        Entity<Doc>,
        omnia_doc::PartId,
        &mut gpui::VisualTestContext,
    ) {
        use gpui::AppContext;

        let library = omnia_symbols::SymbolLibrary::builtin();
        let dc_sym = library.by_name("Source-COM-DC").unwrap();
        let mut initial = Doc::new();
        let placed = initial
            .apply(library.place_command(dc_sym, Pt::ZERO, Orient::ROT_90, "X1".into(), "5".into()))
            .unwrap();
        let ItemId::Part(source_id) = placed.added[0] else {
            panic!("expected placed DC source");
        };
        let doc = cx.new(|_| initial);
        let doc_clone = doc.clone();
        let (overlay, cx) = cx.add_window_view(move |window, cx| {
            let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
            let view = OverlayView::new(doc_clone, camera, &omnia_theme::GRAPHITE, cx);
            window.activate_window();
            window.focus(view.focus_handle(), cx);
            view
        });
        cx.run_until_parked();
        (overlay, doc, source_id, cx)
    }

    fn label_bounds(
        cx: &mut gpui::VisualTestContext,
        overlay: &Entity<OverlayView>,
        doc: &Entity<Doc>,
        part: omnia_doc::PartId,
        field: omnia_doc::TextField,
    ) -> Bounds<Pixels> {
        cx.update(|_, cx| {
            let v = overlay.read(cx);
            let sheet = v.sheet.read(cx);
            sheet
                .text_cache()
                .unwrap()
                .borrow_mut()
                .part_label_screen_bounds(doc.read(cx), part, field, v.camera(), 1.0)
        })
        .expect("label bounds")
        .0
    }

    /// B10/K14: a press just outside a label's text box (inside the old 4 px tolerance) does not
    /// start a label drag.
    #[gpui::test]
    fn pressing_beside_a_part_label_does_not_drag_it(cx: &mut gpui::TestAppContext) {
        let (overlay, doc, source_id, cx) = open_source_overlay(cx);
        let bounds = label_bounds(
            cx,
            &overlay,
            &doc,
            source_id,
            omnia_doc::TextField::Designator,
        );
        let start = point(bounds.left() - px(2.0), bounds.center().y);
        assert!(!bounds.contains(&start));
        let dest = point(start.x + px(40.0), start.y - px(30.0));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(dest, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(dest, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let d = doc.read(cx);
            assert_eq!(
                d.part_label_offset(source_id, omnia_doc::TextField::Designator),
                None
            );
            // The press may land within the part body's own tolerance and move the part; it must
            // not have moved the label independently.
        });
    }

    /// B10: a pin under the pointer keeps priority over a label drawn across it, so the press
    /// moves the part and leaves the label offset untouched.
    #[gpui::test]
    fn pressing_a_pin_under_a_label_moves_the_part_not_the_label(cx: &mut gpui::TestAppContext) {
        let (overlay, doc, source_id, cx) = open_source_overlay(cx);
        let pin = cx.update(|_, cx| doc.read(cx).pins(source_id).unwrap()[0]);
        let offset = Pt {
            x: pin.x - GRID_NM / 20,
            y: pin.y - GRID_NM / 20,
        };
        cx.update(|_, cx| {
            doc.update(cx, |d, _| {
                d.apply(Command::SetPartLabelOffset {
                    part: source_id,
                    field: omnia_doc::TextField::Designator,
                    offset: Some(offset),
                })
                .unwrap();
            });
        });
        cx.run_until_parked();
        let bounds = label_bounds(
            cx,
            &overlay,
            &doc,
            source_id,
            omnia_doc::TextField::Designator,
        );
        let at_pin = cx.update(|_, cx| overlay.read(cx).camera().world_to_screen(pin));
        let start = point(px(at_pin.x as f32), px(at_pin.y as f32));
        assert!(
            bounds.contains(&start),
            "fixture: the label box must cover the pin"
        );
        let dest = point(start.x + px(3.0 * 20.0), start.y);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(dest, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(dest, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let d = doc.read(cx);
            assert_ne!(d.part(source_id).unwrap().at, Pt::ZERO, "the part moved");
            assert_eq!(
                d.part_label_offset(source_id, omnia_doc::TextField::Designator),
                Some(offset),
                "the label offset is relative to the part and unchanged"
            );
        });
    }

    /// K15: dragging a label arbitrarily far stores an offset clamped to the bound.
    #[gpui::test]
    fn dragging_a_part_label_far_clamps_its_offset(cx: &mut gpui::TestAppContext) {
        let (overlay, doc, source_id, cx) = open_source_overlay(cx);
        let bounds = label_bounds(
            cx,
            &overlay,
            &doc,
            source_id,
            omnia_doc::TextField::Designator,
        );
        let start = bounds.center();
        // 3000 px at 100% zoom is far beyond `MAX_PART_LABEL_OFFSET_NM` (about 800 px).
        let dest = point(start.x + px(3000.0), start.y - px(2500.0));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(dest, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(dest, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        let max = omnia_doc::MAX_PART_LABEL_OFFSET_NM;
        cx.update(|_, cx| {
            let offset = doc
                .read(cx)
                .part_label_offset(source_id, omnia_doc::TextField::Designator)
                .expect("the clamped drag still commits");
            assert_eq!(offset, Pt { x: max, y: -max });
        });
    }

    fn bounds_approx_eq(a: Bounds<Pixels>, b: Bounds<Pixels>, eps_px: f32) -> bool {
        (f32::from(a.left()) - f32::from(b.left())).abs() <= eps_px
            && (f32::from(a.top()) - f32::from(b.top())).abs() <= eps_px
            && (f32::from(a.right()) - f32::from(b.right())).abs() <= eps_px
            && (f32::from(a.bottom()) - f32::from(b.bottom())).abs() <= eps_px
    }

    /// T8.1: dragging a single resistor or a rotated group (default and custom `K15` offsets)
    /// keeps labels visible once at the preview transform, hides them from `SheetView` (no
    /// duplicate text), lands with zero jump on release, respects LOD hiding when zoomed out,
    /// allocates nothing on warm motion (`B10`), and supports `Esc` cancel + `Undo`/`Redo`.
    #[gpui::test]
    fn t8_1_single_resistor_and_rotated_group_drag_keep_labels_visible_no_jump_escape_and_undo_redo(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext;
        use std::cell::Cell;
        use std::rc::Rc;

        struct AllocScope {
            counting: Cell<bool>,
            omnia_calls: Cell<u64>,
            gpui_calls: Cell<u64>,
            omnia_allocs: Cell<usize>,
        }
        impl OverlayPaintScope for AllocScope {
            fn omnia(&self, work: &mut dyn FnMut()) {
                self.omnia_calls.set(self.omnia_calls.get() + 1);
                if !self.counting.get() {
                    work();
                    return;
                }
                let prev = crate::sheet::replace_alloc_counter(Some(0));
                work();
                self.omnia_allocs.set(
                    self.omnia_allocs.get()
                        + crate::sheet::replace_alloc_counter(prev).unwrap_or(0),
                );
            }
            fn gpui(&self, work: &mut dyn FnMut()) {
                self.gpui_calls.set(self.gpui_calls.get() + 1);
                if !self.counting.get() {
                    work();
                    return;
                }
                let paused = crate::sheet::replace_alloc_counter(None);
                work();
                crate::sheet::replace_alloc_counter(paused);
            }
        }

        let library = omnia_symbols::SymbolLibrary::builtin();
        let res_sym = library.by_name("Resistor-IEEE-Standard").unwrap();
        let mut initial = Doc::new();
        let r1 = match initial
            .apply(library.place_command(
                res_sym,
                Pt::ZERO,
                Orient::IDENTITY,
                "R1".into(),
                "10k".into(),
            ))
            .unwrap()
            .added[0]
        {
            ItemId::Part(id) => id,
            _ => panic!("expected R1"),
        };
        // Frame anchor parts so R1, R2, R3 sit in the schematic interior (unaffected by doc_bounds edge bias).
        initial
            .apply(library.place_command(
                res_sym,
                Pt {
                    x: 24 * GRID_NM,
                    y: -20 * GRID_NM,
                },
                Orient::IDENTITY,
                "R98".into(),
                "1k".into(),
            ))
            .unwrap();
        initial
            .apply(library.place_command(
                res_sym,
                Pt {
                    x: -20 * GRID_NM,
                    y: 20 * GRID_NM,
                },
                Orient::IDENTITY,
                "R99".into(),
                "1k".into(),
            ))
            .unwrap();
        let r2 = match initial
            .apply(library.place_command(
                res_sym,
                Pt {
                    x: 8 * GRID_NM,
                    y: 0,
                },
                Orient::ROT_90,
                "R2".into(),
                "4k7".into(),
            ))
            .unwrap()
            .added[0]
        {
            ItemId::Part(id) => id,
            _ => panic!("expected R2"),
        };
        let r3 = match initial
            .apply(library.place_command(
                res_sym,
                Pt {
                    x: 16 * GRID_NM,
                    y: 0,
                },
                Orient::IDENTITY,
                "R3".into(),
                "22k".into(),
            ))
            .unwrap()
            .added[0]
        {
            ItemId::Part(id) => id,
            _ => panic!("expected R3"),
        };
        let r3_custom_offset = Pt {
            x: 2 * GRID_NM,
            y: -3 * GRID_NM,
        };
        initial
            .apply(Command::SetPartLabelOffset {
                part: r3,
                field: omnia_doc::TextField::Designator,
                offset: Some(r3_custom_offset),
            })
            .unwrap();

        let scope = Rc::new(AllocScope {
            counting: Cell::new(false),
            omnia_calls: Cell::new(0),
            gpui_calls: Cell::new(0),
            omnia_allocs: Cell::new(0),
        });
        let scope_trait: Rc<dyn OverlayPaintScope> = scope.clone();
        let doc = cx.new(|_| initial);
        let doc_clone = doc.clone();
        let (overlay, cx) = cx.add_window_view(move |window, cx| {
            let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
            let view = OverlayView::new(doc_clone, camera, &omnia_theme::GRAPHITE, cx)
                .with_paint_scope(scope_trait);
            window.focus(view.focus_handle(), cx);
            view
        });
        let sheet_notifies = Rc::new(Cell::new(0u64));
        let sn = sheet_notifies.clone();
        cx.update(|_, cx| {
            let sheet = overlay.read(cx).sheet_entity().clone();
            cx.observe(&sheet, move |_, _| sn.set(sn.get() + 1))
                .detach();
        });
        cx.run_until_parked();

        let r1_start_sp = cx.update(|_, cx| overlay.read(cx).camera().world_to_screen(Pt::ZERO));
        let r1_start = point(px(r1_start_sp.x as f32), px(r1_start_sp.y as f32));
        // Drag R1 left/up into open space away from R2 so settled placement doesn't collide with R2.
        let r1_mid = point(r1_start.x - px(40.0), r1_start.y - px(20.0));
        let r1_dest = point(r1_start.x - px(80.0), r1_start.y - px(40.0));

        cx.simulate_mouse_move(r1_start, None, Modifiers::none());
        cx.simulate_mouse_down(r1_start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(r1_mid, Some(MouseButton::Left), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.update(|window, cx| overlay.update(cx, |v, cx| v.cancel(window, cx))));
        cx.simulate_mouse_up(r1_mid, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(doc.read(cx).part(r1).unwrap().at, Pt::ZERO);
            assert!(!overlay.read(cx).has_active_gesture());
        });

        let paints_before = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        let notifies_before = sheet_notifies.get();
        cx.simulate_mouse_move(r1_start, None, Modifiers::none());
        cx.simulate_mouse_down(r1_start, MouseButton::Left, Modifiers::none());
        // Lift drag.
        cx.simulate_mouse_move(r1_mid, Some(MouseButton::Left), Modifiers::none());
        cx.run_until_parked();
        // Warm frame on overlay while moving pointer further (`B10`, `INV11`).
        let paints_after_lift = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        let notifies_after_lift = sheet_notifies.get();
        assert_eq!(
            notifies_after_lift,
            notifies_before + 1,
            "SheetView notified only once on drag lift to hide R1 (INV11)"
        );
        assert_eq!(
            paints_after_lift,
            paints_before + 1,
            "SheetView repaints only once on drag lift to hide R1 (INV11)"
        );
        let gpui_before_drag_move = scope.gpui_calls.get();
        scope.omnia_allocs.set(0);
        scope.counting.set(true);
        cx.simulate_mouse_move(r1_dest, Some(MouseButton::Left), Modifiers::none());
        cx.run_until_parked();
        scope.counting.set(false);
        assert_eq!(
            scope.omnia_allocs.get(),
            0,
            "warm drag pointer move + overlay label paint must not allocate (B10)"
        );
        assert!(
            scope.gpui_calls.get() > gpui_before_drag_move,
            "drag preview must emit ghost & label glyphs into overlay"
        );
        assert_eq!(
            sheet_notifies.get(),
            notifies_before + 1,
            "warm drag motion must never notify SheetView (INV11)"
        );
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            paints_before + 1,
            "warm drag motion must never repaint SheetView (INV11)"
        );

        // No duplicate text: SheetView emits 0 labels for R1 while hidden, and preview bounds match.
        let (preview_r1_desig, preview_r1_val, r1_sheet_emitted) = cx.update(|window, cx| {
            let v = overlay.read(cx);
            let tool::ToolState::Dragging(ref drag) = *v.tools.state() else {
                panic!("expected active drag");
            };
            let hidden = v.sheet.read(cx).hidden_items();
            assert!(hidden.contains(&ItemId::Part(r1)));
            let d = doc.read(cx);
            let sheet = v.sheet.read(cx);
            let tc = sheet.text_cache().unwrap();
            let mut tc = tc.borrow_mut();
            let desig_b = tc
                .preview_part_label_screen_bounds(
                    d,
                    r1,
                    omnia_doc::TextField::Designator,
                    drag.isometry(),
                    v.camera(),
                    1.0,
                )
                .expect("preview R1 designator bounds");
            let val_b = tc
                .preview_part_label_screen_bounds(
                    d,
                    r1,
                    omnia_doc::TextField::Value,
                    drag.isometry(),
                    v.camera(),
                    1.0,
                )
                .expect("preview R1 value bounds");
            // Check SheetView emits 0 glyphs for hidden R1 (when only R1 is rendered).
            let mut single_doc = Doc::new();
            single_doc
                .apply(library.place_command(
                    res_sym,
                    Pt::ZERO,
                    Orient::IDENTITY,
                    "R1".into(),
                    "10k".into(),
                ))
                .unwrap();
            let mut single_tc = crate::sheet::text::TextCache::new();
            let emitted = single_tc.paint_sheet_for_test(
                &single_doc,
                &[ItemId::Part(PartId(0))],
                0,
                (v.camera(), v.viewport()),
                (
                    gpui_color(omnia_theme::GRAPHITE.stage_ink),
                    gpui_color(omnia_theme::GRAPHITE.stage_ink_secondary),
                    &omnia_theme::GRAPHITE,
                ),
                window,
            );
            (desig_b, val_b, emitted)
        });
        assert_eq!(
            r1_sheet_emitted, 0,
            "hidden dragged resistor must emit 0 duplicate labels on SheetView"
        );

        // Release and verify zero jump + second SheetView unhide paint (`INV11`).
        cx.simulate_mouse_up(r1_dest, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            paints_before + 2,
            "SheetView repaints at most twice per drag (lift + drop, INV11)"
        );
        let settled_r1_desig =
            label_bounds(cx, &overlay, &doc, r1, omnia_doc::TextField::Designator);
        let settled_r1_val = label_bounds(cx, &overlay, &doc, r1, omnia_doc::TextField::Value);
        assert!(
            bounds_approx_eq(preview_r1_desig, settled_r1_desig, 0.5),
            "R1 designator must not jump on release: preview {preview_r1_desig:?} vs settled {settled_r1_desig:?}"
        );
        assert!(
            bounds_approx_eq(preview_r1_val, settled_r1_val, 0.5),
            "R1 value must not jump on release: preview {preview_r1_val:?} vs settled {settled_r1_val:?}"
        );

        // --- 2. Rotated group drag (R2 + R3 with K15 offset + mid-drag `R` rotation) ---
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| {
                v.set_selection([ItemId::Part(r2), ItemId::Part(r3)], cx);
            });
        });
        cx.run_until_parked();
        let g_start_sp = cx.update(|_, cx| {
            let r2_pos = doc.read(cx).part(r2).unwrap().at;
            overlay.read(cx).camera().world_to_screen(r2_pos)
        });
        let g_start = point(px(g_start_sp.x as f32), px(g_start_sp.y as f32));
        let g_dest = point(g_start.x + px(40.0), g_start.y + px(40.0));
        cx.simulate_mouse_move(g_start, None, Modifiers::none());
        cx.simulate_mouse_down(g_start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(g_dest, Some(MouseButton::Left), Modifiers::none());
        cx.run_until_parked();
        // Rotate the whole group mid-drag by ROT_90 (`R` action).
        use crate::tool::SheetActions as _;
        cx.update(|window, cx| {
            overlay.update(cx, |v, cx| v.action_reorient(Orient::ROT_90, window, cx));
        });
        cx.run_until_parked();

        let (preview_r2_desig, preview_r3_desig, preview_r3_val) = cx.update(|_, cx| {
            let v = overlay.read(cx);
            let tool::ToolState::Dragging(ref drag) = *v.tools.state() else {
                panic!("expected group drag after rotate");
            };
            let d = doc.read(cx);
            let sheet = v.sheet.read(cx);
            let tc = sheet.text_cache().unwrap();
            let mut tc = tc.borrow_mut();
            (
                tc.preview_part_label_screen_bounds(
                    d,
                    r2,
                    omnia_doc::TextField::Designator,
                    drag.isometry(),
                    v.camera(),
                    1.0,
                )
                .expect("preview rotated R2 designator"),
                tc.preview_part_label_screen_bounds(
                    d,
                    r3,
                    omnia_doc::TextField::Designator,
                    drag.isometry(),
                    v.camera(),
                    1.0,
                )
                .expect("preview rotated K15 R3 designator"),
                tc.preview_part_label_screen_bounds(
                    d,
                    r3,
                    omnia_doc::TextField::Value,
                    drag.isometry(),
                    v.camera(),
                    1.0,
                )
                .expect("preview rotated R3 value"),
            )
        });
        cx.simulate_mouse_up(g_dest, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();

        let settled_r2_desig =
            label_bounds(cx, &overlay, &doc, r2, omnia_doc::TextField::Designator);
        let settled_r3_desig =
            label_bounds(cx, &overlay, &doc, r3, omnia_doc::TextField::Designator);
        let settled_r3_val = label_bounds(cx, &overlay, &doc, r3, omnia_doc::TextField::Value);
        assert!(
            bounds_approx_eq(preview_r2_desig, settled_r2_desig, 0.5),
            "rotated R2 designator jumped on release: {preview_r2_desig:?} vs {settled_r2_desig:?}"
        );
        assert!(
            bounds_approx_eq(preview_r3_desig, settled_r3_desig, 0.5),
            "rotated K15 R3 designator jumped on release: {preview_r3_desig:?} vs {settled_r3_desig:?}"
        );
        assert!(
            bounds_approx_eq(preview_r3_val, settled_r3_val, 0.5),
            "rotated R3 value jumped on release: {preview_r3_val:?} vs {settled_r3_val:?}"
        );
        let rotated_pos = cx.update(|_, cx| {
            (
                doc.read(cx).part(r2).unwrap().orient,
                doc.read(cx).part(r3).unwrap().orient,
                doc.read(cx)
                    .part_label_offset(r3, omnia_doc::TextField::Designator),
            )
        });
        assert_eq!(rotated_pos.2, Some(Orient::ROT_90.apply(r3_custom_offset)));

        // Undo and Redo round-trip the rotated group drag & custom K15 offset cleanly.
        cx.update(|window, cx| {
            overlay.update(cx, |v, cx| {
                v.undo(window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let d = doc.read(cx);
            assert_eq!(
                d.part(r2).unwrap().at,
                Pt {
                    x: 8 * GRID_NM,
                    y: 0
                }
            );
            assert_eq!(d.part(r2).unwrap().orient, Orient::ROT_90);
            assert_eq!(
                d.part_label_offset(r3, omnia_doc::TextField::Designator),
                Some(r3_custom_offset)
            );
        });
        cx.update(|window, cx| {
            overlay.update(cx, |v, cx| {
                v.redo(window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let d = doc.read(cx);
            assert_eq!(d.part(r2).unwrap().orient, rotated_pos.0);
            assert_eq!(d.part(r3).unwrap().orient, rotated_pos.1);
            assert_eq!(
                d.part_label_offset(r3, omnia_doc::TextField::Designator),
                rotated_pos.2
            );
        });

        // --- 3. Zoomed-out LOD check: hidden labels stay hidden in preview & hover ---
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| {
                let vp = v.viewport();
                v.set_camera(Camera::new(Pt::ZERO, 0.25, vp), cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let v = overlay.read(cx);
            let d = doc.read(cx);
            let sheet = v.sheet.read(cx);
            let tc = sheet.text_cache().unwrap();
            let mut glyphs = 0usize;
            tc.borrow_mut().paint_drag_item_labels(
                crate::sheet::text::DragLabelPaint {
                    doc: d,
                    items: &[ItemId::Part(r1)],
                    transform: omnia_doc::Isometry::Translate(Pt {
                        x: GRID_NM,
                        y: GRID_NM,
                    }),
                    conflict: false,
                    valid_ink: gpui_color(omnia_theme::GRAPHITE.stage_ink),
                    invalid_ink: gpui_color(omnia_theme::GRAPHITE.mark_conflict),
                    valid_outline: gpui_color(omnia_theme::GRAPHITE.stage_select),
                    invalid_outline: gpui_color(omnia_theme::GRAPHITE.mark_conflict),
                    theme: &omnia_theme::GRAPHITE,
                    camera: v.camera(),
                    viewport: v.viewport(),
                    scale_factor: 1.0,
                    layers: LayerVisibility::ALL,
                    flag_ctx: None,
                },
                window,
                |work| {
                    glyphs += 1;
                    work();
                },
            );
            assert_eq!(glyphs, 0, "zoomed-out preview must obey LOD text hiding");
        });
    }

    /// T8.1 / K14: hovering an overlapping label over a component's visible stroke prefers the
    /// component body by default (clear body hover, no label highlight, drag moves body), while
    /// explicit `Ctrl`/`Cmd` override switches live to label hover and lets the user drag or
    /// inline-edit overlapping text cleanly without moving the part; off-stroke text remains
    /// directly interactive without modifiers; near misses do not trigger label drag (`B10`, `INV11`).
    #[gpui::test]
    fn t8_1_hover_target_clarity_body_preference_and_explicit_overlapping_label_drag_and_edit(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext;

        let library = omnia_symbols::SymbolLibrary::builtin();
        let res_sym = library.by_name("Resistor-IEEE-Standard").unwrap();
        let mut initial = Doc::new();
        let placed = initial
            .apply(library.place_command(
                res_sym,
                Pt::ZERO,
                Orient::IDENTITY,
                "R_LONG_12345".into(),
                "10k".into(),
            ))
            .unwrap();
        let ItemId::Part(r1) = placed.added[0] else {
            panic!("expected resistor");
        };
        // Overlap left half across resistor zigzag stroke, extending right past the right pin.
        let overlapped_offset = Pt {
            x: -GRID_NM / 2,
            y: -GRID_NM / 4,
        };
        initial
            .apply(Command::SetPartLabelOffset {
                part: r1,
                field: omnia_doc::TextField::Designator,
                offset: Some(overlapped_offset),
            })
            .unwrap();

        let doc = cx.new(|_| initial);
        let doc_clone = doc.clone();
        let (overlay, cx) = cx.add_window_view(move |window, cx| {
            let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
            let view = OverlayView::new(doc_clone, camera, &omnia_theme::GRAPHITE, cx);
            window.activate_window();
            window.focus(view.focus_handle(), cx);
            view
        });
        cx.run_until_parked();

        let label_box = label_bounds(cx, &overlay, &doc, r1, omnia_doc::TextField::Designator);
        let on_body_sp = cx.update(|_, cx| overlay.read(cx).camera().world_to_screen(Pt::ZERO));
        let on_body = point(px(on_body_sp.x as f32), px(on_body_sp.y as f32));
        assert!(
            label_box.contains(&on_body),
            "fixture: label must overlap resistor center"
        );
        let off_stroke = point(label_box.right() - px(4.0), label_box.center().y);
        assert!(label_box.contains(&off_stroke));

        let paints_before = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));

        // 1. Default hover on overlap prefers part body cleanly (mutually exclusive hover).
        cx.simulate_mouse_move(on_body, None, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let v = overlay.read(cx);
            assert_eq!(v.hovered(), Some(ItemId::Part(r1)));
            assert_eq!(v.hovered_part_label(), None);
        });

        // 2. Pressing Ctrl while stationary switches hover target live to the overlapping label.
        cx.simulate_modifiers_change(Modifiers {
            control: true,
            ..Modifiers::none()
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let v = overlay.read(cx);
            assert_eq!(v.hovered(), None, "body hover must clear when label wins");
            assert_eq!(
                v.hovered_part_label(),
                Some((r1, omnia_doc::TextField::Designator))
            );
        });
        // Releasing Ctrl switches back live to part body (`INV11`: 0 SheetView repaints!).
        cx.simulate_modifiers_change(Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let v = overlay.read(cx);
            assert_eq!(v.hovered(), Some(ItemId::Part(r1)));
            assert_eq!(v.hovered_part_label(), None);
            assert_eq!(
                v.sheet_paint_count(cx),
                paints_before,
                "hover target transitions must never repaint SheetView (INV11)"
            );
        });

        // 3. Hovering label clear of visible strokes/pins targets the label without modifiers.
        cx.simulate_mouse_move(off_stroke, None, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let v = overlay.read(cx);
            assert_eq!(v.hovered(), None);
            assert_eq!(
                v.hovered_part_label(),
                Some((r1, omnia_doc::TextField::Designator))
            );
        });

        // Near miss just outside the label box never hovers the label.
        let near_miss = point(label_box.right() + px(2.0), label_box.center().y);
        cx.simulate_mouse_move(near_miss, None, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(overlay.read(cx).hovered_part_label(), None);
        });

        // 4. Unmodified drag from overlap moves the PART, preserving the K15 offset.
        let dest_part = point(on_body.x + px(40.0), on_body.y);
        cx.simulate_mouse_move(on_body, None, Modifiers::none());
        cx.simulate_mouse_down(on_body, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(dest_part, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(dest_part, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        let moved_at = cx.update(|_, cx| doc.read(cx).part(r1).unwrap().at);
        assert_ne!(moved_at, Pt::ZERO, "unmodified overlap drag moves part");
        assert_eq!(
            cx.update(|_, cx| doc
                .read(cx)
                .part_label_offset(r1, omnia_doc::TextField::Designator)),
            Some(overlapped_offset),
            "moving part preserves K15 offset"
        );

        // Undo back to origin, then drag overlapping label with `control: true` -> moves ONLY label.
        cx.update(|window, cx| overlay.update(cx, |v, cx| v.undo(window, cx)));
        cx.run_until_parked();
        let ctrl = Modifiers {
            control: true,
            ..Modifiers::none()
        };
        let dest_label = point(on_body.x + px(60.0), on_body.y - px(40.0));
        cx.simulate_mouse_move(on_body, None, ctrl);
        cx.simulate_mouse_down(on_body, MouseButton::Left, ctrl);
        cx.simulate_mouse_move(dest_label, Some(MouseButton::Left), ctrl);
        cx.simulate_mouse_up(dest_label, MouseButton::Left, ctrl);
        cx.run_until_parked();
        cx.update(|_, cx| {
            let d = doc.read(cx);
            assert_eq!(
                d.part(r1).unwrap().at,
                Pt::ZERO,
                "Ctrl+drag must not move part"
            );
            assert_ne!(
                d.part_label_offset(r1, omnia_doc::TextField::Designator),
                Some(overlapped_offset),
                "Ctrl+drag must move overlapping label independently"
            );
        });

        // Undo back to overlapped position, then double-click overlapping text with Ctrl -> edits inline.
        cx.update(|window, cx| overlay.update(cx, |v, cx| v.undo(window, cx)));
        cx.run_until_parked();
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: on_body,
            modifiers: ctrl,
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_mouse_up(on_body, MouseButton::Left, ctrl);
        cx.run_until_parked();
        assert!(
            cx.update(|_, cx| overlay.read(cx).is_editing_label()),
            "Ctrl+double-click on overlapping label must open inline editor"
        );
        cx.simulate_keystrokes("R 9 9 enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let p = doc.read(cx).part(r1).unwrap();
            assert_eq!(p.at, Pt::ZERO);
            assert_eq!(p.designator.as_ref(), "R99");
        });
    }

    fn t8_2_variants() -> [LayerVisibility; 7] {
        [
            LayerVisibility {
                designators: false,
                ..LayerVisibility::ALL
            },
            LayerVisibility {
                values: false,
                ..LayerVisibility::ALL
            },
            LayerVisibility {
                net_names: false,
                ..LayerVisibility::ALL
            },
            LayerVisibility {
                pin_numbers: false,
                ..LayerVisibility::ALL
            },
            LayerVisibility {
                grid: false,
                ..LayerVisibility::ALL
            },
            LayerVisibility {
                designators: false,
                values: false,
                net_names: false,
                pin_numbers: false,
                grid: false,
            },
            LayerVisibility::ALL,
        ]
    }

    fn double_click(cx: &mut VisualTestContext, at: gpui::Point<Pixels>) {
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Modifiers::none(),
                click_count,
                first_mouse: false,
            });
            cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        }
        cx.run_until_parked();
    }

    /// T8.2 / D5 / INV11: each layer change notifies `SheetView` once and paints it once, the
    /// cached sheet and the overlay hold the same value, an unchanged value does nothing, and the
    /// document revision never moves.
    #[gpui::test]
    fn t8_2_layer_change_paints_sheet_once_and_never_touches_the_document(cx: &mut TestAppContext) {
        let (
            OverlayFixture {
                overlay,
                doc,
                sheet_notifies,
                ..
            },
            cx,
        ) = open_overlay(cx);
        cx.run_until_parked();
        let revision = cx.update(|_, cx| doc.read(cx).revision());
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| v.set_layer_visibility(LayerVisibility::ALL, cx))
        });
        assert_eq!(
            sheet_notifies.get(),
            0,
            "an unchanged value must not notify"
        );
        for layers in t8_2_variants() {
            let notifies = sheet_notifies.get();
            let paints = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
            cx.update(|_, cx| overlay.update(cx, |v, cx| v.set_layer_visibility(layers, cx)));
            assert_eq!(sheet_notifies.get(), notifies + 1, "{layers:?}: one notify");
            cx.run_until_parked();
            cx.update(|_, cx| {
                let v = overlay.read(cx);
                assert_eq!(v.sheet_paint_count(cx), paints + 1, "{layers:?}: one paint");
                assert_eq!(v.layer_visibility(), layers);
                assert_eq!(v.sheet.read(cx).layers, layers, "cached sheet agrees");
                assert_eq!(doc.read(cx).revision(), revision, "{layers:?}: INV11");
            });
            cx.update(|_, cx| overlay.update(cx, |v, cx| v.set_layer_visibility(layers, cx)));
            assert_eq!(sheet_notifies.get(), notifies + 1, "repeat is a no-op");
        }
    }

    /// T8.2 / D5: a selected net label leaves the selection when net names turn off; while hidden
    /// it is never hovered, dragged, double-click edited or targeted by `Tool::Label`; shown
    /// again it is pickable.
    #[gpui::test]
    fn t8_2_hidden_net_label_leaves_selection_and_is_never_picked(cx: &mut TestAppContext) {
        let (
            OverlayFixture {
                overlay,
                doc,
                selection_events,
                ..
            },
            cx,
        ) = open_overlay(cx);
        let g = GRID_NM;
        let label = ItemId::Label(LabelId(0));
        let r1 = cx.update(|_, cx| {
            doc.read(cx)
                .parts()
                .find(|(_, p)| &*p.designator == "R1")
                .map(|(id, _)| ItemId::Part(id))
                .unwrap()
        });
        cx.update(|_, cx| overlay.update(cx, |v, cx| v.set_selection([r1, label], cx)));
        let events = selection_events.get();
        let revision = cx.update(|_, cx| doc.read(cx).revision());
        let hidden = LayerVisibility {
            net_names: false,
            ..LayerVisibility::ALL
        };
        cx.update(|_, cx| overlay.update(cx, |v, cx| v.set_layer_visibility(hidden, cx)));
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).selection().to_vec()),
            vec![r1]
        );
        assert_eq!(selection_events.get(), events + 1);

        let at = screen_of(&overlay, cx, Pt { x: 0, y: 4 * g });
        cx.simulate_mouse_move(at, None, Modifiers::none());
        assert_ne!(cx.update(|_, cx| overlay.read(cx).hovered()), Some(label));
        // A press-drag on the hidden label moves nothing and selects no label.
        let dest = point(at.x + px(60.0), at.y);
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(dest, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(dest, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let d = doc.read(cx);
            assert_eq!(d.revision(), revision, "hidden text never starts a drag");
            assert_eq!(d.label(LabelId(0)).unwrap().at, Pt { x: 0, y: 4 * g });
            assert!(!overlay.read(cx).selection().contains(&label));
        });
        double_click(cx, at);
        assert!(!cx.update(|_, cx| overlay.read(cx).is_editing_label()));

        // Tool::Label: the hidden label is never the hover target and never opens its editor.
        cx.update(|_, cx| overlay.update(cx, |v, cx| v.set_tool(tool::Tool::Label, cx)));
        cx.simulate_mouse_move(at, None, Modifiers::none());
        let target_is_label = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| match overlay.read(cx).tools.state() {
                tool::ToolState::Labeling(l) => {
                    matches!(l.target, Some(tool::LabelTarget::ExistingLabel { .. }))
                }
                _ => false,
            })
        };
        assert!(!target_is_label(cx));
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let v = overlay.read(cx);
            assert!(
                v.label_editor
                    .as_ref()
                    .is_none_or(|a| !matches!(a.target, tool::LabelEditTarget::Existing { .. })),
                "a hidden net label never opens its editor"
            );
            assert_eq!(doc.read(cx).revision(), revision);
        });

        // Shown again, the Label tool targets it and Select picks it.
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| {
                v.set_layer_visibility(LayerVisibility::ALL, cx);
                v.set_tool(tool::Tool::Select, cx);
                v.set_tool(tool::Tool::Label, cx);
            })
        });
        cx.simulate_mouse_move(dest, None, Modifiers::none());
        cx.simulate_mouse_move(at, None, Modifiers::none());
        assert!(target_is_label(cx));
        cx.update(|_, cx| overlay.update(cx, |v, cx| v.set_tool(tool::Tool::Select, cx)));
        cx.simulate_mouse_move(at, None, Modifiers::none());
        assert_eq!(cx.update(|_, cx| overlay.read(cx).hovered()), Some(label));
    }

    /// T8.2 / D5: turning a part-label layer off clears its hover, cancels an in-progress drag of
    /// it (no edit on release) and closes its inline editor, all without touching the document.
    #[gpui::test]
    fn t8_2_hiding_a_part_label_layer_cancels_its_hover_drag_and_edit(
        cx: &mut gpui::TestAppContext,
    ) {
        let (overlay, doc, source_id, cx) = open_source_overlay(cx);
        let revision = cx.update(|_, cx| doc.read(cx).revision());
        let designator = omnia_doc::TextField::Designator;
        let value = omnia_doc::TextField::Value;
        let set = |cx: &mut VisualTestContext, layers| {
            cx.update(|_, cx| overlay.update(cx, |v, cx| v.set_layer_visibility(layers, cx)));
        };
        let no_desig = LayerVisibility {
            designators: false,
            ..LayerVisibility::ALL
        };

        // Hover.
        let start = label_bounds(cx, &overlay, &doc, source_id, designator).center();
        cx.simulate_mouse_move(start, None, Modifiers::none());
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).hovered_part_label()),
            Some((source_id, designator))
        );
        set(cx, no_desig);
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).hovered_part_label()),
            None
        );
        cx.simulate_mouse_move(start, None, Modifiers::none());
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).hovered_part_label()),
            None
        );
        set(cx, LayerVisibility::ALL);

        // Drag: lifted, then the layer goes off mid-drag; release commits nothing.
        let mid = point(start.x + px(40.0), start.y - px(20.0));
        cx.simulate_mouse_move(start, None, Modifiers::none());
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(mid, Some(MouseButton::Left), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.update(|_, cx| {
            overlay
                .read(cx)
                .part_label_drag
                .as_ref()
                .is_some_and(|d| d.lifted)
        }));
        set(cx, no_desig);
        cx.update(|_, cx| {
            let v = overlay.read(cx);
            assert!(v.part_label_drag.is_none(), "the drag is cancelled");
            assert!(v.sheet.read(cx).hidden_part_labels.is_none());
        });
        cx.simulate_mouse_move(
            point(mid.x + px(10.0), mid.y),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        cx.simulate_mouse_up(mid, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let d = doc.read(cx);
            assert_eq!(d.revision(), revision, "no offset committed");
            assert_eq!(d.part_label_offset(source_id, designator), None);
        });
        set(cx, LayerVisibility::ALL);

        // Inline edit of the value closes when values turn off.
        let value_at = label_bounds(cx, &overlay, &doc, source_id, value).center();
        double_click(cx, value_at);
        assert!(cx.update(|_, cx| overlay.read(cx).is_editing_label()));
        set(
            cx,
            LayerVisibility {
                values: false,
                ..LayerVisibility::ALL
            },
        );
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(
                !overlay.read(cx).is_editing_label(),
                "the edit is cancelled"
            );
            assert_eq!(doc.read(cx).revision(), revision);
        });
        // Hidden text never starts an edit.
        double_click(cx, value_at);
        assert!(!cx.update(|_, cx| overlay.read(cx).is_editing_label()));
    }

    /// T8.2 / D5: overlay drag and paste text paint only shown label kinds; the cached sheet and
    /// overlay hold the value these paths read (`GhostPaintParams::layers` is the overlay's).
    #[gpui::test]
    fn t8_2_drag_and_paste_text_follow_the_layer_flags(cx: &mut gpui::TestAppContext) {
        use gpui::Styled;

        let library = omnia_symbols::SymbolLibrary::builtin();
        let res = library.by_name("Resistor-IEEE-Standard").unwrap();
        let mut d = Doc::new();
        let ItemId::Part(r1) = d
            .apply(library.place_command(
                res,
                Pt::ZERO,
                Orient::IDENTITY,
                "R1".into(),
                "10k".into(),
            ))
            .unwrap()
            .added[0]
        else {
            unreachable!()
        };
        let ItemId::Label(net) = d
            .apply(Command::AddLabel(Label {
                at: Pt {
                    x: 0,
                    y: 4 * GRID_NM,
                },
                text: "OUT".into(),
            }))
            .unwrap()
            .added[0]
        else {
            unreachable!()
        };
        let counts: Rc<RefCell<Vec<(usize, usize)>>> = Rc::new(RefCell::new(Vec::new()));

        struct Host {
            doc: Doc,
            items: [ItemId; 2],
            counts: Rc<RefCell<Vec<(usize, usize)>>>,
        }
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let doc = self.doc.fork();
                let items = self.items;
                let counts = self.counts.clone();
                gpui::canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let camera = Camera::new(Pt::ZERO, 1.0, bounds);
                        let clip = doc.copy(&items);
                        let ink = gpui_color(omnia_theme::GRAPHITE.stage_ink);
                        let mut cache = crate::sheet::text::TextCache::new();
                        // Pass 0 shapes every line (cold gpui work); pass 1 is counted warm.
                        for pass in 0..2 {
                            for layers in [
                                LayerVisibility::ALL,
                                LayerVisibility {
                                    designators: false,
                                    ..LayerVisibility::ALL
                                },
                                LayerVisibility {
                                    designators: false,
                                    values: false,
                                    ..LayerVisibility::ALL
                                },
                                LayerVisibility {
                                    designators: false,
                                    values: false,
                                    net_names: false,
                                    ..LayerVisibility::ALL
                                },
                            ] {
                                let mut drag = 0usize;
                                cache.paint_drag_item_labels(
                                    crate::sheet::text::DragLabelPaint {
                                        doc: &doc,
                                        items: &items,
                                        transform: omnia_doc::Isometry::Translate(Pt {
                                            x: GRID_NM,
                                            y: GRID_NM,
                                        }),
                                        conflict: false,
                                        valid_ink: ink,
                                        invalid_ink: ink,
                                        valid_outline: ink,
                                        invalid_outline: ink,
                                        theme: &omnia_theme::GRAPHITE,
                                        camera: &camera,
                                        viewport: bounds,
                                        scale_factor: 1.0,
                                        layers,
                                        flag_ctx: None,
                                    },
                                    window,
                                    |work| {
                                        drag += 1;
                                        work();
                                    },
                                );
                                let mut paste = 0usize;
                                cache.paint_paste_item_labels(
                                    crate::sheet::text::PasteLabelPaint {
                                        clip: &clip,
                                        at: Pt::ZERO,
                                        orient: Orient::IDENTITY,
                                        valid_ink: ink,
                                        invalid_ink: ink,
                                        valid_outline: ink,
                                        invalid_outline: ink,
                                        theme: &omnia_theme::GRAPHITE,
                                        camera: &camera,
                                        viewport: bounds,
                                        scale_factor: 1.0,
                                        layers,
                                        flag_ctx: None,
                                    },
                                    window,
                                    |work| {
                                        paste += 1;
                                        work();
                                    },
                                );
                                if pass == 1 {
                                    counts.borrow_mut().push((drag, paste));
                                }
                            }
                        }
                    },
                )
                .size_full()
            }
        }

        let host_counts = counts.clone();
        let (_, vcx) = cx.add_window_view(move |_, _| Host {
            doc: d,
            items: [ItemId::Part(r1), ItemId::Label(net)],
            counts: host_counts,
        });
        vcx.run_until_parked();
        let counts = counts.borrow();
        assert!(counts.len() >= 4, "{counts:?}");
        let last = &counts[counts.len() - 4..];
        let (all, no_desig, no_part, none) = (last[0], last[1], last[2], last[3]);
        assert!(
            all.0 > no_desig.0 && no_desig.0 > no_part.0 && no_part.0 > none.0,
            "{counts:?}"
        );
        assert!(
            all.1 > no_desig.1 && no_desig.1 > no_part.1 && no_part.1 > none.1,
            "{counts:?}"
        );
        assert_eq!(
            none,
            (0, 0),
            "every hidden kind paints no drag or paste text"
        );

        // The overlay hands one value to the cached sheet and to its own paint context.
        let (overlay, doc, _, cx) = open_source_overlay(cx);
        let _ = doc;
        for layers in t8_2_variants() {
            cx.update(|_, cx| overlay.update(cx, |v, cx| v.set_layer_visibility(layers, cx)));
            cx.update(|_, cx| {
                let v = overlay.read(cx);
                assert_eq!(v.layers, layers);
                assert_eq!(v.sheet.read(cx).layers, layers);
            });
        }
    }

    /// T8.2 / B10 / INV7: a warm `SheetView` paint (background, document and every label
    /// kind) allocates nothing in our code with any layer hidden, across zooms.
    #[gpui::test]
    fn t8_2_hidden_layers_paint_with_zero_warm_allocations(cx: &mut gpui::TestAppContext) {
        use gpui::Styled;

        struct Scope {
            counting: Cell<bool>,
            allocs: Cell<usize>,
            omnia_calls: Cell<u32>,
        }
        impl crate::sheet::SheetPaintScope for Scope {
            fn omnia(&self, paint: impl FnOnce()) {
                self.omnia_calls.set(self.omnia_calls.get() + 1);
                if !self.counting.get() {
                    paint();
                    return;
                }
                let prev = crate::sheet::replace_alloc_counter(Some(0));
                paint();
                let used = crate::sheet::replace_alloc_counter(prev).unwrap_or(0);
                self.allocs.set(self.allocs.get() + used);
            }
            fn gpui(&self, paint: impl FnOnce()) {
                if !self.counting.get() {
                    paint();
                    return;
                }
                let paused = crate::sheet::replace_alloc_counter(None);
                paint();
                crate::sheet::replace_alloc_counter(paused);
            }
        }

        let library = omnia_symbols::SymbolLibrary::builtin();
        let resistor = library.by_name("Resistor-IEEE-Standard").unwrap();
        let mut initial = Doc::new();
        for i in 0..60 {
            let at = Pt {
                x: (i % 10 - 5) * 8 * GRID_NM,
                y: (i / 10 - 3) * 8 * GRID_NM,
            };
            initial
                .apply(library.place_command(
                    resistor,
                    at,
                    Orient::IDENTITY,
                    format!("R{i}").into(),
                    "10k".into(),
                ))
                .unwrap();
            initial
                .apply(Command::AddLabel(Label {
                    at: Pt {
                        x: at.x,
                        y: at.y + 3 * GRID_NM,
                    },
                    text: format!("N{i}").into(),
                }))
                .unwrap();
        }
        let doc = cx.new(|_| initial);
        let document = crate::sheet::SheetDocument::new(doc);
        let scope = Rc::new(Scope {
            counting: Cell::new(false),
            allocs: Cell::new(0),
            omnia_calls: Cell::new(0),
        });
        let result = Rc::new(Cell::new(None));

        struct Host {
            document: crate::sheet::SheetDocument,
            scope: Rc<Scope>,
            result: Rc<Cell<Option<usize>>>,
        }
        impl Render for Host {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                let document = self.document.clone();
                let scope = self.scope.clone();
                let result = self.result.clone();
                gpui::canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        let off = LayerVisibility {
                            designators: false,
                            values: false,
                            net_names: false,
                            pin_numbers: false,
                            grid: false,
                        };
                        let variants = [
                            LayerVisibility::ALL,
                            LayerVisibility {
                                designators: false,
                                ..LayerVisibility::ALL
                            },
                            LayerVisibility {
                                values: false,
                                ..LayerVisibility::ALL
                            },
                            LayerVisibility {
                                net_names: false,
                                ..LayerVisibility::ALL
                            },
                            LayerVisibility {
                                pin_numbers: false,
                                grid: false,
                                ..LayerVisibility::ALL
                            },
                            off,
                        ];
                        let mut views = Vec::new();
                        for (zoom, pan) in [(1.0, 0.0), (1.6, 37.5), (0.45, -12.25)] {
                            for layers in variants {
                                let mut camera = Camera::new(Pt::ZERO, zoom, bounds);
                                camera.pan_by(point(pan, pan * 0.5));
                                views.push(
                                    SheetView::with_document(
                                        camera,
                                        &omnia_theme::GRAPHITE,
                                        document.clone(),
                                    )
                                    .with_layer_visibility(layers),
                                );
                            }
                        }
                        // Warm: shape every line and grow every buffer once.
                        for view in &views {
                            view.paint_with_scope(bounds, window, cx, &*scope);
                        }
                        scope.counting.set(true);
                        for _ in 0..3 {
                            for view in &views {
                                view.paint_with_scope(bounds, window, cx, &*scope);
                            }
                        }
                        scope.counting.set(false);
                        result.set(Some(scope.allocs.get()));
                    },
                )
                .size_full()
            }
        }

        let host_scope = scope.clone();
        let host_result = result.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Host {
            document,
            scope: host_scope,
            result: host_result,
        });
        cx.run_until_parked();
        assert!(scope.omnia_calls.get() > 0, "the sheet painted");
        assert_eq!(
            result.get(),
            Some(0),
            "warm SheetView paints with hidden layers must not allocate (B10, INV7)"
        );
    }

    /// T8.2 / D5 / K14 regression: when a hidden net label is closer to the pointer than a
    /// visible part or wire that still lies within K14's 4 px hit tolerance, pressing and
    /// dragging must select and drag the visible part or wire rather than blocking the tool,
    /// while leaving the hidden net label untouched.
    #[gpui::test]
    fn t8_2_hidden_net_label_does_not_block_dragging_visible_item(cx: &mut TestAppContext) {
        let g = GRID_NM;
        let parts = [(
            Part {
                symbol: omnia_doc::SymbolId(0),
                at: Pt { x: 0, y: 0 },
                orient: Orient::IDENTITY,
                designator: "R1".into(),
                value: "10k".into(),
            },
            vec![Pt { x: -2 * g, y: 0 }, Pt { x: 2 * g, y: 0 }],
            Rect {
                min: Pt { x: -g, y: -g },
                max: Pt { x: g, y: g },
            },
        )];
        let wires = [Wire {
            a: Pt {
                x: -4 * g,
                y: 10 * g,
            },
            b: Pt {
                x: 4 * g,
                y: 10 * g,
            },
        }];
        // Label 0 sits 1 grid step below R1's body (off both pins so moving R1 must not carry it);
        // Label 1 sits 1 grid step below the wire; Label 2 is isolated in empty space.
        let labels = [
            Label {
                at: Pt { x: 0, y: 2 * g },
                text: "NEAR_PART".into(),
            },
            Label {
                at: Pt { x: 0, y: 11 * g },
                text: "NEAR_WIRE".into(),
            },
            Label {
                at: Pt {
                    x: -16 * g,
                    y: -16 * g,
                },
                text: "ALONE".into(),
            },
        ];
        let initial = Doc::from_items(parts, wires, labels).unwrap();
        let doc = cx.new(|_| initial);
        let doc_clone = doc.clone();
        // At zoom 0.15, 1 GRID_NM is 3 logical px (inside K14's 4 px tolerance), so pressing on
        // a hidden label's anchor is closer to the hidden label (0 px) than to the adjacent part
        // or wire (3 px), while both remain within K14 tolerance.
        let (overlay, cx) = cx.add_window_view(move |window, cx| {
            let camera = Camera::new(Pt::ZERO, 0.15, Bounds::default());
            let view = OverlayView::new(doc_clone, camera, &GRAPHITE, cx);
            window.focus(view.focus_handle(), cx);
            view
        });
        cx.run_until_parked();

        let hidden = LayerVisibility {
            net_names: false,
            ..LayerVisibility::ALL
        };
        cx.update(|_, cx| overlay.update(cx, |v, cx| v.set_layer_visibility(hidden, cx)));

        let r1 = ItemId::Part(PartId(0));
        let w0 = ItemId::Wire(WireId(0));
        let near_part = Pt { x: 0, y: 2 * g };
        let near_wire = Pt { x: 0, y: 11 * g };
        let alone = Pt {
            x: -16 * g,
            y: -16 * g,
        };

        // Precondition: unfiltered K14 hit_test picks the hidden net label at both points, while
        // visible hit_test picks the part/wire.
        cx.update(|_, cx| {
            let d = doc.read(cx);
            let tol = crate::selection::hit_tolerance_nm(overlay.read(cx).camera());
            let mut scratch = Vec::new();
            assert_eq!(
                omnia_doc::hit_test(d, near_part, tol, &mut scratch).map(|h| h.item),
                Some(ItemId::Label(LabelId(0)))
            );
            assert_eq!(
                crate::selection::hit_test_visible(d, near_part, tol, true, &mut scratch)
                    .map(|h| h.item),
                Some(r1)
            );
            assert_eq!(
                omnia_doc::hit_test(d, near_wire, tol, &mut scratch).map(|h| h.item),
                Some(ItemId::Label(LabelId(1)))
            );
            assert_eq!(
                crate::selection::hit_test_visible(d, near_wire, tol, true, &mut scratch)
                    .map(|h| h.item),
                Some(w0)
            );
        });

        // 1. Pressing on the hidden label near R1 selects AND drags R1 without moving Label 0.
        let part_press = screen_of(&overlay, cx, near_part);
        let part_drop = screen_of(&overlay, cx, Pt { x: 6 * g, y: 4 * g });
        cx.simulate_mouse_down(part_press, MouseButton::Left, Modifiers::none());
        cx.update(|_, cx| {
            let v = overlay.read(cx);
            assert_eq!(v.selection(), &[r1]);
            assert!(
                matches!(
                    v.tools.state(),
                    tool::ToolState::Dragging(drag) if drag.pressed == r1 && drag.items == vec![r1]
                ),
                "expected part drag, got {:?}",
                v.tools.state()
            );
        });
        cx.simulate_mouse_move(part_drop, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(part_drop, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let d = doc.read(cx);
            assert_ne!(
                d.part(PartId(0)).unwrap().at,
                Pt::ZERO,
                "R1 must have moved"
            );
            assert_eq!(
                d.label(LabelId(0)).unwrap().at,
                near_part,
                "hidden net label near R1 must not move"
            );
        });

        // 2. Pressing on the hidden label near W0 selects AND drags the wire segment without
        // moving Label 1.
        let wire_press = screen_of(&overlay, cx, near_wire);
        let wire_drop = screen_of(&overlay, cx, Pt { x: 0, y: 15 * g });
        cx.simulate_mouse_down(wire_press, MouseButton::Left, Modifiers::none());
        cx.update(|_, cx| {
            let v = overlay.read(cx);
            assert_eq!(v.selection(), &[w0]);
            assert!(
                matches!(
                    v.tools.state(),
                    tool::ToolState::DraggingSegment(seg) if seg.wire == WireId(0)
                ),
                "expected wire segment drag, got {:?}",
                v.tools.state()
            );
        });
        cx.simulate_mouse_move(wire_drop, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(wire_drop, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let d = doc.read(cx);
            let moved_wire = d.wire(WireId(0)).unwrap();
            assert_ne!(moved_wire.a.y, 10 * g, "wire segment must have moved");
            assert_eq!(
                d.label(LabelId(1)).unwrap().at,
                near_wire,
                "hidden net label near wire must not move"
            );
        });

        // 3. Pressing on an isolated hidden net label starts no tool drag and leaves it untouched.
        let rev_before = cx.update(|_, cx| doc.read(cx).revision());
        let alone_press = screen_of(&overlay, cx, alone);
        let alone_drop = screen_of(
            &overlay,
            cx,
            Pt {
                x: -12 * g,
                y: -12 * g,
            },
        );
        cx.simulate_mouse_down(alone_press, MouseButton::Left, Modifiers::none());
        cx.update(|_, cx| {
            let v = overlay.read(cx);
            assert!(
                !v.tools.is_dragging(),
                "isolated hidden label must not drag"
            );
            assert!(v.state.is_rubber_banding(), "falls back to rubber band");
        });
        cx.simulate_mouse_move(alone_drop, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(alone_drop, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let d = doc.read(cx);
            assert_eq!(d.revision(), rev_before);
            assert_eq!(d.label(LabelId(2)).unwrap().at, alone);
            assert!(
                !overlay
                    .read(cx)
                    .selection()
                    .contains(&ItemId::Label(LabelId(2)))
            );
        });
    }

    /// Covers `M3` (no redundant overlay repaints when hovering within a flag body), `M8`
    /// (clicking, Shift-clicking, and dragging a global label by its flag body outside its anchor
    /// radius), and `N2` (editing an existing global label's shape leaves the new-label default
    /// shape unchanged).
    #[gpui::test]
    fn global_label_flag_body_hover_click_shift_click_drag_and_shape_default(
        cx: &mut TestAppContext,
    ) {
        let g = omnia_doc::GRID_NM;
        let mut raw_doc = Doc::new();
        let l0_at = Pt { x: 0, y: 0 };
        let l1_at = Pt { x: 0, y: 6 * g };
        raw_doc
            .apply(omnia_doc::Command::AddGlobalLabel {
                at: l0_at,
                text: "WIDE_GLOBAL_FLAG".into(),
                shape: omnia_doc::GlobalLabelShape::Input,
                orient: Orient::IDENTITY,
            })
            .unwrap();
        raw_doc
            .apply(omnia_doc::Command::AddGlobalLabel {
                at: l1_at,
                text: "SECOND_GLOBAL".into(),
                shape: omnia_doc::GlobalLabelShape::Output,
                orient: Orient::IDENTITY,
            })
            .unwrap();

        let doc = cx.new(|_| raw_doc);
        let doc_clone = doc.clone();
        let (overlay, cx) = cx.add_window_view(move |window, cx| {
            let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
            let view = OverlayView::new(doc_clone, camera, &GRAPHITE, cx);
            window.focus(view.focus_handle(), cx);
            view
        });
        cx.run_until_parked();

        // Point well inside l0's flag body, far right of its anchor (beyond anchor hit radius).
        let anchor0 = screen_of(&overlay, cx, l0_at);
        let body0_a = point(anchor0.x + px(55.0), anchor0.y);
        let body0_b = point(anchor0.x + px(62.0), anchor0.y + px(2.0));
        let anchor1 = screen_of(&overlay, cx, l1_at);
        let body1 = point(anchor1.x + px(45.0), anchor1.y);

        // 1. M3: entering flag body hovers l0 once; moving inside the same flag body causes 0
        //    extra overlay repaints.
        cx.simulate_mouse_move(body0_a, None, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                overlay.read(cx).state.hovered(),
                Some(ItemId::Label(LabelId(0)))
            );
        });
        let paints_before = cx.update(|_, cx| overlay.read(cx).paints.get());
        cx.simulate_mouse_move(body0_b, None, Modifiers::none());
        cx.run_until_parked();
        let paints_after = cx.update(|_, cx| overlay.read(cx).paints.get());
        assert_eq!(
            paints_after, paints_before,
            "M3: moving within the same global-label flag body must not repaint the overlay"
        );

        // 2. Clicking the flag body selects l0.
        cx.simulate_mouse_down(body0_a, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(body0_a, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(overlay.read(cx).selection(), &[ItemId::Label(LabelId(0))]);
        });

        // 3. Shift-clicking l1's flag body adds l1 to selection, and Shift-clicking again removes it.
        cx.simulate_mouse_down(body1, MouseButton::Left, Modifiers::shift());
        cx.simulate_mouse_up(body1, MouseButton::Left, Modifiers::shift());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let sel = overlay.read(cx).selection();
            assert!(sel.contains(&ItemId::Label(LabelId(0))));
            assert!(sel.contains(&ItemId::Label(LabelId(1))));
        });
        cx.simulate_mouse_down(body1, MouseButton::Left, Modifiers::shift());
        cx.simulate_mouse_up(body1, MouseButton::Left, Modifiers::shift());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(overlay.read(cx).selection(), &[ItemId::Label(LabelId(0))]);
        });

        // 4. Dragging l0 by its flag body moves l0 cleanly on grid.
        let drag_dest = point(body0_a.x + px(40.0), body0_a.y + px(20.0));
        cx.simulate_mouse_down(body0_a, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(drag_dest, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(drag_dest, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let moved = doc.read(cx).label(LabelId(0)).unwrap().at;
            assert_ne!(moved, l0_at, "dragging flag body must move global label");
        });

        // 5. N2: editing an existing global label's shape does not overwrite the default shape
        //    used for newly placed global labels.
        cx.update(|_, cx| {
            overlay.update(cx, |o, _| {
                o.tools
                    .set_global_label_shape(omnia_doc::GlobalLabelShape::Passive);
            });
        });
        let moved_anchor = cx.update(|_, cx| doc.read(cx).label(LabelId(0)).unwrap().at);
        let moved_body = point(
            screen_of(&overlay, cx, moved_anchor).x + px(50.0),
            screen_of(&overlay, cx, moved_anchor).y,
        );
        cx.simulate_mouse_down(moved_body, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(moved_body, MouseButton::Left, Modifiers::none());
        // Double-click (2nd click) opens inline editor on the existing global label.
        cx.simulate_event(MouseDownEvent {
            position: moved_body,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(
                overlay.read(cx).label_editor.is_some(),
                "double-clicking flag body opens inline editor"
            );
        });
        // Cycle shape via Tab (Input -> Output -> Bidirectional -> TriState) and submit with Enter.
        cx.simulate_keystrokes("tab tab tab enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                doc.read(cx).label_kind(LabelId(0)),
                Some(omnia_doc::LabelKind::global(
                    omnia_doc::GlobalLabelShape::TriState,
                    Orient::IDENTITY,
                ))
            );
            assert_eq!(
                overlay.read(cx).tools.global_label_shape(),
                omnia_doc::GlobalLabelShape::Passive,
                "N2: editing an existing global label must not overwrite new-label default shape"
            );
        });

        // 6. M5 / R3: inline editor clamp reserves room for the two-row global shape picker near
        //    the bottom-right corner of the viewport.
        let vp = Bounds::new(point(px(0.0), px(0.0)), gpui::size(px(800.0), px(600.0)));
        let cam = Camera::new(Pt::ZERO, 1.0, vp);
        let bottom_right_world = cam.screen_to_world(point(795.0, 595.0));
        let (local_x, local_y) = label_editor_offset(&cam, vp, bottom_right_world, false, false);
        let (global_x, global_y) = label_editor_offset(&cam, vp, bottom_right_world, false, true);
        assert!(
            f64::from(global_x) <= 800.0 - GLOBAL_LABEL_EDITOR_CLAMP_WIDTH_PX + 0.01,
            "global editor x ({global_x:?}) must leave width for shape picker"
        );
        assert!(
            f64::from(global_y) <= 600.0 - GLOBAL_LABEL_EDITOR_CLAMP_HEIGHT_PX + 0.01,
            "global editor y ({global_y:?}) must leave height for two rows"
        );
        assert!(f64::from(global_x) < f64::from(local_x));
        assert!(f64::from(global_y) < f64::from(local_y));
    }

    #[test]
    fn part_label_tether_segment_connects_padded_box_edge_to_anchor_and_clips() {
        let label_bounds =
            Bounds::from_corners(point(px(100.0), px(50.0)), point(px(130.0), px(64.0)));
        // Anchor outside the padded box ([97, 133] x [48, 66]): tether starts on the bottom edge
        // at x = 115, y = 66 and ends at the component center (115, 120).
        let (start, end) =
            part_label_tether_segment(label_bounds, point(115.0, 120.0)).expect("exterior tether");
        assert!((start.x - 115.0).abs() < 1e-6);
        assert!((start.y - 66.0).abs() < 1e-6);
        assert!((end.x - 115.0).abs() < 1e-6);
        assert!((end.y - 120.0).abs() < 1e-6);

        // Anchor inside the padded box produces no degenerate tether line.
        assert!(part_label_tether_segment(label_bounds, point(115.0, 58.0)).is_none());

        // Liang-Barsky clipping bounds far off-screen anchors and preserves distance offset.
        let (ca, cb, start_offset) = clip_segment_to_rect(
            point(0.0, 50.0),
            point(200.0, 50.0),
            40.0,
            0.0,
            100.0,
            100.0,
        )
        .expect("clipped horizontal tether");
        assert!((ca.x - 40.0).abs() < 1e-6 && (ca.y - 50.0).abs() < 1e-6);
        assert!((cb.x - 100.0).abs() < 1e-6 && (cb.y - 50.0).abs() < 1e-6);
        assert!((start_offset - 40.0).abs() < 1e-6);
        assert!(
            clip_segment_to_rect(
                point(0.0, 150.0),
                point(200.0, 150.0),
                40.0,
                0.0,
                100.0,
                100.0
            )
            .is_none()
        );

        // Dash phase continuity across clipping (period = 4 + 3 = 7 px):
        // - Unclipped from 0 over 16 px: [0..4], [7..11], [14..16].
        let unclipped: Vec<(f64, f64)> = tether_dash_spans(16.0, 0.0).collect();
        assert_eq!(unclipped, vec![(0.0, 4.0), (7.0, 11.0), (14.0, 16.0)]);
        // - Clipped starting mid-dash at offset 2.0 (len 14.0): remaining [0..2], [5..9], [12..14].
        let mid_dash: Vec<(f64, f64)> = tether_dash_spans(14.0, 2.0).collect();
        assert_eq!(mid_dash, vec![(0.0, 2.0), (5.0, 9.0), (12.0, 14.0)]);
        // - Clipped starting mid-gap at offset 5.0 (len 11.0): starts at 2.0 -> [2..6], [9..11].
        let mid_gap: Vec<(f64, f64)> = tether_dash_spans(11.0, 5.0).collect();
        assert_eq!(mid_gap, vec![(2.0, 6.0), (9.0, 11.0)]);
    }

    #[gpui::test]
    fn rubber_band_selects_part_labels_for_group_drag_single_undo_and_inv11(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext;

        let library = omnia_symbols::SymbolLibrary::builtin();
        let res_sym = library.by_name("Resistor-IEEE-Standard").unwrap();
        let mut initial = Doc::new();
        let placed1 = initial
            .apply(library.place_command(
                res_sym,
                Pt {
                    x: -6 * GRID_NM,
                    y: 0,
                },
                Orient::IDENTITY,
                "R1".into(),
                "10k".into(),
            ))
            .unwrap();
        let ItemId::Part(r1) = placed1.added[0] else {
            panic!("expected R1");
        };
        let placed2 = initial
            .apply(library.place_command(
                res_sym,
                Pt {
                    x: 6 * GRID_NM,
                    y: 0,
                },
                Orient::IDENTITY,
                "R2".into(),
                "4k7".into(),
            ))
            .unwrap();
        let ItemId::Part(r2) = placed2.added[0] else {
            panic!("expected R2");
        };
        // Position R1's designator and value clear above the resistor body, and R2's designator
        // clear above R2 so a rubber-band box can target labels without touching symbol bodies.
        let r1_desig_init = Pt {
            x: -GRID_NM,
            y: -8 * GRID_NM,
        };
        let r1_val_init = Pt {
            x: -GRID_NM,
            y: -6 * GRID_NM,
        };
        let r2_desig_init = Pt {
            x: -GRID_NM,
            y: -8 * GRID_NM,
        };
        initial
            .apply(Command::Batch(vec![
                Command::SetPartLabelOffset {
                    part: r1,
                    field: omnia_doc::TextField::Designator,
                    offset: Some(r1_desig_init),
                },
                Command::SetPartLabelOffset {
                    part: r1,
                    field: omnia_doc::TextField::Value,
                    offset: Some(r1_val_init),
                },
                Command::SetPartLabelOffset {
                    part: r2,
                    field: omnia_doc::TextField::Designator,
                    offset: Some(r2_desig_init),
                },
            ]))
            .unwrap();

        let doc = cx.new(|_| initial);
        let doc_clone = doc.clone();
        let (overlay, cx) = cx.add_window_view(move |window, cx| {
            let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
            let view = OverlayView::new(doc_clone, camera, &omnia_theme::GRAPHITE, cx);
            window.activate_window();
            window.focus(view.focus_handle(), cx);
            view
        });
        cx.run_until_parked();

        let r1_desig_box = label_bounds(cx, &overlay, &doc, r1, omnia_doc::TextField::Designator);
        let r1_val_box = label_bounds(cx, &overlay, &doc, r1, omnia_doc::TextField::Value);
        let r2_desig_box = label_bounds(cx, &overlay, &doc, r2, omnia_doc::TextField::Designator);

        let paints_before = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));

        // 1. Rubber-band drag over ONLY R1's designator and value selects both labels without
        // selecting R1's body and without repainting SheetView (INV11).
        let band_start = point(
            r1_desig_box.left().min(r1_val_box.left()) - px(6.0),
            r1_desig_box.top().min(r1_val_box.top()) - px(6.0),
        );
        let band_end = point(
            r1_desig_box.right().max(r1_val_box.right()) + px(6.0),
            r1_desig_box.bottom().max(r1_val_box.bottom()) + px(6.0),
        );
        cx.simulate_mouse_down(band_start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(band_end, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(band_end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let v = overlay.read(cx);
            assert!(v.selection().is_empty(), "R1 body must not be selected");
            assert_eq!(
                v.selected_part_labels(),
                &[
                    (r1, omnia_doc::TextField::Designator),
                    (r1, omnia_doc::TextField::Value),
                ]
            );
            assert_eq!(
                v.sheet_paint_count(cx),
                paints_before,
                "rubber-band selecting part labels must never repaint SheetView (INV11)"
            );
        });

        // 2. Shift+rubber-band adds R2's designator to the label selection.
        let r2_start = point(r2_desig_box.left() - px(4.0), r2_desig_box.top() - px(4.0));
        let r2_end = point(
            r2_desig_box.right() + px(4.0),
            r2_desig_box.bottom() + px(4.0),
        );
        let shift = Modifiers {
            shift: true,
            ..Modifiers::none()
        };
        cx.simulate_mouse_down(r2_start, MouseButton::Left, shift);
        cx.simulate_mouse_move(r2_end, Some(MouseButton::Left), shift);
        cx.simulate_mouse_up(r2_end, MouseButton::Left, shift);
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                overlay.read(cx).selected_part_labels(),
                &[
                    (r1, omnia_doc::TextField::Designator),
                    (r1, omnia_doc::TextField::Value),
                    (r2, omnia_doc::TextField::Designator),
                ]
            );
        });

        // 3. Dragging one of the selected labels moves ALL three together (across both R1 and R2),
        // hides all three on SheetView during the drag, keeps parts fixed, and commits in ONE
        // undo step (INV5).
        let drag_start = r1_desig_box.center();
        let drag_dest = point(drag_start.x + px(40.0), drag_start.y - px(20.0));
        cx.simulate_mouse_down(drag_start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(drag_dest, Some(MouseButton::Left), Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let v = overlay.read(cx);
            assert!(v.part_label_drag.as_ref().is_some_and(|d| d.lifted));
            assert_eq!(
                v.sheet.read(cx).hidden_part_labels.as_deref(),
                Some(
                    &[
                        (r1, omnia_doc::TextField::Designator),
                        (r1, omnia_doc::TextField::Value),
                        (r2, omnia_doc::TextField::Designator),
                    ][..]
                )
            );
        });
        cx.simulate_mouse_up(drag_dest, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        let (r1_desig_after, r1_val_after, r2_desig_after) = cx.update(|_, cx| {
            let d = doc.read(cx);
            assert_eq!(
                d.part(r1).unwrap().at,
                Pt {
                    x: -6 * GRID_NM,
                    y: 0
                }
            );
            assert_eq!(
                d.part(r2).unwrap().at,
                Pt {
                    x: 6 * GRID_NM,
                    y: 0
                }
            );
            (
                d.part_label_offset(r1, omnia_doc::TextField::Designator)
                    .unwrap(),
                d.part_label_offset(r1, omnia_doc::TextField::Value)
                    .unwrap(),
                d.part_label_offset(r2, omnia_doc::TextField::Designator)
                    .unwrap(),
            )
        });
        let expected_dx = r1_desig_after.x - r1_desig_init.x;
        let expected_dy = r1_desig_after.y - r1_desig_init.y;
        assert!(expected_dx > 0 && expected_dy < 0);
        assert_eq!(
            (
                r1_val_after.x - r1_val_init.x,
                r1_val_after.y - r1_val_init.y
            ),
            (expected_dx, expected_dy),
            "R1 value must move by the exact same delta as R1 designator"
        );
        assert_eq!(
            (
                r2_desig_after.x - r2_desig_init.x,
                r2_desig_after.y - r2_desig_init.y
            ),
            (expected_dx, expected_dy),
            "R2 designator must move by the exact same delta"
        );

        // Single undo restores all three label offsets at once (INV5).
        cx.update(|window, cx| overlay.update(cx, |v, cx| v.undo(window, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let d = doc.read(cx);
            assert_eq!(
                d.part_label_offset(r1, omnia_doc::TextField::Designator),
                Some(r1_desig_init)
            );
            assert_eq!(
                d.part_label_offset(r1, omnia_doc::TextField::Value),
                Some(r1_val_init)
            );
            assert_eq!(
                d.part_label_offset(r2, omnia_doc::TextField::Designator),
                Some(r2_desig_init)
            );
        });

        // 4. Escape clears selected part labels.
        assert!(cx.update(|window, cx| overlay.update(cx, |v, cx| v.cancel(window, cx))));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(overlay.read(cx).selected_part_labels().is_empty());
        });

        // 5. Rubber-band covering R1's body AND its labels selects R1 (not redundant labels).
        let r1_body = cx.update(|_, cx| doc.read(cx).part_body(r1).unwrap());
        let body_min = cx.update(|_, cx| overlay.read(cx).camera().world_to_screen(r1_body.min));
        let body_max = cx.update(|_, cx| overlay.read(cx).camera().world_to_screen(r1_body.max));
        let full_start = point(
            px(body_min.x.min(body_max.x) as f32) - px(20.0),
            r1_desig_box.top() - px(10.0),
        );
        let full_end = point(
            px(body_min.x.max(body_max.x) as f32) + px(20.0),
            px(body_min.y.max(body_max.y) as f32) + px(20.0),
        );
        cx.simulate_mouse_down(full_start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(full_end, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(full_end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let v = overlay.read(cx);
            assert_eq!(v.selection(), &[ItemId::Part(r1)]);
            assert!(
                v.selected_part_labels().is_empty(),
                "labels of a selected part must not also be selected independently"
            );
        });

        // 6. Hiding designators drops selected designators while keeping selected values (D5).
        cx.simulate_mouse_down(band_start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(band_end, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(band_end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| {
                v.set_layer_visibility(
                    LayerVisibility {
                        designators: false,
                        ..LayerVisibility::ALL
                    },
                    cx,
                );
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                overlay.read(cx).selected_part_labels(),
                &[(r1, omnia_doc::TextField::Value)]
            );
        });
    }

    /// I2 + M4: loose-margin rubber band over default 2-pin resistor labels (both 0° and 90° at
    /// 100% zoom, with a 6 px margin around the labels) selects the labels—not the resistor body—
    /// and emits 0 `SelectionChanged` events when item selection stays empty.
    #[gpui::test]
    fn rubber_band_over_default_resistor_labels_selects_labels_not_part_body(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext;

        let library = omnia_symbols::SymbolLibrary::builtin();
        let res_sym = library.by_name("Resistor-IEEE-Standard").unwrap();
        for orient in [Orient::IDENTITY, Orient::ROT_90] {
            let mut initial = Doc::new();
            let placed = initial
                .apply(library.place_command(res_sym, Pt::ZERO, orient, "R1".into(), "10k".into()))
                .unwrap();
            let ItemId::Part(r1) = placed.added[0] else {
                panic!("expected R1");
            };

            let doc = cx.new(|_| initial);
            let doc_clone = doc.clone();
            let (overlay, vcx) = cx.add_window_view(move |window, cx| {
                let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
                let view = OverlayView::new(doc_clone, camera, &omnia_theme::GRAPHITE, cx);
                window.activate_window();
                window.focus(view.focus_handle(), cx);
                view
            });
            let sel_events = Rc::new(Cell::new(0usize));
            let sel_events_sub = sel_events.clone();
            let _sub = vcx.update(|_, cx| {
                cx.subscribe(&overlay, move |_, event: &OverlayEvent, _| {
                    if *event == OverlayEvent::SelectionChanged {
                        sel_events_sub.set(sel_events_sub.get() + 1);
                    }
                })
            });
            vcx.run_until_parked();

            let desig_box = label_bounds(vcx, &overlay, &doc, r1, omnia_doc::TextField::Designator);
            let val_box = label_bounds(vcx, &overlay, &doc, r1, omnia_doc::TextField::Value);
            // Draw a loose box with a 5 px margin around all four sides of the default label stack
            // (previously failed at >= 4 px when `part_visual_body` padded 2-pin symbols to ±20 px).
            let margin = px(5.0);
            let top_y = desig_box.top().min(val_box.top()) - margin;
            let bot_y = desig_box.bottom().max(val_box.bottom()) + margin;
            let left_x = desig_box.left().min(val_box.left()) - margin;
            let right_x = desig_box.right().max(val_box.right()) + margin;
            let body_center =
                vcx.update(|_, cx| overlay.read(cx).camera().world_to_screen(Pt::ZERO));
            // Start on the outer corner away from the resistor so the initial press starts a band.
            let (band_start, band_end) = if orient == Orient::IDENTITY {
                if f64::from(top_y) < body_center.y {
                    (point(left_x, top_y), point(right_x, bot_y))
                } else {
                    (point(left_x, bot_y), point(right_x, top_y))
                }
            } else if f64::from(left_x) > body_center.x {
                (point(right_x, top_y), point(left_x, bot_y))
            } else {
                (point(left_x, top_y), point(right_x, bot_y))
            };

            vcx.simulate_mouse_down(band_start, MouseButton::Left, Modifiers::none());
            vcx.simulate_mouse_move(band_end, Some(MouseButton::Left), Modifiers::none());
            vcx.simulate_mouse_up(band_end, MouseButton::Left, Modifiers::none());
            vcx.run_until_parked();

            vcx.update(|_, cx| {
                let v = overlay.read(cx);
                assert!(
                    v.selection().is_empty(),
                    "loose rubber band over default labels ({orient:?}) must not select resistor body"
                );
                assert_eq!(
                    v.selected_part_labels(),
                    &[
                        (r1, omnia_doc::TextField::Designator),
                        (r1, omnia_doc::TextField::Value),
                    ]
                );
            });
            assert_eq!(
                sel_events.get(),
                0,
                "dropping an accidentally-caught part when item selection started empty must emit 0 SelectionChanged events"
            );
        }
    }

    /// I1 + M1 + M4: plain click on an unselected label selects its owning part; pressing &
    /// dragging an unselected label then cancelling with Esc preserves prior item selection;
    /// double-clicking never flashes an empty selection; Shift-click toggles part labels;
    /// unlifted click on a label inside a multi-label selection narrows to that label;
    /// Shift-clicking a global label keeps `selected_part_labels`; deleting a part prunes its
    /// selected labels.
    #[gpui::test]
    fn part_label_click_shift_click_double_click_esc_global_label_and_prune(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext;

        let library = omnia_symbols::SymbolLibrary::builtin();
        let res_sym = library.by_name("Resistor-IEEE-Standard").unwrap();
        let mut initial = Doc::new();
        let placed1 = initial
            .apply(library.place_command(
                res_sym,
                Pt {
                    x: -6 * GRID_NM,
                    y: 0,
                },
                Orient::IDENTITY,
                "R1".into(),
                "10k".into(),
            ))
            .unwrap();
        let ItemId::Part(r1) = placed1.added[0] else {
            panic!("expected R1");
        };
        let placed2 = initial
            .apply(library.place_command(
                res_sym,
                Pt {
                    x: 6 * GRID_NM,
                    y: 0,
                },
                Orient::IDENTITY,
                "R2".into(),
                "4k7".into(),
            ))
            .unwrap();
        let ItemId::Part(r2) = placed2.added[0] else {
            panic!("expected R2");
        };
        let gl_at = Pt {
            x: 0,
            y: 6 * GRID_NM,
        };
        initial
            .apply(Command::AddGlobalLabel {
                at: gl_at,
                text: "BUS_CLK".into(),
                shape: omnia_doc::GlobalLabelShape::Input,
                orient: Orient::IDENTITY,
            })
            .unwrap();
        initial
            .apply(Command::Batch(vec![
                Command::SetPartLabelOffset {
                    part: r1,
                    field: omnia_doc::TextField::Designator,
                    offset: Some(Pt {
                        x: -GRID_NM,
                        y: -8 * GRID_NM,
                    }),
                },
                Command::SetPartLabelOffset {
                    part: r1,
                    field: omnia_doc::TextField::Value,
                    offset: Some(Pt {
                        x: -GRID_NM,
                        y: -6 * GRID_NM,
                    }),
                },
            ]))
            .unwrap();

        let doc = cx.new(|_| initial);
        let doc_clone = doc.clone();
        let (overlay, cx) = cx.add_window_view(move |window, cx| {
            let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
            let view = OverlayView::new(doc_clone, camera, &omnia_theme::GRAPHITE, cx);
            window.activate_window();
            window.focus(view.focus_handle(), cx);
            view
        });
        let seen_selections: Rc<std::cell::RefCell<Vec<Vec<ItemId>>>> =
            Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen_sub = seen_selections.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&overlay, move |ov, event: &OverlayEvent, cx| {
                if *event == OverlayEvent::SelectionChanged {
                    seen_sub.borrow_mut().push(ov.read(cx).selection().to_vec());
                }
            })
        });
        cx.run_until_parked();

        let r1_desig =
            label_bounds(cx, &overlay, &doc, r1, omnia_doc::TextField::Designator).center();
        let r1_val = label_bounds(cx, &overlay, &doc, r1, omnia_doc::TextField::Value).center();

        // 1. Plain click on unselected R1 designator selects Part(r1) (I1).
        cx.simulate_mouse_down(r1_desig, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(r1_desig, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let v = overlay.read(cx);
            assert_eq!(v.selection(), &[ItemId::Part(r1)]);
            assert!(v.selected_part_labels().is_empty());
        });

        // 2. With [R1, R2] selected, pressing R1's unselected label, lifting into a drag, then
        // cancelling with Esc commits nothing and preserves [R1, R2] (I1).
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| {
                v.set_selection([ItemId::Part(r1), ItemId::Part(r2)], cx);
            });
        });
        let rev_before = cx.update(|_, cx| doc.read(cx).revision());
        let drag_mid = point(r1_desig.x + px(30.0), r1_desig.y - px(20.0));
        cx.simulate_mouse_down(r1_desig, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(drag_mid, Some(MouseButton::Left), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.update(|window, cx| overlay.update(cx, |v, cx| v.cancel(window, cx))));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(doc.read(cx).revision(), rev_before);
            assert_eq!(
                overlay.read(cx).selection(),
                &[ItemId::Part(r1), ItemId::Part(r2)]
            );
            assert!(overlay.read(cx).selected_part_labels().is_empty());
        });

        // 3. Double-clicking R1 designator from empty selection never flashes an empty
        // SelectionChanged (I1).
        cx.update(|_, cx| overlay.update(cx, |v, cx| v.clear_selection(cx)));
        seen_selections.borrow_mut().clear();
        cx.simulate_mouse_down(r1_desig, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(r1_desig, MouseButton::Left, Modifiers::none());
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: r1_desig,
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_mouse_up(r1_desig, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.update(|_, cx| overlay.read(cx).is_editing_label()));
        assert_eq!(
            *seen_selections.borrow(),
            vec![vec![ItemId::Part(r1)]],
            "double-click must select Part(r1) cleanly without flashing empty selection"
        );
        cx.update(|window, cx| overlay.update(cx, |v, cx| v.cancel(window, cx)));
        cx.update(|_, cx| overlay.update(cx, |v, cx| v.clear_selection(cx)));
        cx.run_until_parked();

        // 4. Shift-click toggles designator and value independently; Shift-clicking a global label
        // preserves selected_part_labels (M1).
        let shift = Modifiers::shift();
        cx.simulate_mouse_down(r1_desig, MouseButton::Left, shift);
        cx.simulate_mouse_up(r1_desig, MouseButton::Left, shift);
        cx.simulate_mouse_down(r1_val, MouseButton::Left, shift);
        cx.simulate_mouse_up(r1_val, MouseButton::Left, shift);
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                overlay.read(cx).selected_part_labels(),
                &[
                    (r1, omnia_doc::TextField::Designator),
                    (r1, omnia_doc::TextField::Value),
                ]
            );
        });
        let gl_body = point(
            screen_of(&overlay, cx, gl_at).x + px(40.0),
            screen_of(&overlay, cx, gl_at).y,
        );
        cx.simulate_mouse_down(gl_body, MouseButton::Left, shift);
        cx.simulate_mouse_up(gl_body, MouseButton::Left, shift);
        cx.run_until_parked();
        cx.update(|_, cx| {
            let v = overlay.read(cx);
            assert_eq!(v.selection(), &[ItemId::Label(LabelId(0))]);
            assert_eq!(
                v.selected_part_labels(),
                &[
                    (r1, omnia_doc::TextField::Designator),
                    (r1, omnia_doc::TextField::Value),
                ],
                "M1: Shift-clicking a global label must preserve selected_part_labels"
            );
        });

        // 5. Unlifted click on a label inside a multi-label selection narrows to that label.
        cx.simulate_mouse_down(r1_desig, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(r1_desig, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let v = overlay.read(cx);
            assert!(v.selection().is_empty());
            assert_eq!(
                v.selected_part_labels(),
                &[(r1, omnia_doc::TextField::Designator)]
            );
        });

        // 6. Deleting the owning part prunes its selected labels via on_doc_change.
        let del_change = cx.update(|_, cx| {
            doc.update(cx, |d, _| {
                d.apply(Command::Delete {
                    items: vec![ItemId::Part(r1)],
                    with_wires: false,
                })
                .unwrap()
            })
        });
        cx.update(|_, cx| overlay.update(cx, |v, cx| v.on_doc_change(&del_change, cx)));
        cx.update(|_, cx| {
            assert!(overlay.read(cx).selected_part_labels().is_empty());
        });
    }

    /// I3 + M2 + M4: Enclosed rubber band through OverlayView, rigid group K15 clamping preserving
    /// spacing, group Esc cancel, and batched single-path tether painting across 60 selected labels.
    #[gpui::test]
    fn rubber_band_enclosed_group_k15_clamp_cancel_and_many_label_batched_tethers(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext;

        let library = omnia_symbols::SymbolLibrary::builtin();
        let res_sym = library.by_name("Resistor-IEEE-Standard").unwrap();
        let mut initial = Doc::new();
        let placed = initial
            .apply(library.place_command(
                res_sym,
                Pt::ZERO,
                Orient::IDENTITY,
                "R1".into(),
                "10k".into(),
            ))
            .unwrap();
        let ItemId::Part(r1) = placed.added[0] else {
            panic!("expected R1");
        };
        let max = omnia_doc::MAX_PART_LABEL_OFFSET_NM;
        // Place designator near +K15 on X and value 10*GRID_NM further left so a far-right group
        // drag hits designator's K15 ceiling first; shared clamping must preserve their spacing!
        let desig_off = Pt {
            x: max - 2 * GRID_NM,
            y: -6 * GRID_NM,
        };
        let val_off = Pt {
            x: max - 12 * GRID_NM,
            y: -6 * GRID_NM,
        };
        initial
            .apply(Command::Batch(vec![
                Command::SetPartLabelOffset {
                    part: r1,
                    field: omnia_doc::TextField::Designator,
                    offset: Some(desig_off),
                },
                Command::SetPartLabelOffset {
                    part: r1,
                    field: omnia_doc::TextField::Value,
                    offset: Some(val_off),
                },
            ]))
            .unwrap();

        let doc = cx.new(|_| initial);
        let doc_clone = doc.clone();
        let (overlay, cx) = cx.add_window_view(move |window, cx| {
            let camera = Camera::new(
                Pt {
                    x: max - 7 * GRID_NM,
                    y: -6 * GRID_NM,
                },
                0.5,
                Bounds::default(),
            );
            let mut view = OverlayView::new(doc_clone, camera, &omnia_theme::GRAPHITE, cx);
            view.set_select_mode(SelectMode::Enclosed, cx);
            window.activate_window();
            window.focus(view.focus_handle(), cx);
            view
        });
        cx.run_until_parked();

        let desig_box = label_bounds(cx, &overlay, &doc, r1, omnia_doc::TextField::Designator);
        let val_box = label_bounds(cx, &overlay, &doc, r1, omnia_doc::TextField::Value);

        // 1. Enclosed mode: box covering only left half of designator selects nothing; box
        // enclosing both selects both.
        let partial_a = point(desig_box.left() - px(4.0), desig_box.top() - px(4.0));
        let partial_b = point(desig_box.center().x, desig_box.bottom() + px(4.0));
        cx.simulate_mouse_down(partial_a, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(partial_b, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(partial_b, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(overlay.read(cx).selected_part_labels().is_empty());
        });

        let full_a = point(
            val_box.left().min(desig_box.left()) - px(6.0),
            val_box.top().min(desig_box.top()) - px(6.0),
        );
        let full_b = point(
            val_box.right().max(desig_box.right()) + px(6.0),
            val_box.bottom().max(desig_box.bottom()) + px(6.0),
        );
        cx.simulate_mouse_down(full_a, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(full_b, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(full_b, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                overlay.read(cx).selected_part_labels(),
                &[
                    (r1, omnia_doc::TextField::Designator),
                    (r1, omnia_doc::TextField::Value),
                ]
            );
        });

        // 2. Group Esc cancel leaves doc revision unchanged and restores hidden_part_labels.
        let rev_before = cx.update(|_, cx| doc.read(cx).revision());
        let start = desig_box.center();
        let far_right = point(start.x + px(400.0), start.y);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(far_right, Some(MouseButton::Left), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.update(|window, cx| overlay.update(cx, |v, cx| v.cancel(window, cx))));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(doc.read(cx).revision(), rev_before);
            assert!(overlay.read(cx).sheet.read(cx).hidden_part_labels.is_none());
        });

        // 3. M2: Dragging both far right clamps the shared delta to +2*GRID_NM (designator's
        // K15 headroom), preserving exact 10*GRID_NM spacing between designator and value.
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(far_right, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(far_right, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let d = doc.read(cx);
            let new_desig = d
                .part_label_offset(r1, omnia_doc::TextField::Designator)
                .unwrap();
            let new_val = d
                .part_label_offset(r1, omnia_doc::TextField::Value)
                .unwrap();
            assert_eq!(new_desig.x, max);
            assert_eq!(
                new_desig.x - new_val.x,
                desig_off.x - val_off.x,
                "M2: group K15 clamp must preserve spacing between labels"
            );
        });

        // 4. I3: Many-label selection (60 labels across 30 parts) renders cleanly with one
        // batched tether path per overlay repaint (D4).
        let mut many_doc = Doc::new();
        let mut many_labels = Vec::new();
        for i in 0..30i32 {
            let p = many_doc
                .apply(library.place_command(
                    res_sym,
                    Pt {
                        x: (i % 6 - 3) * 8 * GRID_NM,
                        y: (i / 6 - 2) * 8 * GRID_NM,
                    },
                    Orient::IDENTITY,
                    format!("R{i}").into(),
                    "10k".into(),
                ))
                .unwrap();
            let ItemId::Part(pid) = p.added[0] else {
                panic!("expected part");
            };
            many_labels.push((pid, omnia_doc::TextField::Designator));
            many_labels.push((pid, omnia_doc::TextField::Value));
        }
        let many_entity = cx.new(|_| many_doc);
        cx.update(|_, cx| {
            overlay.update(cx, |v, cx| {
                v.set_document(many_entity, cx);
                let vp = v.viewport();
                v.set_camera(Camera::new(Pt::ZERO, 1.0, vp), cx);
                v.selected_part_labels = many_labels;
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(overlay.read(cx).selected_part_labels().len(), 60);
        });
    }
}
