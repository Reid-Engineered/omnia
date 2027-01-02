//! `SheetView`: paper, grid, and document content (T1.4, T2.5).
//!
//! The element implements [`Element`] directly (G8) and groups primitives into paint layers
//! (G5). Grid dots are plain square quads of
//! whole device pixels (D4, G3), placed with [`crate::snap_px`] so they never move by a
//! fraction of a pixel and never vary in size (D5).
//!
//! Grid density (K10): every `2^k`-th grid point is shown, with `k` chosen so the on-screen
//! pitch stays in [20, 40) logical px. Above 200% zoom `k` is negative and the dots sit on
//! the binary subdivisions of the grid (`k = -1` is the K2 pin lattice); `2,540,000 nm` is
//! `2^5 × 79,375`, so every level down to `k = -5`, which K4's 3200% needs, is a whole number
//! of nm. Levels are nested: zooming only adds or removes dots, it never moves one. While
//! the pitch is in the top quarter of the range, [35, 40), the dots of the next finer level
//! (the ones that drop when zooming out past 40 px) are drawn too, their alpha rising from
//! 0 at 35 px to full at 40 px, so the switch between levels is continuous.
//!
//! The grid walks the lattice directly. Document paint reuses its query and paint buffers
//! and uses prebuilt raster keys and SVG bytes (B10, INV7).

pub(crate) mod global_label;
mod instruments;
pub(crate) mod lod;
pub(crate) mod symbols;
pub(crate) mod text;
pub(crate) mod wires;

use std::{cell::RefCell, rc::Rc, sync::Arc};

pub use text::PreparedTextCache;

use crate::LayerVisibility;
use crate::camera::Camera;
use crate::snap_px::{centered_square, stroke_device_px};
use gpui::{
    App, Bounds, ContentMask, Element, ElementId, Entity, GlobalElementId, Hsla,
    InspectorElementId, LayoutId, PaintQuad, Pixels, Style, Window, fill, relative,
};
use omnia_doc::{Doc, GRID_NM, ItemId, Pt, Rect, SHEET_LIMIT_NM};
use omnia_theme::Theme;

/// K10: the on-screen grid pitch stays at or above this many logical px.
pub const MIN_PITCH: f64 = 20.0;
/// K10: the on-screen grid pitch stays below this many logical px.
pub const MAX_PITCH: f64 = 40.0;
/// K10: the next finer level fades in over the top quarter of the pitch range.
pub const FADE_START: f64 = MAX_PITCH - (MAX_PITCH - MIN_PITCH) / 4.0;
/// K6: grid dot size in logical px; at least one device pixel.
pub const GRID_DOT_PX: f64 = 1.2;
/// Finest grid level: `GRID_NM / 32`, reached at K4's 3200%.
pub const MIN_LEVEL: i32 = -5;
/// Coarsest grid level: `GRID_NM × 32`, reached at K4's 5%.
pub const MAX_LEVEL: i32 = 5;

const _: () = assert!(GRID_NM % (1 << -MIN_LEVEL) == 0);
const _: () = assert!((GRID_NM as i64) << MAX_LEVEL <= i32::MAX as i64);

/// The grid level shown at one camera scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridLevel {
    /// `k`: every `2^k`-th grid point is shown (negative: grid subdivisions).
    pub level: i32,
    /// World distance between shown dots, `GRID_NM × 2^k`.
    pub step_nm: i32,
    /// On-screen distance between shown dots, in logical px.
    pub pitch: f64,
    /// Alpha factor in [0, 1] for the dots of the next finer level, which are drawn only
    /// when this is above zero. It reaches 1 only by f32 rounding just below 40 px.
    pub fade: f32,
}

/// K10 level selection for a camera scale in logical px per nm.
pub fn grid_level(scale: f64) -> GridLevel {
    assert!(scale.is_finite() && scale > 0.0);
    let mut level = 0;
    let mut pitch = f64::from(GRID_NM) * scale;
    // Doubling and halving are exact in f64, so `pitch == step_nm × scale` to the last bit.
    while pitch < MIN_PITCH && level < MAX_LEVEL {
        pitch *= 2.0;
        level += 1;
    }
    while pitch >= MAX_PITCH && level > MIN_LEVEL {
        pitch /= 2.0;
        level -= 1;
    }
    let step_nm = if level >= 0 {
        GRID_NM << level
    } else {
        GRID_NM >> -level
    };
    let fade = if level > MIN_LEVEL && pitch > FADE_START {
        ((pitch - FADE_START) / (MAX_PITCH - FADE_START)) as f32
    } else {
        0.0
    };
    GridLevel {
        level,
        step_nm,
        pitch,
        fade,
    }
}

/// Converts an `omnia-theme` token into GPUI's colour type.
fn gpui_color(c: omnia_theme::Rgba) -> Hsla {
    gpui::Rgba {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
    .into()
}

/// Keeps the live document and the renderer's persistent resources together. Create once
/// per sheet and clone when building a new element. The owning view controls invalidation.
#[derive(Clone, Debug)]
pub struct SheetDocument {
    doc: Entity<Doc>,
    cache: Rc<DocumentCache>,
}

impl SheetDocument {
    pub fn new(doc: Entity<Doc>) -> Self {
        Self {
            doc,
            cache: Rc::new(DocumentCache::default()),
        }
    }

    /// Creates a [`SheetDocument`] seeded with a background-prepared [`PreparedTextCache`]
    /// so the first paint of a freshly loaded sheet does not recompute label placements on the
    /// UI thread (`UB10`, `B5`, `D8`).
    ///
    /// Verifies that `prepared` matches `doc`'s lineage and revision; if it does not match
    /// (asserted in debug builds), falls back to a fresh cache rather than serving stale layout.
    pub fn with_prepared_text(doc: Entity<Doc>, prepared: PreparedTextCache, cx: &App) -> Self {
        let matches = prepared.0.is_synced_for(doc.read(cx));
        debug_assert!(
            matches,
            "PreparedTextCache lineage/revision must match the mounted Doc"
        );
        let cache = if matches {
            DocumentCache::with_text_cache(prepared.0)
        } else {
            DocumentCache::default()
        };
        Self {
            doc,
            cache: Rc::new(cache),
        }
    }

    pub(crate) fn doc(&self) -> &Entity<Doc> {
        &self.doc
    }

    pub(crate) fn is_text_synced(&self, cx: &App) -> bool {
        self.cache.text.borrow().is_synced_for(self.doc.read(cx))
    }

    #[cfg(test)]
    pub(crate) fn text_placement_runs(&self) -> u64 {
        self.cache.text.borrow().placement_runs()
    }

    /// Shared symbol sprite masks for overlay ghosts (T5.3, zero duplicate atlas buffers).
    pub(crate) fn masks(&self) -> &symbols::Masks {
        &self.cache.masks
    }

    /// Shared shaped-text cache for overlay label previews (W3.6, zero duplicate shaping/allocs).
    pub(crate) fn text_cache(&self) -> &RefCell<text::TextCache> {
        &self.cache.text
    }

    /// The hops drawn in the last sheet paint, so overlay highlights bridge identically (WK11).
    pub(crate) fn drawn_hops(&self) -> &RefCell<wires::HopIndex> {
        &self.cache.drawn_hops
    }
}

/// Zero-allocation membership test against a canonically sorted slice of hidden items (T5.3, B10).
#[inline]
pub(super) fn is_hidden(hidden: &[ItemId], item: ItemId) -> bool {
    if hidden.is_empty() {
        return false;
    }
    let key = crate::selection::item_sort_key(item);
    hidden
        .binary_search_by_key(&key, |&id| crate::selection::item_sort_key(id))
        .is_ok()
}

/// Returns `true` when `items` is sorted in canonical [`crate::selection::item_sort_key`] order.
pub(crate) fn is_canonically_sorted(items: &[ItemId]) -> bool {
    items
        .windows(2)
        .all(|w| crate::selection::item_sort_key(w[0]) <= crate::selection::item_sort_key(w[1]))
}

/// Zero-allocation check whether any hidden item (wire endpoint or part pin) touches `at`
/// (T5.3, D7, B10). Lets `DocumentCache::draw` skip scanning all visible items for junctions
/// untouched by the current drag selection.
fn hidden_touches_point(doc: &Doc, hidden: &[ItemId], at: Pt) -> bool {
    for &item in hidden {
        match item {
            ItemId::Wire(id) => {
                if let Some(wire) = doc.wire(id)
                    && (wire.a == at || wire.b == at)
                {
                    return true;
                }
            }
            ItemId::Part(id) => {
                if let Some(pins) = doc.pins(id)
                    && pins.contains(&at)
                {
                    return true;
                }
            }
            ItemId::Label(_) => {}
        }
    }
    false
}

/// Zero-allocation check that at least 3 visible ends (wire endpoints + part pins, INV3) still
/// meet at `at` after hiding dragged items (T5.3, D7, B10).
fn visible_junction(doc: &Doc, visible_parts: &[ItemId], visible_wires: &[ItemId], at: Pt) -> bool {
    let mut ends = 0usize;
    for &item in visible_wires {
        if let ItemId::Wire(id) = item
            && let Some(wire) = doc.wire(id)
        {
            if wire.a == at {
                ends += 1;
            }
            if wire.b == at {
                ends += 1;
            }
            if ends >= 3 {
                return true;
            }
        }
    }
    for &item in visible_parts {
        if let ItemId::Part(id) = item
            && let Some(pins) = doc.pins(id)
        {
            for &pin in pins {
                if pin == at {
                    ends += 1;
                    if ends >= 3 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

#[derive(Debug)]
struct DocumentCache {
    masks: Arc<symbols::Masks>,
    text: RefCell<text::TextCache>,
    scratch: RefCell<Scratch>,
    probe_query: RefCell<Vec<ItemId>>,
    /// WK11: the hops drawn in the last paint, for the overlay's highlights.
    drawn_hops: RefCell<wires::HopIndex>,
}

impl DocumentCache {
    fn with_text_cache(text: text::TextCache) -> Self {
        Self {
            masks: symbols::Masks::shared(),
            text: RefCell::new(text),
            scratch: RefCell::default(),
            probe_query: RefCell::default(),
            drawn_hops: RefCell::default(),
        }
    }
}

impl Default for DocumentCache {
    fn default() -> Self {
        Self::with_text_cache(text::TextCache::new())
    }
}

#[derive(Debug, Default)]
struct Scratch {
    items: Vec<ItemId>,
    parts_end: usize,
    wires_end: usize,
    segments: wires::MergedSegments,
    junctions: Vec<Pt>,
    hops: wires::Hops,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layer {
    WiresAndBoxes,
    SymbolsAndDots,
}

#[derive(Clone, Copy, Debug, Default)]
struct DrawPrefs {
    always_draw_sprites: bool,
    wire_hops: bool,
}

enum Mark<'a> {
    Quad(Bounds<Pixels>),
    Sprite(symbols::Shape<'a>),
}

/// Lets a caller attribute paint work separately from GPUI work (B10, Q5).
pub trait SheetPaintScope {
    fn omnia(&self, paint: impl FnOnce()) {
        paint();
    }

    fn gpui(&self, paint: impl FnOnce()) {
        paint();
    }
}

impl SheetPaintScope for () {}

fn paint_mark(
    window: &mut Window,
    cx: &App,
    mark: Mark<'_>,
    sf: f32,
    ink: Hsla,
    scope: &impl SheetPaintScope,
) {
    match mark {
        Mark::Quad(bounds) => {
            let quad = fill(bounds, ink);
            scope.gpui(|| window.paint_quad(quad));
        }
        Mark::Sprite(shape) => {
            let (bounds, transform) = shape.sprite(sf);
            let key = shape.mask.key.clone();
            scope.gpui(|| {
                if let Err(error) =
                    window.paint_svg(bounds, key, Some(&shape.mask.svg), transform, ink, cx)
                {
                    eprintln!("sheet mask: {error}");
                }
            });
        }
    }
}

type EmitMarks<'sprite, 'emit> = dyn FnMut(&mut dyn FnMut(Mark<'sprite>)) + 'emit;

impl DocumentCache {
    fn draw<'a>(
        &'a self,
        doc: &Doc,
        camera: &Camera,
        sf: f32,
        prefs: DrawPrefs,
        hidden: &[ItemId],
        mut layer: impl FnMut(Layer, &mut EmitMarks<'a, '_>),
    ) {
        let masks = &self.masks;
        let mut scratch = self.scratch.borrow_mut();
        let Scratch {
            items,
            parts_end,
            wires_end,
            segments,
            junctions,
            hops,
        } = &mut *scratch;
        let use_lod_boxes = lod::use_symbol_boxes_for_doc(doc, prefs.always_draw_sprites);
        let diameter = lod::junction_diameter(camera);
        let wire_width = wires::width(camera, sf);
        // Include ink whose centreline is just outside the viewport, including the one-device
        // pixel floor and the separately culled junction dots.
        // WK11: a hop bulges up to its radius beside the wire, so with hops on, wires that cross
        // just outside the view still draw their bridge into it.
        let hop_margin_px = if prefs.wire_hops {
            f64::from(wires::HOP_RADIUS_NM) * camera.scale() * f64::from(sf)
        } else {
            0.0
        };
        let margin_px = f64::from(wire_width)
            .max(diameter.unwrap_or(0.0) * f64::from(sf))
            .max(hop_margin_px);
        let margin_nm = (margin_px / (f64::from(sf) * camera.scale())).ceil() as i32;
        let view = camera.visible();
        let area = Rect {
            min: Pt {
                x: view.min.x.saturating_sub(margin_nm).max(-SHEET_LIMIT_NM),
                y: view.min.y.saturating_sub(margin_nm).max(-SHEET_LIMIT_NM),
            },
            max: Pt {
                x: view.max.x.saturating_add(margin_nm).min(SHEET_LIMIT_NM),
                y: view.max.y.saturating_add(margin_nm).min(SHEET_LIMIT_NM),
            },
        };
        doc.query(area, items);
        if !hidden.is_empty() {
            items.retain(|&id| !is_hidden(hidden, id));
        }
        items.sort_unstable_by_key(|id| match *id {
            ItemId::Part(id) => (0, id.0),
            ItemId::Wire(id) => (1, id.0),
            ItemId::Label(id) => (2, id.0),
        });
        *parts_end = items.partition_point(|id| matches!(id, ItemId::Part(_)));
        *wires_end = items.partition_point(|id| !matches!(id, ItemId::Label(_)));
        let (parts_end, wires_end) = (*parts_end, *wires_end);
        let part_shapes = || {
            items[..parts_end].iter().filter_map(|id| match *id {
                ItemId::Part(id) => {
                    let part = doc.part(id)?;
                    let class = self.masks.symbol_def(part.symbol)?.class;
                    if class == omnia_symbols::SymbolClass::PowerRail
                        && !part.value.is_empty()
                        && text::part_labels_visible(camera)
                    {
                        return None;
                    }
                    if class == omnia_symbols::SymbolClass::Instrument && diameter.is_some() {
                        return None;
                    }
                    self.masks.symbol(part, camera, sf)
                }
                _ => None,
            })
        };
        let wire_segments = || {
            items[parts_end..wires_end]
                .iter()
                .filter_map(|id| match *id {
                    ItemId::Wire(id) => doc.wire(id).copied().map(wires::Segment::from),
                    _ => None,
                })
        };

        // K9/WK11: the smallest hop a frame may draw. Below the wire-run floor a bump would be
        // sub-pixel; when even a full-radius hop is below it, no hop can be drawn, so the
        // crossing sweep is skipped and wires draw exactly as with hops off (B3-B5, B9, B10).
        let min_radius_nm = (lod::MIN_WIRE_RUN_PX / 2.0 / camera.scale()).ceil();
        let min_radius_nm = if min_radius_nm >= f64::from(i32::MAX) {
            i32::MAX
        } else {
            min_radius_nm as i32
        };
        let draw_hops = prefs.wire_hops && min_radius_nm <= wires::HOP_RADIUS_NM;
        let mut drawn_hops = self.drawn_hops.borrow_mut();
        drawn_hops.clear();
        // WD13: every wire end in view is a connection; crossings there are junctions.
        let wire_ends = || {
            items[parts_end..wires_end]
                .iter()
                .filter_map(|id| match *id {
                    ItemId::Wire(id) => doc.wire(id).copied(),
                    _ => None,
                })
                .flat_map(|wire| [wire.a, wire.b])
        };

        layer(Layer::WiresAndBoxes, &mut |sink| {
            if draw_hops {
                if diameter.is_some() {
                    hops.layout(wire_segments(), wire_ends());
                } else {
                    let visible = segments.visible(wire_segments());
                    hops.layout(
                        visible
                            .iter()
                            .copied()
                            .filter(|segment| lod::wire_run(segment.length_px(camera))),
                        wire_ends(),
                    );
                }
                hops.visit(min_radius_nm, |mark| match mark {
                    wires::HopMark::Segment(segment) => {
                        sink(Mark::Quad(segment.bounds(camera, sf, wire_width)));
                    }
                    wires::HopMark::Hop {
                        at,
                        radius: radius_nm,
                    } => {
                        drawn_hops.push(wires::DrawnHop {
                            x: at.x,
                            y: at.y,
                            radius: radius_nm,
                        });
                        let center = camera.world_to_screen(at);
                        let diameter = f64::from(radius_nm) * 2.0 * camera.scale();
                        sink(Mark::Sprite(masks.hop(center.x, center.y, diameter, sf)));
                    }
                });
                drawn_hops.finish();
            } else {
                let mut draw = |segment: wires::Segment| {
                    sink(Mark::Quad(segment.bounds(camera, sf, wire_width)));
                };
                if diameter.is_some() {
                    wire_segments().for_each(&mut draw);
                } else {
                    segments
                        .visible(wire_segments())
                        .iter()
                        .copied()
                        .filter(|segment| lod::wire_run(segment.length_px(camera)))
                        .for_each(draw);
                }
            }
            for shape in part_shapes().filter(|s| use_lod_boxes && lod::symbol_box(s.logical_side))
            {
                let side = stroke_device_px(shape.logical_side, sf);
                let scale = f64::from(sf);
                sink(Mark::Quad(centered_square(
                    gpui::point(shape.x / scale, shape.y / scale),
                    side,
                    sf,
                )));
            }
        });

        layer(Layer::SymbolsAndDots, &mut |sink| {
            for shape in
                part_shapes().filter(|s| !use_lod_boxes || !lod::symbol_box(s.logical_side))
            {
                sink(Mark::Sprite(shape));
            }
            if let Some(diameter) = diameter {
                doc.junctions(area, junctions);
                if !hidden.is_empty() {
                    let visible_parts = &items[..parts_end];
                    let visible_wires = &items[parts_end..wires_end];
                    junctions.retain(|&p| {
                        !hidden_touches_point(doc, hidden, p)
                            || visible_junction(doc, visible_parts, visible_wires, p)
                    });
                }
                junctions.sort_unstable_by_key(|p| (p.x, p.y));
                let side = stroke_device_px(diameter, sf);
                for &p in junctions.iter() {
                    let center = camera.world_to_screen(p);
                    if side < 3 {
                        sink(Mark::Quad(centered_square(center, side, sf)));
                    } else {
                        sink(Mark::Sprite(
                            self.masks.dot(center.x, center.y, diameter, sf),
                        ));
                    }
                }
            }
        });
    }
}

/// The sheet element. Document-backed instances share resources across frames.
#[derive(Clone, Debug)]
pub struct SheetView {
    camera: Camera,
    theme: &'static Theme,
    document: Option<SheetDocument>,
    /// T5.3: canonically sorted items currently hidden during an active drag (D7, B10).
    hidden: Option<Rc<[ItemId]>>,
    /// Canonically sorted part designator or value labels hidden on the sheet while dragged in
    /// the overlay.
    hidden_part_labels: Option<Rc<[(omnia_doc::PartId, omnia_doc::TextField)]>>,
    /// W3.6 / K9: count of hidden follow labels that will compete in the overlay under the shared
    /// 700-label per-frame cap so high-priority follow labels can displace lower-priority sheet
    /// labels without repainting `SheetView` during pointer motion (`INV11`).
    reserved_follow_labels: usize,
    /// K9 user preference: draw full symbol sprites even when small on 500+ part sheets.
    always_draw_sprites: bool,
    /// WK11 user preference: visual wire hops at crossings (off by default).
    wire_hops: bool,
    /// D5 / T8.2 render-only layer flags (grid and the four label kinds).
    layers: LayerVisibility,
}

impl SheetView {
    /// The camera's viewport is replaced by the element's bounds at paint time.
    pub fn new(camera: Camera, theme: &'static Theme) -> Self {
        Self {
            camera,
            theme,
            document: None,
            hidden: None,
            hidden_part_labels: None,
            reserved_follow_labels: 0,
            always_draw_sprites: false,
            wire_hops: false,
            layers: LayerVisibility::ALL,
        }
    }

    /// Builds a sheet element backed by the live document.
    pub fn with_document(camera: Camera, theme: &'static Theme, document: SheetDocument) -> Self {
        Self {
            camera,
            theme,
            document: Some(document),
            hidden: None,
            hidden_part_labels: None,
            reserved_follow_labels: 0,
            always_draw_sprites: false,
            wire_hops: false,
            layers: LayerVisibility::ALL,
        }
    }

    /// Sets whether K9 far-zoom LOD box replacement should be bypassed to always draw sprites.
    pub fn with_always_draw_sprites(mut self, always: bool) -> Self {
        self.always_draw_sprites = always;
        self
    }

    /// Enables or disables visual wire hops at crossings (`WK11`, off by default).
    pub fn with_wire_hops(mut self, hops: bool) -> Self {
        self.wire_hops = hops;
        self
    }

    /// Sets the render-only layer flags (canvas-plan D5, T8.2; every flag on by default).
    pub fn with_layer_visibility(mut self, layers: LayerVisibility) -> Self {
        self.layers = layers;
        self
    }

    /// Hides canonically sorted `hidden` items while they are rendered as overlay ghosts (T5.3, D7).
    pub(crate) fn with_hidden(mut self, hidden: Option<Rc<[ItemId]>>) -> Self {
        debug_assert!(
            hidden.as_deref().is_none_or(is_canonically_sorted),
            "SheetView::with_hidden requires canonically sorted items"
        );
        self.hidden = hidden;
        self
    }

    /// Hides canonically sorted part designator or value labels while dragged independently in
    /// the overlay.
    pub(crate) fn with_hidden_part_labels(
        mut self,
        hidden: Option<Rc<[(omnia_doc::PartId, omnia_doc::TextField)]>>,
    ) -> Self {
        debug_assert!(
            hidden.as_deref().is_none_or(|items| {
                items.windows(2).all(|w| {
                    text::part_label_sort_key(w[0].0, w[0].1)
                        < text::part_label_sort_key(w[1].0, w[1].1)
                })
            }),
            "SheetView::with_hidden_part_labels requires canonically sorted labels"
        );
        self.hidden_part_labels = hidden;
        self
    }

    /// Reserves up to `count` lowest-priority K9 label slots for follow labels painted by the
    /// overlay (`W3.6`, `K9`, `INV11`).
    pub(crate) fn with_reserved_follow_labels(mut self, count: usize) -> Self {
        self.reserved_follow_labels = count;
        self
    }

    pub fn camera(&self) -> &Camera {
        &self.camera
    }

    /// Paints the same sheet as the element, with accounting scopes around canvas and GPUI work.
    pub fn paint_with_scope(
        &self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &App,
        scope: &impl SheetPaintScope,
    ) {
        let scale_factor = window.scale_factor();
        scope.gpui(|| {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                window.paint_layer(|window| {
                    scope.omnia(|| {
                        self.draw_background(bounds, scale_factor, |bounds, color, dot| {
                            let mark = if let (Some(document), Some(side)) = (&self.document, dot)
                                && side >= 3
                            {
                                let center = bounds.center();
                                let diameter = f64::from(side) / f64::from(scale_factor);
                                Mark::Sprite(document.cache.masks.dot(
                                    f64::from(center.x),
                                    f64::from(center.y),
                                    diameter,
                                    scale_factor,
                                ))
                            } else {
                                Mark::Quad(bounds)
                            };
                            paint_mark(window, cx, mark, scale_factor, color, scope);
                        });
                    });
                });
                if let Some(document) = &self.document {
                    scope.omnia(|| {
                        let mut camera = self.camera.clone();
                        camera.set_viewport(bounds);
                        let doc = document.doc.read(cx);
                        let ink = gpui_color(self.theme.stage_ink);
                        let ink_secondary = gpui_color(self.theme.stage_ink_secondary);
                        let hidden = self.hidden.as_deref().unwrap_or(&[]);
                        document.cache.draw(
                            doc,
                            &camera,
                            scale_factor,
                            DrawPrefs {
                                always_draw_sprites: self.always_draw_sprites,
                                wire_hops: self.wire_hops,
                            },
                            hidden,
                            |_, emit| {
                                scope.gpui(|| {
                                    window.paint_layer(|window| {
                                        scope.omnia(|| {
                                            emit(&mut |mark| {
                                                paint_mark(
                                                    window,
                                                    cx,
                                                    mark,
                                                    scale_factor,
                                                    ink,
                                                    scope,
                                                );
                                            });
                                        });
                                    });
                                });
                            },
                        );
                        let scratch = document.cache.scratch.borrow();
                        scope.gpui(|| {
                            window.paint_layer(|window| {
                                scope.omnia(|| {
                                    instruments::paint(
                                        &instruments::Frame {
                                            doc,
                                            parts: &scratch.items[..scratch.parts_end],
                                            hidden,
                                            camera: &camera,
                                            theme: self.theme,
                                            masks: &document.cache.masks,
                                        },
                                        &mut document.cache.probe_query.borrow_mut(),
                                        window,
                                        cx,
                                        scope,
                                    );
                                });
                            });
                        });
                        let text_frame = text::TextFrame {
                            doc,
                            parts: &scratch.items[..scratch.parts_end],
                            labels: &scratch.items[scratch.wires_end..],
                            hidden,
                            hidden_part_labels: self.hidden_part_labels.as_deref().unwrap_or(&[]),
                            reserved_follow_labels: self.reserved_follow_labels,
                            layers: self.layers,
                            camera: &camera,
                            viewport: bounds,
                            scale_factor,
                            ink,
                            ink_secondary,
                            theme: self.theme,
                        };
                        document.cache.text.borrow_mut().paint_with_flags(
                            &text_frame,
                            Some((&document.cache.masks, cx)),
                            window,
                            scope,
                        );
                    });
                }
            });
        });
    }

    /// The background paint body, with the GPUI call left to `sink`, so benches and tests can
    /// separate our allocations from GPUI's (Q5). [`Element::paint`] passes
    /// `Window::paint_quad`. Emits the paper first, then one quad per visible dot.
    pub fn paint_quads(
        &self,
        bounds: Bounds<Pixels>,
        scale_factor: f32,
        mut sink: impl FnMut(PaintQuad),
    ) {
        self.draw_background(bounds, scale_factor, |bounds, color, _| {
            sink(fill(bounds, color));
        });
    }

    fn draw_background(
        &self,
        bounds: Bounds<Pixels>,
        scale_factor: f32,
        mut sink: impl FnMut(Bounds<Pixels>, Hsla, Option<u32>),
    ) {
        assert!(scale_factor.is_finite() && scale_factor > 0.0);
        sink(bounds, gpui_color(self.theme.stage_paper), None);

        // D5 / T8.2: grid off skips the dots; the paper above stays.
        if !self.layers.grid {
            return;
        }
        let mut camera = self.camera.clone();
        camera.set_viewport(bounds);
        if self.document.is_some()
            && lod::junction_diameter(&camera).is_none()
            && f64::from(GRID_NM) * camera.scale() < MIN_PITCH
        {
            return;
        }
        let level = grid_level(camera.scale());
        let side = stroke_device_px(GRID_DOT_PX, scale_factor);
        let grid = gpui_color(self.theme.stage_grid);
        let area = camera.visible();
        if level.fade > 0.0 {
            // The finer level, with the dots that are not on the shown level faded.
            let faded = grid.opacity(level.fade);
            for_each_dot(&camera, area, level.step_nm / 2, |i, j, p| {
                let color = if i % 2 == 0 && j % 2 == 0 {
                    grid
                } else {
                    faded
                };
                sink(centered_square(p, side, scale_factor), color, Some(side));
            });
        } else {
            for_each_dot(&camera, area, level.step_nm, |_, _, p| {
                sink(centered_square(p, side, scale_factor), grid, Some(side));
            });
        }
    }
}

/// Calls `f(i, j, screen)` for every lattice point `(i × step, j × step)` inside `area`.
fn for_each_dot(
    camera: &Camera,
    area: Rect,
    step: i32,
    mut f: impl FnMut(i64, i64, gpui::Point<f64>),
) {
    let step = i64::from(step);
    let range = |min: i32, max: i32| {
        let first =
            i64::from(min).div_euclid(step) + i64::from(i64::from(min).rem_euclid(step) != 0);
        let last = i64::from(max).div_euclid(step);
        first..=last
    };
    let columns = range(area.min.x, area.max.x);
    for j in range(area.min.y, area.max.y) {
        for i in columns.clone() {
            // In range: `area` is clipped to K1 and the products lie inside it.
            let p = Pt {
                x: (i * step) as i32,
                y: (j * step) as i32,
            };
            f(i, j, camera.world_to_screen(p));
        }
    }
}

impl Element for SheetView {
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
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.paint_with_scope(bounds, window, cx, &());
    }
}

#[cfg(test)]
pub(crate) fn replace_alloc_counter(value: Option<usize>) -> Option<usize> {
    tests::ALLOCS.replace(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::{BASE_SCALE, MAX_ZOOM, MIN_ZOOM};
    use gpui::{Background, point, px, size};
    use omnia_doc::{Command, Orient, Part, Wire};
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    struct Counting;

    thread_local! {
        pub(super) static ALLOCS: Cell<Option<usize>> = const { Cell::new(None) };
    }

    fn count_allocation() {
        let _ = ALLOCS.try_with(|counter| {
            if let Some(value) = counter.get() {
                counter.set(Some(value + 1));
            }
        });
    }

    // SAFETY: the counter changes no allocator inputs or results.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            count_allocation();
            // SAFETY: the caller's contract is forwarded to System.
            unsafe { System.alloc(layout) }
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            count_allocation();
            // SAFETY: the caller's contract is forwarded to System.
            unsafe { System.alloc_zeroed(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: the caller's contract is forwarded to System.
            unsafe { System.dealloc(ptr, layout) }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            count_allocation();
            // SAFETY: the caller's contract is forwarded to System.
            unsafe { System.realloc(ptr, layout, size) }
        }
    }

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    #[test]
    fn inv7_document_paint_reuses_buffers_for_1k_parts() {
        let sources = [
            include_str!("sheet.rs"),
            include_str!("sheet/wires.rs"),
            include_str!("sheet/symbols.rs"),
            include_str!("sheet/lod.rs"),
            include_str!("sheet/text.rs"),
            include_str!("sheet/global_label.rs"),
        ];
        for source in sources {
            assert!(!source.contains(concat!("paint_", "path")));
            assert!(!source.contains(concat!("canvas", "(")));
        }

        let mut doc = Doc::new();
        let library = omnia_symbols::SymbolLibrary::builtin();
        let def = library.get(library.by_name("Resistor-IEEE-Standard").unwrap());
        let mut wires = Vec::new();
        for y in -12..=12 {
            for x in -20..20 {
                let at = Pt {
                    x: x * 6 * GRID_NM,
                    y: y * 6 * GRID_NM,
                };
                doc.apply(Command::PlacePart {
                    part: Part {
                        symbol: def.id,
                        at,
                        orient: Orient::IDENTITY,
                        designator: "R".into(),
                        value: "".into(),
                    },
                    local_pins: def.pins.iter().map(|pin| pin.at).collect(),
                    local_bounds: def.bounds,
                    def: omnia_doc::PlaceDef::Unmodelled,
                    params: omnia_doc::Params::new(),
                })
                .unwrap();
                wires.push(Wire {
                    a: Pt {
                        x: at.x - GRID_NM,
                        y: at.y + 3 * GRID_NM,
                    },
                    b: Pt {
                        x: at.x + GRID_NM,
                        y: at.y + 3 * GRID_NM,
                    },
                });
            }
        }
        doc.apply(Command::AddWires(wires)).unwrap();
        assert_eq!(doc.parts().count(), 1000);
        assert_eq!(doc.wires().count(), 1000);

        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1920.0), px(1080.0)));
        let mut camera = Camera::new(Pt::ZERO, 0.2, bounds);
        let cache = DocumentCache::default();
        let paint = |camera: &Camera| {
            let mut marks = 0;
            cache.draw(&doc, camera, 1.25, DrawPrefs::default(), &[], |_, emit| {
                emit(&mut |mark| {
                    match mark {
                        Mark::Quad(bounds) => {
                            std::hint::black_box(bounds);
                        }
                        Mark::Sprite(shape) => {
                            std::hint::black_box((shape.sprite(1.25), shape.mask.key.clone()));
                        }
                    }
                    marks += 1;
                })
            });
            marks
        };
        // Warm both the far zoom wire-run buffer and the close-zoom junction/query buffers.
        assert_eq!(paint(&camera), 2000);
        camera.zoom_about(point(960.0, 540.0), 2.0);
        paint(&camera);
        let mut marks = 0;
        ALLOCS.set(Some(0));
        for i in 0..80 {
            camera.pan_by(point(0.25, -0.125));
            camera.zoom_about(point(960.0, 540.0), if i % 2 == 0 { 0.5 } else { 2.0 });
            marks += paint(&camera);
        }
        let allocs = ALLOCS.replace(None);
        assert!(marks > 0);
        assert_eq!(allocs, Some(0));
    }

    #[test]
    fn d4_far_zoom_merges_wire_quads_without_editing_the_junction() {
        let mut doc = Doc::new();
        let wire = |a, b| Wire { a, b };
        let pt = |x, y| Pt {
            x: x * GRID_NM,
            y: y * GRID_NM,
        };
        doc.apply(Command::AddWires(vec![
            wire(pt(-1, 0), pt(1, 0)),
            wire(pt(0, 0), pt(0, 1)),
        ]))
        .unwrap();
        let cache = DocumentCache::default();
        let count = |zoom| {
            let (sheet, _) = sheet(zoom, (0.0, 0.0));
            let mut quads = 0;
            let mut sprites = 0;
            cache.draw(
                &doc,
                sheet.camera(),
                1.5,
                DrawPrefs::default(),
                &[],
                |_, emit| {
                    emit(&mut |mark| match mark {
                        Mark::Quad(_) => quads += 1,
                        Mark::Sprite(_) => sprites += 1,
                    })
                },
            );
            (quads, sprites)
        };
        assert_eq!(count(1.0), (3, 1));
        assert_eq!(count(0.2), (2, 0));
        assert_eq!(doc.wires().count(), 3);
    }

    #[test]
    fn d4_k9_far_zoom_wire_stub_threshold_and_near_zoom_unchanged() {
        let count = |doc: &Doc, zoom: f64| {
            let cache = DocumentCache::default();
            let (view, _) = sheet(zoom, (0.0, 0.0));
            let mut quads = 0;
            let mut sprites = 0;
            cache.draw(
                doc,
                view.camera(),
                1.25,
                DrawPrefs::default(),
                &[],
                |_, emit| {
                    emit(&mut |mark| match mark {
                        Mark::Quad(_) => quads += 1,
                        Mark::Sprite(_) => sprites += 1,
                    })
                },
            );
            (quads, sprites)
        };

        let pin = omnia_doc::PIN_LATTICE_NM;
        // At zoom = 0.25 (far zoom: junction diameter 2.0 < 2.5 px), `pin` is exactly 2.5 logical px.
        let mut at_threshold = Doc::new();
        at_threshold
            .apply(Command::AddWires(vec![
                Wire {
                    a: Pt { x: 0, y: 0 },
                    b: Pt { x: pin, y: 0 },
                },
                Wire {
                    a: Pt { x: 0, y: GRID_NM },
                    b: Pt {
                        x: 0,
                        y: GRID_NM + pin,
                    },
                },
            ]))
            .unwrap();
        assert_eq!(count(&at_threshold, 0.25), (2, 0));
        // Below 2.5 px (zoom = 0.2 -> 2.0 px): both runs are hidden at far zoom.
        assert_eq!(count(&at_threshold, 0.2), (0, 0));

        // Strictly below the 2.5 px boundary at zoom = 0.25: hidden at far zoom, drawn at near zoom.
        let mut just_below = Doc::new();
        just_below
            .apply(Command::AddWires(vec![
                Wire {
                    a: Pt { x: 0, y: 0 },
                    b: Pt { x: pin - 1, y: 0 },
                },
                Wire {
                    a: Pt { x: 0, y: GRID_NM },
                    b: Pt {
                        x: 0,
                        y: GRID_NM + pin - 1,
                    },
                },
            ]))
            .unwrap();
        assert_eq!(count(&just_below, 0.25), (0, 0));
        assert_eq!(count(&just_below, 1.0), (2, 0));

        // Near-zoom path draws even very short wires (< 2.5 px at 100% zoom).
        let mut tiny = Doc::new();
        tiny.apply(Command::AddWires(vec![Wire {
            a: Pt::ZERO,
            b: Pt { x: 100_000, y: 0 },
        }]))
        .unwrap();
        assert_eq!(count(&tiny, 1.0), (1, 0));
    }

    #[test]
    fn d4_k9_far_zoom_keeps_long_wire_made_of_short_collinear_segments() {
        let pin = omnia_doc::PIN_LATTICE_NM;
        let pt = |x, y| Pt {
            x: x * pin,
            y: y * pin,
        };
        // Two T-junction stubs keep the three collinear horizontal segments separate in Doc.
        let mut doc = Doc::new();
        doc.apply(Command::AddWires(vec![
            Wire {
                a: pt(0, 0),
                b: pt(3, 0),
            },
            Wire {
                a: pt(1, 0),
                b: pt(1, 1),
            },
            Wire {
                a: pt(2, 0),
                b: pt(2, 1),
            },
        ]))
        .unwrap();
        assert_eq!(doc.wires().count(), 5);
        for (_, wire) in doc.wires() {
            assert_eq!(wire.a.manhattan_distance(wire.b), i64::from(pin));
        }

        let cache = DocumentCache::default();
        let draw_count = |zoom: f64| {
            let (view, _) = sheet(zoom, (0.0, 0.0));
            let mut quads = 0;
            let mut sprites = 0;
            cache.draw(
                &doc,
                view.camera(),
                1.25,
                DrawPrefs::default(),
                &[],
                |_, emit| {
                    emit(&mut |mark| match mark {
                        Mark::Quad(_) => quads += 1,
                        Mark::Sprite(_) => sprites += 1,
                    })
                },
            );
            (quads, sprites)
        };

        // Near zoom: all 5 wires + 2 junction dots.
        assert_eq!(draw_count(1.0), (5, 2));
        // Far zoom 25%: merged horizontal run is 7.5 px and both vertical stubs are 2.5 px -> 3 quads.
        assert_eq!(draw_count(0.25), (3, 0));
        // Far zoom 10%: each segment is 1.0 px (< 2.5), so the two stubs drop, while the
        // merged 3-segment horizontal run is 3.0 px (>= 2.5) and still draws.
        assert_eq!(draw_count(0.1), (1, 0));
        // Far zoom 5%: even the merged 3-segment run is 1.5 px (< 2.5), so all drop.
        assert_eq!(draw_count(0.05), (0, 0));

        // Re-filtering cached merged runs across far-zoom camera changes allocates nothing (B10).
        ALLOCS.set(Some(0));
        for zoom in [0.25, 0.1, 0.05, 0.1, 0.25] {
            std::hint::black_box(draw_count(zoom));
        }
        assert_eq!(ALLOCS.replace(None), Some(0));
    }

    fn crossing_doc() -> Doc {
        let pt = |x, y| Pt {
            x: x * GRID_NM,
            y: y * GRID_NM,
        };
        let mut doc = Doc::new();
        doc.apply(Command::AddWires(vec![
            Wire {
                a: pt(-10, 0),
                b: pt(10, 0),
            },
            Wire {
                a: pt(0, -10),
                b: pt(0, 10),
            },
        ]))
        .unwrap();
        doc
    }

    #[test]
    fn wk11_wire_hops_are_off_by_default_and_bridge_vertical_crossings() {
        let doc = crossing_doc();
        let cache = DocumentCache::default();
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0)));
        let camera = Camera::new(Pt::ZERO, 1.0, bounds);
        let count = |wire_hops: bool, zoom: f64| {
            let mut camera = camera.clone();
            camera.zoom_about(point(400.0, 300.0), zoom);
            let (mut quads, mut sprites) = (0usize, 0usize);
            let mut keys = Vec::new();
            cache.draw(
                &doc,
                &camera,
                1.0,
                DrawPrefs {
                    wire_hops,
                    ..DrawPrefs::default()
                },
                &[],
                |layer, emit| {
                    emit(&mut |mark| match mark {
                        Mark::Quad(_) => quads += 1,
                        Mark::Sprite(shape) => {
                            sprites += 1;
                            if layer == Layer::WiresAndBoxes {
                                keys.push(shape.mask.key.clone());
                            }
                        }
                    })
                },
            );
            (quads, sprites, keys)
        };

        // Default: only the two wire quads, no bridge.
        assert_eq!(count(false, 1.0), (2, 0, Vec::new()));
        // Opt-in: horizontal stays whole; vertical splits around one hop sprite.
        let (quads, sprites, keys) = count(true, 1.0);
        assert_eq!((quads, sprites), (3, 1));
        assert_eq!(keys.len(), 1);
        assert!(keys[0].starts_with("omnia-sheet-hop-"));
        // K9/WK11 LOD: at 5% zoom the 20 px hop would be 1 px, so the wire stays straight.
        let (quads, sprites, keys) = count(true, 0.05);
        assert_eq!((quads, sprites, keys.len()), (2, 0, 0));
    }

    /// A grid of `n` horizontal and `n` vertical wires that cross at every interior point.
    fn dense_crossing_doc(n: i32) -> Doc {
        let g = GRID_NM;
        let mut wires = Vec::new();
        for i in 0..n {
            let at = (2 * i - n) * g;
            wires.push(Wire {
                a: Pt {
                    x: -n * 2 * g,
                    y: at + g,
                },
                b: Pt {
                    x: n * 2 * g,
                    y: at + g,
                },
            });
            wires.push(Wire {
                a: Pt {
                    x: at,
                    y: -n * 2 * g,
                },
                b: Pt {
                    x: at,
                    y: n * 2 * g,
                },
            });
        }
        let mut doc = Doc::new();
        doc.apply(Command::AddWires(wires)).unwrap();
        doc
    }

    fn marks(cache: &DocumentCache, doc: &Doc, camera: &Camera, hops: bool) -> (usize, usize) {
        let (mut quads, mut sprites) = (0, 0);
        cache.draw(
            doc,
            camera,
            1.0,
            DrawPrefs {
                wire_hops: hops,
                ..DrawPrefs::default()
            },
            &[],
            |_, emit| {
                emit(&mut |mark| match mark {
                    Mark::Quad(_) => quads += 1,
                    Mark::Sprite(_) => sprites += 1,
                });
            },
        );
        (quads, sprites)
    }

    /// WK11, K9: when even a full-radius hop is below the wire-run floor, no hop can be drawn,
    /// so the crossing sweep never runs and the sheet draws exactly as with hops off.
    #[test]
    fn wk11_far_zoom_skips_the_crossing_sweep() {
        let doc = dense_crossing_doc(40);
        let cache = DocumentCache::default();
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0)));
        let camera = Camera::new(Pt::ZERO, 0.05, bounds);
        let off = marks(&cache, &doc, &camera, false);
        let on = marks(&cache, &doc, &camera, true);
        assert_eq!(on, off, "far zoom draws identically with hops on");
        assert_eq!(
            cache.scratch.borrow().hops.laid_out(),
            0,
            "the sweep was skipped"
        );
        assert!(
            cache
                .drawn_hops
                .borrow()
                .on_vertical(0, i32::MIN, i32::MAX)
                .is_empty()
        );

        // At 100% the same sheet bridges crossings and publishes them for the overlay.
        let near = Camera::new(Pt::ZERO, 1.0, bounds);
        let (_, sprites) = marks(&cache, &doc, &near, true);
        assert!(sprites > 0, "hops draw at 100%");
        assert!(cache.scratch.borrow().hops.laid_out() > 0);
    }

    /// WD13: four legs meeting at one junction never draw a hop at any zoom, including the
    /// intermediate zooms where merged runs hide the junction dot.
    #[test]
    fn wd13_junction_never_draws_a_hop_at_any_zoom() {
        let g = GRID_NM;
        let mut doc = Doc::new();
        for (a, b) in [
            (Pt { x: -10 * g, y: 0 }, Pt::ZERO),
            (Pt::ZERO, Pt { x: 10 * g, y: 0 }),
            (Pt { x: 0, y: -10 * g }, Pt::ZERO),
            (Pt::ZERO, Pt { x: 0, y: 10 * g }),
        ] {
            doc.apply(Command::AddWires(vec![Wire { a, b }])).unwrap();
        }
        let cache = DocumentCache::default();
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0)));
        for zoom in [0.125, 0.2, 0.25, 0.5, 1.0, 4.0] {
            let camera = Camera::new(Pt::ZERO, zoom, bounds);
            marks(&cache, &doc, &camera, true);
            assert!(
                cache
                    .drawn_hops
                    .borrow()
                    .on_vertical(0, i32::MIN, i32::MAX)
                    .is_empty(),
                "zoom {zoom}: a junction is not a hop"
            );
        }
    }

    /// B10, WK11: a dense crossing grid allocates nothing once warm, across pans and zoom
    /// changes between levels that both draw hops.
    #[test]
    fn wk11_dense_hops_allocate_nothing_once_warm_across_pan_and_zoom() {
        let doc = dense_crossing_doc(40);
        let cache = DocumentCache::default();
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0)));
        let schedule = |run: &mut dyn FnMut(&Camera)| {
            for zoom in [1.0, 0.5, 0.25] {
                let mut camera = Camera::new(Pt::ZERO, zoom, bounds);
                for i in 0..12 {
                    camera.pan_by(point(
                        37.0 * f64::from(i % 3) - 30.0,
                        23.0 - 9.0 * f64::from(i % 4),
                    ));
                    run(&camera);
                }
            }
        };
        let mut paint = |camera: &Camera| {
            marks(&cache, &doc, camera, true);
        };
        // Warm every buffer on the same schedule the measured pass repeats.
        schedule(&mut paint);
        ALLOCS.set(Some(0));
        schedule(&mut paint);
        assert_eq!(ALLOCS.replace(None), Some(0));
    }

    #[test]
    fn wk11_wire_hops_allocate_nothing_once_warm() {
        let doc = crossing_doc();
        let cache = DocumentCache::default();
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0)));
        let mut camera = Camera::new(Pt::ZERO, 1.0, bounds);
        let paint = |camera: &Camera| {
            cache.draw(
                &doc,
                camera,
                1.0,
                DrawPrefs {
                    wire_hops: true,
                    ..DrawPrefs::default()
                },
                &[],
                |_, emit| {
                    emit(&mut |mark| match mark {
                        Mark::Quad(bounds) => {
                            std::hint::black_box(bounds);
                        }
                        Mark::Sprite(shape) => {
                            std::hint::black_box((shape.sprite(1.0), shape.mask.key.clone()));
                        }
                    });
                },
            );
        };
        // Warm the query, merged-run, sweep and span buffers.
        paint(&camera);
        ALLOCS.set(Some(0));
        for i in 0..40 {
            camera.pan_by(point(0.25 * f64::from(i % 2), -0.125));
            paint(&camera);
        }
        assert_eq!(ALLOCS.replace(None), Some(0));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn d4_wire_readback_covers_constant_whole_device_pixels() {
        use gpui::{AppContext, Context, IntoElement, Render, WindowBounds, WindowOptions};
        use std::time::Duration;

        if std::env::var_os("OMNIA_HEADLESS_CI").is_some() {
            eprintln!("wire readback skipped: OMNIA_HEADLESS_CI");
            return;
        }
        let (finished, watchdog) = std::sync::mpsc::channel();
        let guard = std::thread::spawn(move || {
            if matches!(
                watchdog.recv_timeout(Duration::from_secs(60)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ) {
                std::process::exit(3);
            }
        });
        struct Probe {
            camera: Camera,
            document: SheetDocument,
        }
        impl Render for Probe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                SheetView::with_document(
                    self.camera.clone(),
                    &omnia_theme::GRAPHITE,
                    self.document.clone(),
                )
            }
        }

        let result = Rc::new(RefCell::new(None));
        let slot = result.clone();
        gpui_platform::application().run(move |cx: &mut App| {
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(640.0), px(400.0)));
            let mut doc = Doc::new();
            let library = omnia_symbols::SymbolLibrary::builtin();
            let ground = library.get(library.by_name("Ground-COM-General").unwrap());
            let pt = |x, y| Pt { x: x * GRID_NM, y: y * GRID_NM };
            doc.apply(Command::AddWires(vec![
                Wire { a: pt(-5, -2), b: pt(1, -2) },
                Wire { a: pt(2, -2), b: pt(2, 3) },
            ])).unwrap();
            doc.apply(Command::PlacePart {
                part: Part {
                    symbol: ground.id,
                    at: pt(-2, 1),
                    orient: Orient::ROT_90,
                    designator: "".into(),
                    value: "".into(),
                },
                local_pins: ground.pins.iter().map(|pin| pin.at).collect(),
                local_bounds: ground.bounds,
    def: omnia_doc::PlaceDef::Unmodelled,
    params: omnia_doc::Params::new(),
}).unwrap();
            let document = SheetDocument::new(cx.new(|_| doc));
            let handle = cx.open_window(
                WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), show: false, focus: false, ..Default::default() },
                |window, cx| {
                    window.resize(bounds.size);
                    cx.new(|_| Probe { camera: Camera::new(Pt::ZERO, 1.0, bounds), document })
                }
            ).unwrap();
            cx.spawn(async move |cx| {
                let result = cx.update(|cx| -> Result<(), String> {
                    for sf in [1.0, 1.25, 1.5] {
                        for pan in [(0.3, 0.7), (-2.6, 1.1)] {
                            handle.update(cx, |probe, window, cx| {
                                let viewport = Bounds::new(point(px(0.0), px(0.0)), window.viewport_size());
                                let mut camera = Camera::new(Pt::ZERO, 1.0, viewport);
                                camera.pan_by(point(pan.0, pan.1));
                                probe.camera = camera;
                                cx.notify();
                            }).map_err(|e| e.to_string())?;
                            let camera = handle.read_with(cx, |probe, _| probe.camera.clone()).map_err(|e| e.to_string())?;
                            let image = cx.update_window(handle.into(), |_, window, cx| {
                                window.set_scale_factor(sf);
                                window.draw(cx).clear(cx);
                                assert_eq!(window.scale_factor(), sf);
                                window.render_to_image()
                            }).map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
                            let ink = omnia_theme::GRAPHITE.stage_ink;
                            let rgb = [ink.r, ink.g, ink.b].map(|c| (c * 255.0).round() as u8);
                            let is_ink = |x: i32, y: i32| {
                                image.get_pixel(x as u32, y as u32).0[..3].iter().zip(rgb)
                                    .all(|(&a, b)| a.abs_diff(b) <= 1)
                            };
                            let origin = camera.world_to_screen(Pt::ZERO);
                            let device = |p: f64| (p * f64::from(sf)).round() as i32;
                            let width = wires::width(&camera, sf) as usize;
                            // A clockwise turn puts the local downward stem to the left of the pin.
                            let pin = camera.world_to_screen(pt(-2, 1));
                            let stem_x = device(pin.x - 12.0);
                            let stem_y = device(pin.y);
                            if !(stem_y - 1..=stem_y + 1).any(|y| is_ink(stem_x, y))
                                || (stem_y - 1..=stem_y + 1).any(|y| is_ink(device(pin.x + 12.0), y))
                            {
                                return Err(format!("rotated ground stem at scale {sf}, pan {pan:?}"));
                            }
                            for (vertical, at) in [(false, pt(0, -2)), (true, pt(2, 0))] {
                                let center = camera.world_to_screen(at);
                                let (along, across) = if vertical {
                                    (device(origin.y), center.x)
                                } else {
                                    (device(origin.x) - 25, center.y)
                                };
                                let edge = (across * f64::from(sf) - width as f64 / 2.0 + 0.5).floor() as i32;
                                for x in along - 20..along + 20 {
                                    for y in edge - 1..=edge + width as i32 {
                                        let covered = if vertical { is_ink(y, x) } else { is_ink(x, y) };
                                        if covered != (edge..edge + width as i32).contains(&y) {
                                            return Err(format!("wire readback at scale {sf}, pan {pan:?}, vertical {vertical}: pixel ({x}, {y})"));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Ok(())
                });
                *slot.borrow_mut() = Some(result);
                cx.update(|cx| cx.quit());
            }).detach();
        });
        finished.send(()).unwrap();
        guard.join().unwrap();
        result
            .borrow_mut()
            .take()
            .expect("render task completed")
            .unwrap();
    }

    fn check(level: GridLevel, scale: f64) {
        assert!(
            (MIN_PITCH..MAX_PITCH).contains(&level.pitch),
            "pitch {} at scale {scale}",
            level.pitch
        );
        assert_eq!(level.pitch, f64::from(level.step_nm) * scale);
        assert!((MIN_LEVEL..=MAX_LEVEL).contains(&level.level));
        assert!((0.0..=1.0).contains(&level.fade));
        assert_eq!(level.fade > 0.0, level.pitch > FADE_START);
        if level.fade > 0.0 {
            assert_eq!(level.step_nm % 2, 0, "the finer level is whole nm");
        }
    }

    #[test]
    fn pitch_stays_in_range_across_k4() {
        // Dense log sweep, both ends, and every wheel notch (K4: 2^(1/4)).
        let steps = 100_000;
        let ratio = (MAX_ZOOM / MIN_ZOOM).ln();
        for n in 0..=steps {
            let zoom = (MIN_ZOOM * (ratio * f64::from(n) / f64::from(steps)).exp())
                .clamp(MIN_ZOOM, MAX_ZOOM);
            let scale = BASE_SCALE * zoom;
            check(grid_level(scale), scale);
        }
        let mut zoom = 1.0f64;
        while zoom > MIN_ZOOM {
            zoom = (zoom / 2f64.powf(0.25)).max(MIN_ZOOM);
            check(grid_level(BASE_SCALE * zoom), BASE_SCALE * zoom);
        }
        let mut zoom = 1.0f64;
        while zoom < MAX_ZOOM {
            zoom = (zoom * 2f64.powf(0.25)).min(MAX_ZOOM);
            check(grid_level(BASE_SCALE * zoom), BASE_SCALE * zoom);
        }
        for zoom in [MIN_ZOOM, MAX_ZOOM] {
            check(grid_level(BASE_SCALE * zoom), BASE_SCALE * zoom);
        }
    }

    #[test]
    fn known_levels() {
        let at = |zoom: f64| grid_level(BASE_SCALE * zoom);
        assert_eq!(
            (at(1.0).level, at(1.0).pitch, at(1.0).step_nm),
            (0, 20.0, GRID_NM)
        );
        assert_eq!((at(0.5).level, at(0.5).pitch), (1, 20.0));
        assert_eq!((at(2.0).level, at(2.0).pitch), (-1, 20.0));
        assert_eq!(at(2.0).step_nm, omnia_doc::PIN_LATTICE_NM);
        // BASE_SCALE × zoom is not exact in f64; the ends of K4 land within an ulp or so.
        assert_eq!(at(MIN_ZOOM).level, 5);
        assert!((at(MIN_ZOOM).pitch - 32.0).abs() < 1e-9);
        assert_eq!(at(MAX_ZOOM).level, -5);
        assert!((at(MAX_ZOOM).pitch - 20.0).abs() < 1e-9);
        assert_eq!(at(MAX_ZOOM).step_nm, GRID_NM / 32);
        assert_eq!(at(1.75).fade, 0.0);
        assert_eq!(at(1.875).fade, 0.5);
    }

    #[test]
    fn levels_nest_and_fade_is_continuous() {
        // Just below a level switch the faded dots are nearly opaque; just above it the
        // finer level is shown at full alpha with no fade: no dot pops.
        for k in MIN_LEVEL + 1..=MAX_LEVEL {
            let switch = MAX_PITCH / (f64::from(GRID_NM) * 2f64.powi(k));
            let below = grid_level(switch * (1.0 - 1e-9));
            let above = grid_level(switch * (1.0 + 1e-9));
            assert_eq!(below.level, k);
            assert!(below.fade > 0.999);
            assert_eq!(above.level, k - 1);
            assert_eq!(above.fade, 0.0);
            assert_eq!(below.step_nm / 2, above.step_nm);
        }
    }

    fn sheet(zoom: f64, pan: (f64, f64)) -> (SheetView, Bounds<Pixels>) {
        let bounds = Bounds {
            origin: point(px(10.0), px(20.0)),
            size: size(px(800.0), px(600.0)),
        };
        let mut camera = Camera::new(Pt::ZERO, zoom, bounds);
        camera.pan_by(point(pan.0, pan.1));
        (SheetView::new(camera, &omnia_theme::GRAPHITE), bounds)
    }

    #[test]
    fn paints_paper_then_every_visible_dot() {
        let (view, bounds) = sheet(1.0, (0.25, -0.5));
        let mut quads = Vec::new();
        view.paint_quads(bounds, 1.0, |q| quads.push(q));
        assert_eq!(quads[0].bounds, bounds);
        assert!(
            quads[0].background == Background::from(gpui_color(omnia_theme::GRAPHITE.stage_paper))
        );
        // 800 x 600 px at a 20 px pitch: 40 or 41 columns, 30 or 31 rows.
        let dots = &quads[1..];
        assert!((40 * 30..=41 * 31).contains(&dots.len()), "{}", dots.len());
        let grid = Background::from(gpui_color(omnia_theme::GRAPHITE.stage_grid));
        assert!(dots.iter().all(|q| q.background == grid));
        for q in dots {
            assert_eq!(q.bounds.size, size(px(1.0), px(1.0)));
        }
    }

    #[test]
    fn fade_draws_the_finer_level_faded() {
        let (view, bounds) = sheet(1.875, (0.0, 0.0));
        let mut quads = Vec::new();
        view.paint_quads(bounds, 1.5, |q| quads.push(q));
        let grid = gpui_color(omnia_theme::GRAPHITE.stage_grid);
        let full = quads[1..]
            .iter()
            .filter(|q| q.background == Background::from(grid))
            .count();
        let faded = quads[1..]
            .iter()
            .filter(|q| q.background == Background::from(grid.opacity(0.5)))
            .count();
        assert_eq!(full + faded, quads.len() - 1);
        // The faded dots are three of every four lattice points.
        assert!(faded > 2 * full && faded < 4 * full, "{full} {faded}");
    }

    #[test]
    fn t5_3_hidden_items_skip_draw_with_zero_warm_allocations() {
        let mut doc = Doc::new();
        let library = omnia_symbols::SymbolLibrary::builtin();
        let def = library.get(library.by_name("Resistor-IEEE-Standard").unwrap());
        let p0 = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: def.id,
                    at: Pt {
                        x: -4 * GRID_NM,
                        y: 0,
                    },
                    orient: Orient::IDENTITY,
                    designator: "R1".into(),
                    value: "10k".into(),
                },
                local_pins: def.pins.iter().map(|pin| pin.at).collect(),
                local_bounds: def.bounds,
                def: omnia_doc::PlaceDef::Unmodelled,
                params: omnia_doc::Params::new(),
            })
            .unwrap()
            .added[0];
        let p1 = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: def.id,
                    at: Pt {
                        x: 4 * GRID_NM,
                        y: 0,
                    },
                    orient: Orient::IDENTITY,
                    designator: "R2".into(),
                    value: "22k".into(),
                },
                local_pins: def.pins.iter().map(|pin| pin.at).collect(),
                local_bounds: def.bounds,
                def: omnia_doc::PlaceDef::Unmodelled,
                params: omnia_doc::Params::new(),
            })
            .unwrap()
            .added[0];
        let w0 = doc
            .apply(Command::AddWires(vec![Wire {
                a: Pt {
                    x: -2 * GRID_NM,
                    y: 0,
                },
                b: Pt {
                    x: 2 * GRID_NM,
                    y: 0,
                },
            }]))
            .unwrap()
            .added[0];
        // Add a vertical branch at (0, 0) to form a 3-way T-junction (splits w0 into 2 + branch),
        // plus a vertical wire at R2's left pin (2G, 0) to form a 2-wire + 1-pin junction.
        let _branch = doc
            .apply(Command::AddWires(vec![
                Wire {
                    a: Pt::ZERO,
                    b: Pt {
                        x: 0,
                        y: 3 * GRID_NM,
                    },
                },
                Wire {
                    a: Pt {
                        x: 2 * GRID_NM,
                        y: 0,
                    },
                    b: Pt {
                        x: 2 * GRID_NM,
                        y: 3 * GRID_NM,
                    },
                },
            ]))
            .unwrap();
        let all_wires: Vec<ItemId> = doc.wires().map(|(id, _)| ItemId::Wire(id)).collect();
        assert_eq!(all_wires.len(), 4, "T-junction + pin-junction wires");
        let _ = w0;

        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0)));
        let camera = Camera::new(Pt::ZERO, 1.0, bounds);
        let cache = DocumentCache::default();
        let count_marks = |hidden: &[ItemId]| {
            let mut count = 0usize;
            cache.draw(
                &doc,
                &camera,
                1.0,
                DrawPrefs::default(),
                hidden,
                |_, emit| {
                    emit(&mut |_| count += 1);
                },
            );
            count
        };

        // 2 parts + 4 wire segments + 2 junction dots ((0,0) and R2's left pin (2G,0)) = 8 marks.
        assert_eq!(count_marks(&[]), 8);
        // Hiding p1 (R2) drops R2 AND its 2-wire+1-pin junction dot (pin-counting branch), while
        // the untouched (0,0) T-junction dot stays -> 1 part + 4 wires + 1 dot = 6 marks.
        assert_eq!(count_marks(&[p1]), 6);
        // Hiding p0 (touches neither junction) drops only p0 -> 1 part + 4 wires + 2 dots = 7 marks.
        assert_eq!(count_marks(&[p0]), 7);
        // Hiding p0 and one T-junction branch wire drops p0, that wire, AND the (0,0) dot (only 2
        // ends remain there), while the pin junction stays -> 1 part + 3 wires + 1 dot = 5 marks.
        let t_wire = all_wires
            .iter()
            .copied()
            .find(|&id| matches!(id, ItemId::Wire(w) if doc.wire(w).is_some_and(|w| w.a == Pt::ZERO && w.b.y == 3 * GRID_NM)))
            .expect("vertical branch at origin");
        let mut hidden_partial = vec![p0, t_wire];
        hidden_partial.sort_unstable_by_key(|&id| crate::selection::item_sort_key(id));
        assert_eq!(count_marks(&hidden_partial), 5);

        // Hiding all parts and wires leaves 0 marks (no orphaned junction dots).
        let mut hidden_all = vec![p0, p1];
        hidden_all.extend_from_slice(&all_wires);
        hidden_all.sort_unstable_by_key(|&id| crate::selection::item_sort_key(id));
        assert_eq!(count_marks(&hidden_all), 0);

        // Warm-path allocation check (B10 / INV7): filtering hidden items and junctions allocates nothing.
        ALLOCS.set(Some(0));
        for _ in 0..40 {
            assert_eq!(count_marks(&hidden_partial), 5);
            assert_eq!(count_marks(&[p1]), 6);
        }
        assert_eq!(ALLOCS.replace(None), Some(0));
    }

    fn t7_4_rich_doc() -> Doc {
        let lib = omnia_symbols::SymbolLibrary::builtin();
        let res = lib.by_name("Resistor-IEEE-Standard").unwrap();
        let cap = lib.by_name("Capacitor-IEEE-NonPolarized").unwrap();
        let res_def = lib.get(res);
        let cap_def = lib.get(cap);
        let g = omnia_doc::GRID_NM;

        let parts = [
            (
                Part {
                    symbol: res,
                    at: Pt { x: -4 * g, y: 0 },
                    orient: Orient::IDENTITY,
                    designator: "R1".into(),
                    value: "10k".into(),
                },
                res_def.pins.iter().map(|pin| pin.at).collect::<Vec<_>>(),
                res_def.bounds,
            ),
            (
                Part {
                    symbol: cap,
                    at: Pt { x: 4 * g, y: 0 },
                    orient: Orient::IDENTITY,
                    designator: "C1".into(),
                    value: "100n".into(),
                },
                cap_def.pins.iter().map(|pin| pin.at).collect::<Vec<_>>(),
                cap_def.bounds,
            ),
        ];
        let wires = [
            Wire {
                a: Pt { x: -2 * g, y: 0 },
                b: Pt { x: 2 * g, y: 0 },
            },
            Wire {
                a: Pt::ZERO,
                b: Pt { x: 0, y: 3 * g },
            },
            Wire {
                a: Pt { x: 2 * g, y: 0 },
                b: Pt { x: 2 * g, y: 3 * g },
            },
        ];
        let labels = [
            omnia_doc::Label {
                at: Pt {
                    x: -6 * g,
                    y: -3 * g,
                },
                text: "IN".into(),
            },
            omnia_doc::Label {
                at: Pt { x: 0, y: 4 * g },
                text: "OUT".into(),
            },
        ];
        Doc::from_items(parts, wires, labels).unwrap()
    }

    #[test]
    fn t7_4_scale_factor_change_matches_fresh_cache_and_preserves_b10() {
        type FrameSnapshot = (
            Vec<[f32; 4]>,
            Vec<([f32; 4], gpui::TransformationMatrix, gpui::SharedString)>,
        );

        let doc = t7_4_rich_doc();
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0)));
        let near_cam = Camera::new(Pt::ZERO, 1.0, bounds);
        let far_cam = Camera::new(Pt::ZERO, 0.2, bounds);

        let collect = |cache: &DocumentCache, camera: &Camera, sf: f32| -> FrameSnapshot {
            let mut quads = Vec::new();
            let mut sprites = Vec::new();
            cache.draw(&doc, camera, sf, DrawPrefs::default(), &[], |_, emit| {
                emit(&mut |mark| match mark {
                    Mark::Quad(rect) => quads.push([
                        f32::from(rect.origin.x),
                        f32::from(rect.origin.y),
                        f32::from(rect.size.width),
                        f32::from(rect.size.height),
                    ]),
                    Mark::Sprite(shape) => {
                        let (rect, transform) = shape.sprite(sf);
                        sprites.push((
                            [
                                f32::from(rect.origin.x),
                                f32::from(rect.origin.y),
                                f32::from(rect.size.width),
                                f32::from(rect.size.height),
                            ],
                            transform,
                            shape.mask.key.clone(),
                        ));
                    }
                });
            });
            (quads, sprites)
        };

        let cache = DocumentCache::default();
        // Warm buffers at 1.25 across near and far zoom levels.
        let _ = collect(&cache, &near_cam, 1.25);
        let _ = collect(&cache, &far_cam, 1.25);

        // Fixed scale factor at 1.25 must keep B10 zero-allocation invariant.
        ALLOCS.set(Some(0));
        for step in 0..20 {
            let mut pan_cam = near_cam.clone();
            pan_cam.pan_by(point(f64::from(step) * 0.25, f64::from(step) * 0.15));
            cache.draw(
                &doc,
                &pan_cam,
                1.25,
                DrawPrefs::default(),
                &[],
                |_, emit| {
                    emit(&mut |_| {});
                },
            );
        }
        assert_eq!(ALLOCS.replace(None), Some(0));

        // Switch 1.25 -> 1.5 and verify emitted geometry and sprites match a fresh cache at 1.5.
        let near_after = collect(&cache, &near_cam, 1.5);
        let far_after = collect(&cache, &far_cam, 1.5);

        let fresh_15 = DocumentCache::default();
        assert_eq!(near_after, collect(&fresh_15, &near_cam, 1.5));
        assert_eq!(far_after, collect(&fresh_15, &far_cam, 1.5));
        assert!(!near_after.0.is_empty());
        assert!(!near_after.1.is_empty());

        // Fixed scale factor at 1.5 preserves B10 zero-allocation warm drawing.
        let _ = collect(&cache, &near_cam, 1.5);
        ALLOCS.set(Some(0));
        for step in 0..40 {
            let mut cam = if step % 2 == 0 {
                near_cam.clone()
            } else {
                far_cam.clone()
            };
            cam.pan_by(point(f64::from(step) * 0.3, f64::from(step) * 0.2));
            cache.draw(&doc, &cam, 1.5, DrawPrefs::default(), &[], |_, emit| {
                emit(&mut |_| {});
            });
        }
        assert_eq!(ALLOCS.replace(None), Some(0));

        // Switch back 1.5 -> 1.25 and verify parity with a fresh cache at 1.25.
        let back_near = collect(&cache, &near_cam, 1.25);
        let fresh_125 = DocumentCache::default();
        assert_eq!(back_near, collect(&fresh_125, &near_cam, 1.25));
    }

    #[gpui::test]
    fn t7_4_cached_sheet_repaints_on_scale_factor_change(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext, Modifiers, MouseButton};

        let doc = cx.new(|_| t7_4_rich_doc());
        let doc_clone = doc.clone();
        let sheet_notifies = Rc::new(Cell::new(0u32));
        let sn = sheet_notifies.clone();

        let (overlay, cx) = cx.add_window_view(move |window, cx| {
            let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
            let view = crate::OverlayView::new(doc_clone, camera, &omnia_theme::GRAPHITE, cx);
            window.focus(view.focus_handle(), cx);
            view
        });
        cx.update(|_, cx| {
            let sheet = overlay.read(cx).sheet_entity().clone();
            cx.observe(&sheet, move |_, _| sn.set(sn.get() + 1))
                .detach();
        });

        let g = omnia_doc::GRID_NM;
        let wire_px = cx.update(|_, cx| overlay.read(cx).camera().world_to_pixels(Pt::ZERO));
        let empty_px = cx.update(|_, cx| {
            overlay
                .read(cx)
                .camera()
                .world_to_pixels(Pt { x: 0, y: -6 * g })
        });

        // Initial draw happens during add_window_view (test window defaults to 2.0x).
        let base_paints = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        assert_eq!(base_paints, 1);

        // Move to 1.25x without manually calling cx.notify().
        cx.simulate_scale_factor_change(1.25);
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(window.scale_factor(), 1.25);
            window.draw(cx).clear(cx);
        });
        let paints_at_125 = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        assert!(
            paints_at_125 > base_paints,
            "CachedSheet must repaint on initial change to 1.25x"
        );

        // Hover at 1.25x must change hovered item while keeping SheetView cached (INV11).
        assert_eq!(cx.update(|_, cx| overlay.read(cx).hovered()), None);
        cx.simulate_mouse_move(wire_px, None::<MouseButton>, Modifiers::none());
        assert!(
            cx.update(|_, cx| overlay.read(cx).hovered()).is_some(),
            "hovering wire at 1.25x must set hovered item"
        );
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            paints_at_125
        );

        // Switch 1.25 -> 1.5 without manually calling cx.notify() and verify CachedSheet repaints.
        cx.simulate_scale_factor_change(1.5);
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(window.scale_factor(), 1.5);
            window.draw(cx).clear(cx);
        });
        let paints_at_15 = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        assert_eq!(
            paints_at_15,
            paints_at_125 + 1,
            "CachedSheet must repaint once when scale factor changes 1.25 -> 1.5"
        );

        // Hover clear at 1.5x must clear hovered item without notifying SheetView (INV11).
        cx.simulate_mouse_move(empty_px, None::<MouseButton>, Modifiers::none());
        assert_eq!(cx.update(|_, cx| overlay.read(cx).hovered()), None);
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            paints_at_15
        );
        assert_eq!(sheet_notifies.get(), 0);
    }

    #[test]
    fn k9_lod_boxes_require_dense_sheet_and_honor_always_draw_sprites() {
        let library = omnia_symbols::SymbolLibrary::builtin();
        let gnd = library.get(library.by_name("Ground-COM-General").unwrap());
        let build_grounds = |count: usize| -> Doc {
            let mut doc = Doc::new();
            let cols = 25usize;
            for idx in 0..count {
                let at = Pt {
                    x: (idx % cols) as i32 * 4 * GRID_NM - 50 * GRID_NM,
                    y: (idx / cols) as i32 * 4 * GRID_NM - 50 * GRID_NM,
                };
                doc.apply(Command::PlacePart {
                    part: Part {
                        symbol: gnd.id,
                        at,
                        orient: Orient::IDENTITY,
                        designator: "".into(),
                        value: "".into(),
                    },
                    local_pins: gnd.pins.iter().map(|pin| pin.at).collect(),
                    local_bounds: gnd.bounds,
                    def: omnia_doc::PlaceDef::Unmodelled,
                    params: omnia_doc::Params::new(),
                })
                .unwrap();
            }
            doc
        };

        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1920.0), px(1080.0)));
        // At zoom 14%, 48 px ground symbol is 6.72 px (< K9 8 px threshold).
        let camera = Camera::new(Pt::ZERO, 0.14, bounds);
        let cache = DocumentCache::default();
        let count_layers = |doc: &Doc, always_draw_sprites: bool| -> (usize, usize) {
            let mut quads = 0usize;
            let mut sprites = 0usize;
            cache.draw(
                doc,
                &camera,
                2.0,
                DrawPrefs {
                    always_draw_sprites,
                    wire_hops: false,
                },
                &[],
                |layer, emit| {
                    emit(&mut |mark| match (layer, mark) {
                        (Layer::WiresAndBoxes, Mark::Quad(_)) => quads += 1,
                        (Layer::SymbolsAndDots, Mark::Sprite(_)) => sprites += 1,
                        _ => {}
                    });
                },
            );
            (quads, sprites)
        };

        // Small schematic (< 500 parts): always draws sprites even at 14% zoom (no black LOD boxes).
        let small = build_grounds(4);
        assert_eq!(count_layers(&small, false), (0, 4));
        assert_eq!(count_layers(&small, true), (0, 4));

        // 499 parts still stays crisp sprites.
        let just_below = build_grounds(lod::MIN_LOD_BOX_PARTS - 1);
        assert_eq!(
            count_layers(&just_below, false),
            (0, lod::MIN_LOD_BOX_PARTS - 1)
        );

        // 500 parts uses K9 LOD boxes when `always_draw_sprites == false`, and sprites when enabled.
        let dense = build_grounds(lod::MIN_LOD_BOX_PARTS);
        assert_eq!(count_layers(&dense, false), (lod::MIN_LOD_BOX_PARTS, 0));
        assert_eq!(count_layers(&dense, true), (0, lod::MIN_LOD_BOX_PARTS));

        // Both paths remain zero-allocation once cache scratch is warm (B10).
        ALLOCS.set(Some(0));
        for _ in 0..10 {
            assert_eq!(count_layers(&small, false), (0, 4));
            assert_eq!(count_layers(&dense, false), (lod::MIN_LOD_BOX_PARTS, 0));
            assert_eq!(count_layers(&dense, true), (0, lod::MIN_LOD_BOX_PARTS));
        }
        assert_eq!(ALLOCS.replace(None), Some(0));
    }

    /// T8.2 / D5: grid off paints only the paper; the other layers never touch the background.
    #[test]
    fn t8_2_grid_off_paints_only_the_paper() {
        let (view, bounds) = sheet(1.0, (0.25, -0.5));
        let count = |view: SheetView| {
            let mut quads = Vec::new();
            view.paint_quads(bounds, 1.0, |q| quads.push(q));
            quads
        };
        let all = count(view.clone());
        assert!(all.len() > 1);
        let off = count(view.clone().with_layer_visibility(LayerVisibility {
            grid: false,
            ..LayerVisibility::ALL
        }));
        assert_eq!(off.len(), 1, "grid off leaves only the paper");
        assert_eq!(off[0].bounds, bounds);
        assert!(
            off[0].background == Background::from(gpui_color(omnia_theme::GRAPHITE.stage_paper))
        );
        let labels_off = count(view.with_layer_visibility(LayerVisibility {
            grid: true,
            designators: false,
            values: false,
            net_names: false,
            pin_numbers: false,
        }));
        assert_eq!(
            labels_off.len(),
            all.len(),
            "label layers leave the grid alone"
        );
    }

    /// `B10`: warm `SheetView` painting of all 5 global label shapes across all 4 cardinal
    /// orientations makes zero Omnia heap allocations.
    #[gpui::test]
    fn b10_warm_global_label_sheet_paint_makes_zero_omnia_allocations(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{
            AppContext as _, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
            LayoutId, Render, Style, div, prelude::*,
        };
        use std::cell::Cell;

        struct Scope {
            counting: Cell<bool>,
            allocs: Cell<usize>,
            paints: Cell<usize>,
        }
        impl SheetPaintScope for Scope {
            fn omnia(&self, paint: impl FnOnce()) {
                if !self.counting.get() {
                    paint();
                    return;
                }
                let prev = replace_alloc_counter(Some(0));
                paint();
                let used = replace_alloc_counter(prev).unwrap_or(0);
                self.allocs.set(self.allocs.get() + used);
            }
            fn gpui(&self, paint: impl FnOnce()) {
                if !self.counting.get() {
                    paint();
                    return;
                }
                let prev = replace_alloc_counter(None);
                paint();
                let _ = replace_alloc_counter(prev);
            }
        }

        struct ScopedSheet {
            view: SheetView,
            scope: Rc<Scope>,
        }
        impl Element for ScopedSheet {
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
                _: Option<&GlobalElementId>,
                _: Option<&InspectorElementId>,
                window: &mut Window,
                cx: &mut App,
            ) -> (LayoutId, ()) {
                (window.request_layout(Style::default(), [], cx), ())
            }
            fn prepaint(
                &mut self,
                _: Option<&GlobalElementId>,
                _: Option<&InspectorElementId>,
                _: Bounds<Pixels>,
                _: &mut (),
                _: &mut Window,
                _: &mut App,
            ) {
            }
            fn paint(
                &mut self,
                _: Option<&GlobalElementId>,
                _: Option<&InspectorElementId>,
                bounds: Bounds<Pixels>,
                _: &mut (),
                _: &mut (),
                window: &mut Window,
                cx: &mut App,
            ) {
                self.scope.paints.set(self.scope.paints.get() + 1);
                self.view.paint_with_scope(bounds, window, cx, &*self.scope);
            }
        }

        struct Host {
            sheet_doc: SheetDocument,
            camera: Camera,
            scope: Rc<Scope>,
        }
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div().size_full().child(ScopedSheet {
                    view: SheetView::with_document(
                        self.camera.clone(),
                        &omnia_theme::GRAY,
                        self.sheet_doc.clone(),
                    ),
                    scope: self.scope.clone(),
                })
            }
        }

        let mut doc = Doc::new();
        let orientations = [
            Orient::IDENTITY,
            Orient::ROT_90,
            Orient::ROT_180,
            Orient::ROT_270,
        ];
        let scales = omnia_doc::GlobalLabelScale::PRESETS;
        for (si, shape) in omnia_doc::GlobalLabelShape::ALL.into_iter().enumerate() {
            for (oi, orient) in orientations.into_iter().enumerate() {
                let change = doc
                    .apply(Command::AddGlobalLabel {
                        at: Pt {
                            x: (oi as i32 - 1) * 10 * GRID_NM,
                            y: (si as i32 - 2) * 6 * GRID_NM,
                        },
                        text: format!("GL_{si}_{oi}").into(),
                        shape,
                        orient,
                    })
                    .unwrap();
                let ItemId::Label(id) = change.added[0] else {
                    panic!("expected global label");
                };
                let scale = scales[(si * orientations.len() + oi) % scales.len()];
                if !scale.is_default() {
                    doc.apply(Command::SetLabelKind {
                        label: id,
                        kind: omnia_doc::LabelKind::Global {
                            shape,
                            orient,
                            scale,
                        },
                    })
                    .unwrap();
                }
            }
        }

        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1200.0), px(800.0)));
        let doc_entity = cx.new(|_| doc);
        let sheet_doc = SheetDocument::new(doc_entity);
        let scope = Rc::new(Scope {
            counting: Cell::new(false),
            allocs: Cell::new(0),
            paints: Cell::new(0),
        });
        let scope_for_host = scope.clone();
        let (host, cx) = cx.add_window_view(move |_, _| Host {
            sheet_doc,
            camera: Camera::new(Pt::ZERO, 1.0, bounds),
            scope: scope_for_host,
        });
        // Warm caches (shaped glyphs + cap SVG sprites + query buffers).
        cx.run_until_parked();
        for _ in 0..2 {
            host.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        assert!(scope.paints.get() >= 2);

        // Measure 10 warm repaints across small camera pans.
        scope.allocs.set(0);
        scope.paints.set(0);
        scope.counting.set(true);
        for step in 1..=10 {
            host.update(cx, |h, cx| {
                h.camera = Camera::new(
                    Pt {
                        x: step * 10_000,
                        y: -step * 5_000,
                    },
                    1.0,
                    bounds,
                );
                cx.notify();
            });
            cx.run_until_parked();
        }
        scope.counting.set(false);
        assert!(scope.paints.get() >= 10, "expected >= 10 warm paints");
        assert_eq!(
            scope.allocs.get(),
            0,
            "B10: warm global-label SheetView paint must make 0 Omnia heap allocations"
        );
    }
}
