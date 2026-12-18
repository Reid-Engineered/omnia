//! Deterministic, capped Home card schematic previews (`UD15`, `D4`, `D5`, `INV6`, `U4.6`).
//!
//! At save/open time, [`PreviewSummary::from_doc`] extracts a canonical summary of at most
//! [`MAX_PREVIEW_PRIMITIVES`] (2,000) part boxes and merged axis-aligned wire runs in world
//! nanometres, ordered deterministically by geometry so insertion or ID order never affects the
//! result. On Home cards, [`HomePreviewElement`] paints those primitives as device-pixel-snapped
//! quads and compiled symbol sprites using `omnia-theme` `stage/ink` on `stage/paper`.

use crate::persist::PersistError;
use gpui::{
    App, Bounds, Element, ElementId, GlobalElementId, Hsla, InspectorElementId, LayoutId,
    PaintQuad, Pixels, Style, Window, fill, relative,
};
use omnia_canvas::{
    camera::BASE_SCALE,
    snap_px::{device_rect, round_device, stroke_device_px_ties_even, to_device},
};
use omnia_doc::{Doc, Pt, Rect, SHEET_LIMIT_NM, Wire};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::{cmp::Reverse, sync::Arc};

/// Maximum combined number of part boxes and wire runs in a [`PreviewSummary`] (`UD15`, `U4.6`).
pub const MAX_PREVIEW_PRIMITIVES: usize = 2_000;

/// K5 wire stroke width in world nanometres (`2.0` logical px at 100% zoom).
const WIRE_WIDTH_NM: f64 = 254_000.0;

/// K9 / D5 LOD box threshold: symbols strictly smaller than 8 logical px draw as one solid quad.
const MIN_SYMBOL_PX: f64 = 8.0;

/// Maximum thumbnail zoom multiplier relative to 100% sheet zoom so tiny schematics stay crisp.
const MAX_THUMBNAIL_ZOOM: f64 = 1.25;

/// World-space axis-aligned rectangle in nanometres (`K1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewBox {
    pub min_x: i32,
    pub min_y: i32,
    pub max_x: i32,
    pub max_y: i32,
}

impl PreviewBox {
    /// Builds a [`PreviewBox`] from a [`Rect`].
    #[inline]
    pub const fn from_rect(rect: Rect) -> Self {
        Self {
            min_x: rect.min.x,
            min_y: rect.min.y,
            max_x: rect.max.x,
            max_y: rect.max.y,
        }
    }

    fn validate_envelope(self, label: &str) -> Result<(), PersistError> {
        if !Pt::in_bounds_coord(self.min_x)
            || !Pt::in_bounds_coord(self.min_y)
            || !Pt::in_bounds_coord(self.max_x)
            || !Pt::in_bounds_coord(self.max_y)
        {
            return Err(PersistError::InvalidRecent(format!(
                "{label} coordinates ({}, {})..({}, {}) lie outside sheet bounds",
                self.min_x, self.min_y, self.max_x, self.max_y
            )));
        }
        if self.min_x > self.max_x || self.min_y > self.max_y {
            return Err(PersistError::InvalidRecent(format!(
                "{label} bounds ({}, {})..({}, {}) are inverted",
                self.min_x, self.min_y, self.max_x, self.max_y
            )));
        }
        Ok(())
    }

    fn validate_part_box(self) -> Result<(), PersistError> {
        if !Pt::in_bounds_coord(self.min_x)
            || !Pt::in_bounds_coord(self.min_y)
            || !Pt::in_bounds_coord(self.max_x)
            || !Pt::in_bounds_coord(self.max_y)
        {
            return Err(PersistError::InvalidRecent(format!(
                "preview box coordinates ({}, {})..({}, {}) lie outside sheet bounds",
                self.min_x, self.min_y, self.max_x, self.max_y
            )));
        }
        if self.min_x >= self.max_x || self.min_y >= self.max_y {
            return Err(PersistError::InvalidRecent(format!(
                "preview box ({}, {})..({}, {}) must have strictly positive area",
                self.min_x, self.min_y, self.max_x, self.max_y
            )));
        }
        Ok(())
    }
}

/// Canonical axis-aligned wire run in world nanometres (`D4`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreviewWire {
    pub vertical: bool,
    pub line: i32,
    pub start: i32,
    pub end: i32,
}

impl PreviewWire {
    /// Normalizes a [`Wire`] into canonical segment order (`start <= end`).
    #[inline]
    pub fn from_wire(wire: Wire) -> Self {
        let vertical = wire.a.x == wire.b.x;
        let (line, a, b) = if vertical {
            (wire.a.x, wire.a.y, wire.b.y)
        } else {
            (wire.a.y, wire.a.x, wire.b.x)
        };
        Self {
            vertical,
            line,
            start: a.min(b),
            end: a.max(b),
        }
    }

    #[inline]
    fn merge(&mut self, next: Self) -> bool {
        if self.vertical != next.vertical || self.line != next.line || next.start > self.end {
            return false;
        }
        self.end = self.end.max(next.end);
        true
    }

    #[inline]
    fn length_nm(self) -> i64 {
        i64::from(self.end) - i64::from(self.start)
    }

    #[inline]
    fn spatial_key(self) -> (i32, i32, i32, i32, bool) {
        if self.vertical {
            (self.start, self.line, self.end, self.line, true)
        } else {
            (self.line, self.start, self.line, self.end, false)
        }
    }

    fn validate(self) -> Result<(), PersistError> {
        if !Pt::in_bounds_coord(self.line)
            || !Pt::in_bounds_coord(self.start)
            || !Pt::in_bounds_coord(self.end)
        {
            return Err(PersistError::InvalidRecent(
                "preview wire coordinates lie outside sheet bounds".to_owned(),
            ));
        }
        if self.start >= self.end {
            return Err(PersistError::InvalidRecent(
                "preview wire must have strictly increasing endpoints".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Artwork placement associated with a canonical preview box (UD15).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewSymbol {
    pub box_index: usize,
    pub symbol: u16,
    pub center: [i32; 2],
    pub side_nm: i32,
    pub matrix: [i32; 4],
}

/// Deterministic, bounded schematic summary stored with [`crate::persist::RecentEntry`] (`UD15`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewSummary {
    /// Optional artwork for boxes; absent in summaries written by older versions.
    #[serde(default)]
    pub symbols: Arc<[PreviewSymbol]>,
    pub bounds: PreviewBox,
    #[serde(with = "boxes_base64")]
    pub boxes: Arc<[PreviewBox]>,
    #[serde(with = "wires_base64")]
    pub wires: Arc<[PreviewWire]>,
}

impl PreviewSummary {
    /// Extracts a deterministic, capped preview summary from `doc`, or `None` if `doc` has no
    /// parts or wires.
    pub fn from_doc(doc: &Doc) -> Option<Self> {
        let mut doc_bounds: Option<Rect> = None;
        let mut boxes = Vec::with_capacity(doc.part_count());
        let library = omnia_symbols::SymbolLibrary::builtin();
        let mut art = Vec::new();

        for (id, part) in doc.parts() {
            if let Some(body) = doc.part_body(id)
                && body.min.x < body.max.x
                && body.min.y < body.max.y
            {
                union_rect(&mut doc_bounds, body);
                let preview_box = PreviewBox::from_rect(body);
                boxes.push(preview_box);
                if let Some(def) = library.try_get(part.symbol) {
                    let mid = omnia_doc::Orient::apply(
                        part.orient,
                        Pt {
                            x: def.bounds.min.x.midpoint(def.bounds.max.x),
                            y: def.bounds.min.y.midpoint(def.bounds.max.y),
                        },
                    );
                    let u = omnia_doc::Orient::apply(part.orient, Pt { x: 1, y: 0 });
                    let v = omnia_doc::Orient::apply(part.orient, Pt { x: 0, y: 1 });
                    art.push((
                        preview_box,
                        PreviewSymbol {
                            box_index: 0,
                            symbol: part.symbol.raw(),
                            center: [part.at.x + mid.x, part.at.y + mid.y],
                            side_nm: def.bounds.max.x - def.bounds.min.x,
                            matrix: [u.x, v.x, u.y, v.y],
                        },
                    ));
                }
            }
            if let Some(pins) = doc.pins(id) {
                for &pin in pins {
                    union_pt(&mut doc_bounds, pin);
                }
            }
        }

        let mut wires = Vec::new();
        for (_, wire) in doc.wires() {
            union_pt(&mut doc_bounds, wire.a);
            union_pt(&mut doc_bounds, wire.b);
            if wire.a != wire.b {
                wires.push(PreviewWire::from_wire(*wire));
            }
        }

        if boxes.is_empty() && wires.is_empty() {
            return None;
        }
        let bounds = PreviewBox::from_rect(doc_bounds?);

        // Canonical geometry sort + collinear wire run merging (D4, insertion-order invariant).
        boxes.sort_unstable_by_key(|b| (b.min_y, b.min_x, b.max_y, b.max_x));
        wires.sort_unstable_by_key(|w| (w.vertical, w.line, w.start, w.end));
        wires.dedup_by(|next, current| current.merge(*next));

        if boxes.len() + wires.len() > MAX_PREVIEW_PRIMITIVES {
            let (cap_boxes, cap_wires) =
                allocate_budget(boxes.len(), wires.len(), MAX_PREVIEW_PRIMITIVES);
            if boxes.len() > cap_boxes {
                boxes = stride_sample(&boxes, cap_boxes);
            }
            if wires.len() > cap_wires {
                wires = select_wires(&mut wires, cap_wires);
            }
        }

        art.sort_unstable_by_key(|(b, s)| {
            (
                b.min_y, b.min_x, b.max_y, b.max_x, s.symbol, s.center, s.matrix,
            )
        });
        let mut art = art.into_iter().peekable();
        let symbols = boxes
            .iter()
            .enumerate()
            .filter_map(|(index, b)| {
                let key = |b: &PreviewBox| (b.min_y, b.min_x, b.max_y, b.max_x);
                while art
                    .peek()
                    .is_some_and(|(candidate, _)| key(candidate) < key(b))
                {
                    art.next();
                }
                if art.peek().is_some_and(|(candidate, _)| candidate == b) {
                    let (_, mut symbol) = art.next()?;
                    symbol.box_index = index;
                    Some(symbol)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        Some(Self {
            symbols: Arc::from(symbols),
            bounds,
            boxes: Arc::from(boxes),
            wires: Arc::from(wires),
        })
    }

    /// Validates bounds, coordinate limits, and the [`MAX_PREVIEW_PRIMITIVES`] cap.
    pub fn validate(&self) -> Result<(), PersistError> {
        self.bounds.validate_envelope("preview bounds")?;
        let library = omnia_symbols::SymbolLibrary::builtin();
        let mut previous = None;
        for symbol in self.symbols.iter() {
            let [a, b, c, d] = symbol.matrix;
            if symbol.box_index >= self.boxes.len()
                || previous.is_some_and(|p| p >= symbol.box_index)
                || library
                    .try_get(omnia_doc::SymbolId(symbol.symbol))
                    .is_none()
                || symbol.side_nm <= 0
                || symbol.side_nm > SHEET_LIMIT_NM
                || !symbol.center.iter().all(|&v| Pt::in_bounds_coord(v))
                || !(-1..=1).contains(&a)
                || !(-1..=1).contains(&b)
                || !(-1..=1).contains(&c)
                || !(-1..=1).contains(&d)
                || a * a + c * c != 1
                || b * b + d * d != 1
                || a * b + c * d != 0
            {
                return Err(PersistError::InvalidRecent("invalid preview symbol".into()));
            }
            previous = Some(symbol.box_index);
        }
        let total = self.boxes.len().saturating_add(self.wires.len());
        if total > MAX_PREVIEW_PRIMITIVES {
            return Err(PersistError::InvalidRecent(format!(
                "preview summary exceeds {MAX_PREVIEW_PRIMITIVES} primitives ({total})"
            )));
        }
        for b in self.boxes.iter() {
            b.validate_part_box()?;
        }
        for w in self.wires.iter() {
            w.validate()?;
        }
        Ok(())
    }

    /// Number of primitives (boxes + wire runs) in this summary.
    pub fn len(&self) -> usize {
        self.boxes.len() + self.wires.len()
    }

    /// Whether this summary has no boxes or wire runs to paint.
    pub fn is_empty(&self) -> bool {
        self.boxes.is_empty() && self.wires.is_empty()
    }

    fn paint_symbols(
        &self,
        bounds: Bounds<Pixels>,
        sf: f32,
        ink: Hsla,
        window: &mut Window,
        cx: &App,
    ) {
        let vw = f64::from(bounds.size.width);
        let vh = f64::from(bounds.size.height);
        if vw <= 2.0 || vh <= 2.0 {
            return;
        }
        let w = (i64::from(self.bounds.max_x) - i64::from(self.bounds.min_x)) as f64;
        let h = (i64::from(self.bounds.max_y) - i64::from(self.bounds.min_y)) as f64;
        let scale = ((vw - 2.0 * (vw * 0.08).clamp(4.0, 14.0)) / w.max(1.0))
            .min((vh - 2.0 * (vh * 0.08).clamp(4.0, 14.0)) / h.max(1.0))
            .min(BASE_SCALE * MAX_THUMBNAIL_ZOOM);
        let world_x = (i64::from(self.bounds.min_x) + i64::from(self.bounds.max_x)) as f64 * 0.5;
        let world_y = (i64::from(self.bounds.min_y) + i64::from(self.bounds.max_y)) as f64 * 0.5;
        let library = omnia_symbols::SymbolLibrary::builtin();
        for symbol in self.symbols.iter() {
            let Some(def) = library.try_get(omnia_doc::SymbolId(symbol.symbol)) else {
                continue;
            };
            let side = f64::from(symbol.side_nm) * scale;
            let x = f64::from(bounds.origin.x)
                + vw * 0.5
                + (f64::from(symbol.center[0]) - world_x) * scale;
            let y = f64::from(bounds.origin.y)
                + vh * 0.5
                + (f64::from(symbol.center[1]) - world_y) * scale;
            let raster = (side * f64::from(sf)).ceil().clamp(1.0, 1024.0) as u32;
            let half = f64::from(raster) / 2.0;
            let left = (x * f64::from(sf) - half).round();
            let top = (y * f64::from(sf) - half).round();
            let ratio = (side * f64::from(sf) / f64::from(raster)) as f32;
            let [a, b, c, d] = symbol.matrix.map(|v| v as f32 * ratio);
            let center_x = (left + half) as f32;
            let center_y = (top + half) as f32;
            let matrix = gpui::TransformationMatrix {
                rotation_scale: [[a, b], [c, d]],
                translation: [
                    x as f32 * sf - a * center_x - b * center_y,
                    y as f32 * sf - c * center_x - d * center_y,
                ],
            };
            let mut svg = Vec::new();
            let stroke = (WIRE_WIDTH_NM / f64::from(symbol.side_nm))
                .max(1.0 / (side * f64::from(sf)).max(1.0));
            def.art
                .write_svg((stroke * f64::from(def.art.view_box_size)) as f32, &mut svg);
            if let Err(error) = window.paint_svg(
                device_rect(left, top, raster, raster, sf),
                format!("home-symbol-{}-{raster}", symbol.symbol).into(),
                Some(&svg),
                matrix,
                ink,
                cx,
            ) {
                eprintln!("Home symbol preview: {error}");
            }
        }
    }

    /// Emits device-pixel-snapped quads representing all wire runs and part boxes (`D4`, `D5`)
    /// fitted into `bounds`, using only the given `ink` colour (`stage/ink`, `INV6`).
    pub fn paint_quads(
        &self,
        bounds: Bounds<Pixels>,
        scale_factor: f32,
        ink: Hsla,
        mut emit: impl FnMut(PaintQuad),
    ) {
        if self.is_empty() || !scale_factor.is_finite() || scale_factor <= 0.0 {
            return;
        }
        let vw = f64::from(bounds.size.width);
        let vh = f64::from(bounds.size.height);
        if !vw.is_finite() || !vh.is_finite() || vw <= 2.0 || vh <= 2.0 {
            return;
        }

        let pad_x = (vw * 0.08).clamp(4.0, 14.0);
        let pad_y = (vh * 0.08).clamp(4.0, 14.0);
        let avail_w = (vw - 2.0 * pad_x).max(1.0);
        let avail_h = (vh - 2.0 * pad_y).max(1.0);

        let w_nm = (i64::from(self.bounds.max_x) - i64::from(self.bounds.min_x)) as f64;
        let h_nm = (i64::from(self.bounds.max_y) - i64::from(self.bounds.min_y)) as f64;
        let fit_scale = match (w_nm > 0.0, h_nm > 0.0) {
            (true, true) => (avail_w / w_nm).min(avail_h / h_nm),
            (true, false) => avail_w / w_nm,
            (false, true) => avail_h / h_nm,
            (false, false) => BASE_SCALE,
        };
        if !fit_scale.is_finite() || fit_scale <= 0.0 {
            return;
        }
        let scale = fit_scale.min(BASE_SCALE * MAX_THUMBNAIL_ZOOM);

        let world_cx = (i64::from(self.bounds.min_x) + i64::from(self.bounds.max_x)) as f64 * 0.5;
        let world_cy = (i64::from(self.bounds.min_y) + i64::from(self.bounds.max_y)) as f64 * 0.5;
        let screen_cx = f64::from(bounds.origin.x) + vw * 0.5;
        let screen_cy = f64::from(bounds.origin.y) + vh * 0.5;
        let map_x = |wx: i32| screen_cx + (f64::from(wx) - world_cx) * scale;
        let map_y = |wy: i32| screen_cy + (f64::from(wy) - world_cy) * scale;

        let wire_width_dev =
            stroke_device_px_ties_even((WIRE_WIDTH_NM * scale).min(2.0), scale_factor);
        let cap = f64::from(wire_width_dev / 2);
        let snap = |logical: f64| round_device(to_device(logical, scale_factor));
        let stroke_start = |logical: f64| {
            round_device(to_device(logical, scale_factor) - f64::from(wire_width_dev) / 2.0)
        };

        for wire in self.wires.iter() {
            if wire.vertical {
                let y0 = snap(map_y(wire.start));
                let y1 = snap(map_y(wire.end));
                let len = (y1 - y0).max(0.0) as u32;
                let rect = device_rect(
                    stroke_start(map_x(wire.line)),
                    y0 - cap,
                    wire_width_dev,
                    len.saturating_add(wire_width_dev),
                    scale_factor,
                );
                emit(fill(rect, ink));
            } else {
                let x0 = snap(map_x(wire.start));
                let x1 = snap(map_x(wire.end));
                let len = (x1 - x0).max(0.0) as u32;
                let rect = device_rect(
                    x0 - cap,
                    stroke_start(map_y(wire.line)),
                    len.saturating_add(wire_width_dev),
                    wire_width_dev,
                    scale_factor,
                );
                emit(fill(rect, ink));
            }
        }

        for (index, b) in self.boxes.iter().enumerate() {
            if self
                .symbols
                .binary_search_by_key(&index, |s| s.box_index)
                .is_ok()
            {
                continue;
            }
            let logical_w = (i64::from(b.max_x) - i64::from(b.min_x)) as f64 * scale;
            let logical_h = (i64::from(b.max_y) - i64::from(b.min_y)) as f64 * scale;
            let x0 = snap(map_x(b.min_x));
            let y0 = snap(map_y(b.min_y));
            let x1 = snap(map_x(b.max_x));
            let y1 = snap(map_y(b.max_y));
            let w_dev = (x1 - x0).max(1.0) as u32;
            let h_dev = (y1 - y0).max(1.0) as u32;

            if logical_w.min(logical_h) < MIN_SYMBOL_PX
                || w_dev <= 2 * wire_width_dev
                || h_dev <= 2 * wire_width_dev
            {
                emit(fill(device_rect(x0, y0, w_dev, h_dev, scale_factor), ink));
            } else {
                let t = wire_width_dev;
                emit(fill(device_rect(x0, y0, w_dev, t, scale_factor), ink));
                emit(fill(
                    device_rect(x0, y0 + f64::from(h_dev - t), w_dev, t, scale_factor),
                    ink,
                ));
                let inner_h = h_dev - 2 * t;
                if inner_h > 0 {
                    emit(fill(
                        device_rect(x0, y0 + f64::from(t), t, inner_h, scale_factor),
                        ink,
                    ));
                    emit(fill(
                        device_rect(
                            x0 + f64::from(w_dev - t),
                            y0 + f64::from(t),
                            t,
                            inner_h,
                            scale_factor,
                        ),
                        ink,
                    ));
                }
            }
        }
    }
}

/// Custom GPUI [`Element`] painting a [`PreviewSummary`] on a Home card (`D4`, `D5`, `INV6`).
pub struct HomePreviewElement {
    summary: PreviewSummary,
    ink: Hsla,
}

impl HomePreviewElement {
    /// Creates a preview element using the theme's `stage/ink` colour.
    pub fn new(summary: PreviewSummary, ink: Hsla) -> Self {
        Self { summary, ink }
    }
}

impl Element for HomePreviewElement {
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
        let sf = window.scale_factor();
        window.paint_layer(|window| {
            self.summary
                .paint_quads(bounds, sf, self.ink, |quad| window.paint_quad(quad));
            self.summary.paint_symbols(bounds, sf, self.ink, window, cx);
        });
    }
}

fn union_rect(acc: &mut Option<Rect>, rect: Rect) {
    *acc = Some(match *acc {
        Some(existing) => existing.union(rect),
        None => rect,
    });
}

fn union_pt(acc: &mut Option<Rect>, pt: Pt) {
    let clamped = Pt {
        x: pt.x.clamp(-SHEET_LIMIT_NM, SHEET_LIMIT_NM),
        y: pt.y.clamp(-SHEET_LIMIT_NM, SHEET_LIMIT_NM),
    };
    union_rect(
        acc,
        Rect {
            min: clamped,
            max: clamped,
        },
    );
}

fn allocate_budget(boxes: usize, wires: usize, limit: usize) -> (usize, usize) {
    let total = boxes + wires;
    if total <= limit {
        return (boxes, wires);
    }
    if boxes == 0 {
        return (0, limit.min(wires));
    }
    if wires == 0 {
        return (limit.min(boxes), 0);
    }
    let mut cap_boxes = ((boxes as u128 * limit as u128) / total as u128) as usize;
    cap_boxes = cap_boxes.clamp(1, (limit - 1).min(boxes));
    let cap_wires = (limit - cap_boxes).min(wires);
    if cap_boxes + cap_wires < limit {
        cap_boxes = (limit - cap_wires).min(boxes);
    }
    (cap_boxes, cap_wires)
}

fn stride_sample<T: Copy>(items: &[T], cap: usize) -> Vec<T> {
    if cap == 0 || items.is_empty() {
        return Vec::new();
    }
    if items.len() <= cap {
        return items.to_vec();
    }
    let len = items.len();
    (0..cap).map(|i| items[(i * len) / cap]).collect()
}

fn select_wires(wires: &mut Vec<PreviewWire>, cap: usize) -> Vec<PreviewWire> {
    if cap == 0 {
        return Vec::new();
    }
    if wires.len() <= cap {
        return std::mem::take(wires);
    }
    // Preserve strictly longest wire runs (up to half the wire budget) so buses and power rails
    // remain visible, then sample the remaining wires uniformly across 2D spatial order.
    wires.sort_unstable_by_key(|w| (Reverse(w.length_nm()), w.vertical, w.line, w.start, w.end));
    let long_budget = cap / 2;
    let split_idx = if long_budget > 0 && long_budget < wires.len() {
        let cutoff = wires[long_budget].length_nm();
        wires[..long_budget].partition_point(|w| w.length_nm() > cutoff)
    } else {
        0
    };
    let mut kept = Vec::with_capacity(cap);
    kept.extend_from_slice(&wires[..split_idx]);
    let rest = &mut wires[split_idx..];
    rest.sort_unstable_by_key(|w| w.spatial_key());
    let remaining = cap - kept.len();
    kept.extend(stride_sample(rest, remaining));
    kept.sort_unstable_by_key(|w| (w.vertical, w.line, w.start, w.end));
    kept
}

// ---- Compact RFC 4648 base64 codecs for RON serialization (`UINV10`, `UB1`) -----------------

const BASE64_ALPHA: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const BASE64_INV: u8 = 0xff;
const BASE64_LUT: [u8; 256] = {
    let mut lut = [BASE64_INV; 256];
    let mut i = 0usize;
    while i < 64 {
        lut[BASE64_ALPHA[i] as usize] = i as u8;
        i += 1;
    }
    lut
};
const BOX_BYTES: usize = 16;
const WIRE_BYTES: usize = 13;

fn encode_base64(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let triple = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(BASE64_ALPHA[((triple >> 18) & 0x3f) as usize] as char);
        out.push(BASE64_ALPHA[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            BASE64_ALPHA[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            BASE64_ALPHA[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[inline]
fn decode_base64_value(byte: u8) -> Option<u8> {
    let v = BASE64_LUT[usize::from(byte)];
    (v != BASE64_INV).then_some(v)
}

/// Validates and streams RFC 4648 base64 directly into fixed-size records without allocating an
/// intermediate `String` or `Vec<u8>` (`UB1`).
fn decode_base64_records<const RECORD_BYTES: usize, T>(
    input: &str,
    max_decoded_bytes: usize,
    len_err: &str,
    mut parse: impl FnMut(&[u8; RECORD_BYTES]) -> Result<T, String>,
) -> Result<Vec<T>, String> {
    const { assert!(RECORD_BYTES > 0 && RECORD_BYTES <= 32) };
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err("preview base64 length must be a multiple of 4".to_owned());
    }
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let pad = if bytes.ends_with(b"==") {
        2
    } else if bytes.ends_with(b"=") {
        1
    } else {
        0
    };
    let decoded_len = (bytes.len() / 4) * 3 - pad;
    if decoded_len > max_decoded_bytes {
        return Err(format!(
            "preview payload exceeds maximum of {max_decoded_bytes} bytes"
        ));
    }
    if !decoded_len.is_multiple_of(RECORD_BYTES) {
        return Err(len_err.to_owned());
    }

    let mut out = Vec::with_capacity(decoded_len / RECORD_BYTES);
    let mut buf = [0u8; 32];
    let mut buf_len = 0usize;
    let mut push_byte = |byte: u8| -> Result<(), String> {
        buf[buf_len] = byte;
        buf_len += 1;
        if buf_len == RECORD_BYTES {
            let record: &[u8; RECORD_BYTES] =
                buf[..RECORD_BYTES].try_into().expect("exact record width");
            out.push(parse(record)?);
            buf_len = 0;
        }
        Ok(())
    };

    let (chunks, _) = bytes.as_chunks::<4>();
    let last_idx = chunks.len() - 1;
    for (idx, chunk) in chunks.iter().enumerate() {
        let a = decode_base64_value(chunk[0]).ok_or("invalid base64 character")?;
        let b = decode_base64_value(chunk[1]).ok_or("invalid base64 character")?;
        let is_last = idx == last_idx;
        let c = if is_last && chunk[2] == b'=' {
            if chunk[3] != b'=' {
                return Err("invalid base64 padding".to_owned());
            }
            if (b & 0x0f) != 0 {
                return Err("non-canonical base64 padding bits".to_owned());
            }
            push_byte((a << 2) | (b >> 4))?;
            continue;
        } else {
            decode_base64_value(chunk[2]).ok_or("invalid base64 character")?
        };
        if is_last && chunk[3] == b'=' {
            if (c & 0x03) != 0 {
                return Err("non-canonical base64 padding bits".to_owned());
            }
            push_byte((a << 2) | (b >> 4))?;
            push_byte((b << 4) | (c >> 2))?;
            continue;
        }
        let d = decode_base64_value(chunk[3]).ok_or("invalid base64 character")?;
        let triple =
            (u32::from(a) << 18) | (u32::from(b) << 12) | (u32::from(c) << 6) | u32::from(d);
        push_byte(((triple >> 16) & 0xff) as u8)?;
        push_byte(((triple >> 8) & 0xff) as u8)?;
        push_byte((triple & 0xff) as u8)?;
    }
    Ok(out)
}

#[cfg(test)]
fn decode_base64(input: &str, max_decoded_bytes: usize) -> Result<Vec<u8>, String> {
    decode_base64_records::<1, u8>(input, max_decoded_bytes, "", |byte| Ok(byte[0]))
}

struct Base64RecordsVisitor<const RECORD_BYTES: usize, T, F> {
    max_decoded_bytes: usize,
    len_err: &'static str,
    parse: F,
    _marker: std::marker::PhantomData<T>,
}

impl<'de, const RECORD_BYTES: usize, T, F> de::Visitor<'de>
    for Base64RecordsVisitor<RECORD_BYTES, T, F>
where
    F: FnMut(&[u8; RECORD_BYTES]) -> Result<T, String>,
{
    type Value = Arc<[T]>;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a base64-encoded preview payload string")
    }

    fn visit_str<E: de::Error>(mut self, v: &str) -> Result<Self::Value, E> {
        let out = decode_base64_records::<RECORD_BYTES, T>(
            v,
            self.max_decoded_bytes,
            self.len_err,
            &mut self.parse,
        )
        .map_err(de::Error::custom)?;
        Ok(Arc::from(out))
    }
}

mod boxes_base64 {
    use super::*;

    pub fn serialize<S: Serializer>(
        boxes: &Arc<[PreviewBox]>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut raw = Vec::with_capacity(boxes.len() * BOX_BYTES);
        for b in boxes.iter() {
            raw.extend_from_slice(&b.min_x.to_le_bytes());
            raw.extend_from_slice(&b.min_y.to_le_bytes());
            raw.extend_from_slice(&b.max_x.to_le_bytes());
            raw.extend_from_slice(&b.max_y.to_le_bytes());
        }
        serializer.serialize_str(&encode_base64(&raw))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Arc<[PreviewBox]>, D::Error> {
        deserializer.deserialize_str(Base64RecordsVisitor::<BOX_BYTES, PreviewBox, _> {
            max_decoded_bytes: MAX_PREVIEW_PRIMITIVES * BOX_BYTES,
            len_err: "invalid preview box byte length",
            parse: |chunk: &[u8; BOX_BYTES]| {
                Ok(PreviewBox {
                    min_x: i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
                    min_y: i32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]),
                    max_x: i32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]),
                    max_y: i32::from_le_bytes([chunk[12], chunk[13], chunk[14], chunk[15]]),
                })
            },
            _marker: std::marker::PhantomData,
        })
    }
}

mod wires_base64 {
    use super::*;

    pub fn serialize<S: Serializer>(
        wires: &Arc<[PreviewWire]>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut raw = Vec::with_capacity(wires.len() * WIRE_BYTES);
        for w in wires.iter() {
            raw.push(u8::from(w.vertical));
            raw.extend_from_slice(&w.line.to_le_bytes());
            raw.extend_from_slice(&w.start.to_le_bytes());
            raw.extend_from_slice(&w.end.to_le_bytes());
        }
        serializer.serialize_str(&encode_base64(&raw))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Arc<[PreviewWire]>, D::Error> {
        deserializer.deserialize_str(Base64RecordsVisitor::<WIRE_BYTES, PreviewWire, _> {
            max_decoded_bytes: MAX_PREVIEW_PRIMITIVES * WIRE_BYTES,
            len_err: "invalid preview wire byte length",
            parse: |chunk: &[u8; WIRE_BYTES]| {
                let vertical = match chunk[0] {
                    0 => false,
                    1 => true,
                    other => return Err(format!("invalid preview wire orientation byte {other}")),
                };
                Ok(PreviewWire {
                    vertical,
                    line: i32::from_le_bytes([chunk[1], chunk[2], chunk[3], chunk[4]]),
                    start: i32::from_le_bytes([chunk[5], chunk[6], chunk[7], chunk[8]]),
                    end: i32::from_le_bytes([chunk[9], chunk[10], chunk[11], chunk[12]]),
                })
            },
            _marker: std::marker::PhantomData,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Hsla, point, px, size};
    use omnia_doc::{Command, GRID_NM, Orient};
    use omnia_symbols::SymbolLibrary;

    fn place_resistor(designator: &str, x_grid: i32, y_grid: i32) -> Command {
        let lib = SymbolLibrary::builtin();
        let symbol = lib.by_name("Resistor-IEEE-Standard").unwrap();
        lib.place_command(
            symbol,
            Pt {
                x: x_grid * GRID_NM,
                y: y_grid * GRID_NM,
            },
            Orient::default(),
            designator.into(),
            "1k".into(),
        )
    }

    #[test]
    fn u4_6_examples_retain_actual_symbols_and_rotations() {
        let library = SymbolLibrary::builtin();
        for template in crate::home::bundled_examples() {
            let doc = crate::files::load_doc_from_bytes(template.bytes, &library).unwrap();
            let summary = PreviewSummary::from_doc(&doc).unwrap();
            summary.validate().unwrap();
            assert_eq!(summary.symbols.len(), doc.part_count());
            for (_, part) in doc.parts() {
                let u = omnia_doc::Orient::apply(part.orient, Pt { x: 1, y: 0 });
                let v = omnia_doc::Orient::apply(part.orient, Pt { x: 0, y: 1 });
                assert!(
                    summary
                        .symbols
                        .iter()
                        .any(|s| s.symbol == part.symbol.raw() && s.matrix == [u.x, v.x, u.y, v.y])
                );
            }
            let encoded = ron::to_string(&summary).unwrap();
            assert_eq!(summary, ron::from_str::<PreviewSummary>(&encoded).unwrap());
        }
    }

    #[test]
    fn empty_doc_produces_no_preview_and_small_doc_preserves_all_primitives() {
        let empty = Doc::new();
        assert!(PreviewSummary::from_doc(&empty).is_none());

        let mut doc = Doc::new();
        doc.apply(place_resistor("R1", 0, 0)).unwrap();
        doc.apply(place_resistor("R2", 8, 0)).unwrap();
        // Two collinear touching horizontal segments plus a vertical branch -> merges into 2 runs.
        doc.apply(Command::AddWires(vec![
            Wire {
                a: Pt {
                    x: 2 * GRID_NM,
                    y: 0,
                },
                b: Pt {
                    x: 4 * GRID_NM,
                    y: 0,
                },
            },
            Wire {
                a: Pt {
                    x: 4 * GRID_NM,
                    y: 0,
                },
                b: Pt {
                    x: 6 * GRID_NM,
                    y: 0,
                },
            },
            Wire {
                a: Pt {
                    x: 4 * GRID_NM,
                    y: 0,
                },
                b: Pt {
                    x: 4 * GRID_NM,
                    y: 4 * GRID_NM,
                },
            },
        ]))
        .unwrap();

        let summary = PreviewSummary::from_doc(&doc).expect("non-empty summary");
        summary.validate().expect("valid summary");
        assert_eq!(summary.boxes.len(), 2);
        assert_eq!(summary.wires.len(), 2);
        assert_eq!(summary.len(), 4);
    }

    #[test]
    fn preview_summary_is_deterministic_across_insertion_orders() {
        let build = |reverse: bool| {
            let mut doc = Doc::new();
            let mut parts = vec![("R1", 0, 0), ("R2", 8, 0), ("R3", 0, 6), ("R4", 8, 6)];
            let mut wires = vec![
                Wire {
                    a: Pt { x: 0, y: 0 },
                    b: Pt {
                        x: 8 * GRID_NM,
                        y: 0,
                    },
                },
                Wire {
                    a: Pt {
                        x: 8 * GRID_NM,
                        y: 0,
                    },
                    b: Pt {
                        x: 8 * GRID_NM,
                        y: 6 * GRID_NM,
                    },
                },
                Wire {
                    a: Pt { x: 0, y: 0 },
                    b: Pt {
                        x: 0,
                        y: 6 * GRID_NM,
                    },
                },
            ];
            if reverse {
                parts.reverse();
                wires.reverse();
            }
            for (des, x, y) in parts {
                doc.apply(place_resistor(des, x, y)).unwrap();
            }
            for w in wires {
                doc.apply(Command::AddWires(vec![w])).unwrap();
            }
            PreviewSummary::from_doc(&doc).unwrap()
        };

        assert_eq!(build(false), build(true));
    }

    #[test]
    fn preview_summary_caps_large_documents_at_2000_and_preserves_long_buses() {
        let mut doc = Doc::new();
        // 1,500 parts + 1,502 wires (3,002 total > 2,000), including 2 long bus wires.
        for i in 0..1_500i32 {
            let x = (i % 50) * 6;
            let y = (i / 50) * 6;
            doc.apply(place_resistor(&format!("R{i}"), x, y)).unwrap();
            doc.apply(Command::AddWires(vec![Wire {
                a: Pt {
                    x: x * GRID_NM,
                    y: (y + 1) * GRID_NM,
                },
                b: Pt {
                    x: (x + 1) * GRID_NM,
                    y: (y + 1) * GRID_NM,
                },
            }]))
            .unwrap();
        }
        let bus_h = PreviewWire {
            vertical: false,
            line: -2 * GRID_NM,
            start: 0,
            end: 300 * GRID_NM,
        };
        let bus_v = PreviewWire {
            vertical: true,
            line: -2 * GRID_NM,
            start: 0,
            end: 180 * GRID_NM,
        };
        doc.apply(Command::AddWires(vec![
            Wire {
                a: Pt {
                    x: bus_h.start,
                    y: bus_h.line,
                },
                b: Pt {
                    x: bus_h.end,
                    y: bus_h.line,
                },
            },
            Wire {
                a: Pt {
                    x: bus_v.line,
                    y: bus_v.start,
                },
                b: Pt {
                    x: bus_v.line,
                    y: bus_v.end,
                },
            },
        ]))
        .unwrap();

        let summary = PreviewSummary::from_doc(&doc).expect("capped summary");
        summary.validate().expect("valid capped summary");
        assert_eq!(summary.len(), MAX_PREVIEW_PRIMITIVES);
        assert!(!summary.boxes.is_empty());
        assert!(!summary.wires.is_empty());
        assert!(summary.wires.contains(&bus_h));
        assert!(summary.wires.contains(&bus_v));
    }

    #[test]
    fn preview_summary_validation_and_base64_reject_invalid_inputs() {
        let mut boxes = Vec::with_capacity(MAX_PREVIEW_PRIMITIVES + 1);
        for i in 0..=MAX_PREVIEW_PRIMITIVES {
            let x = i as i32 * 100;
            boxes.push(PreviewBox {
                min_x: x,
                min_y: 0,
                max_x: x + 50,
                max_y: 50,
            });
        }
        let oversized = PreviewSummary {
            symbols: Arc::from([]),
            bounds: PreviewBox {
                min_x: 0,
                min_y: 0,
                max_x: 300_000,
                max_y: 50,
            },
            boxes: Arc::from(boxes),
            wires: Arc::from([]),
        };
        assert!(oversized.validate().is_err());

        let inverted_wire = PreviewSummary {
            symbols: Arc::from([]),
            bounds: PreviewBox {
                min_x: 0,
                min_y: 0,
                max_x: 100,
                max_y: 100,
            },
            boxes: Arc::from([]),
            wires: Arc::from([PreviewWire {
                vertical: false,
                line: 0,
                start: 100,
                end: 100,
            }]),
        };
        assert!(inverted_wire.validate().is_err());

        assert!(decode_base64("abc", 100).is_err());
        assert!(decode_base64("!!!!", 100).is_err());
        assert!(decode_base64("AB==", 100).is_err()); // non-zero padding bits
    }

    #[test]
    fn paint_quads_snaps_deterministically_and_handles_lod_and_1d_bounds() {
        let ink = Hsla::default();
        let small_bounds = Bounds::new(point(px(12.0), px(20.0)), size(px(340.0), px(152.0)));

        // Single horizontal wire (h_nm == 0) must still produce a valid positive-area quad.
        let line_only = PreviewSummary {
            symbols: Arc::from([]),
            bounds: PreviewBox {
                min_x: 0,
                min_y: 0,
                max_x: 10 * GRID_NM,
                max_y: 0,
            },
            boxes: Arc::from([]),
            wires: Arc::from([PreviewWire {
                vertical: false,
                line: 0,
                start: 0,
                end: 10 * GRID_NM,
            }]),
        };
        let mut line_quads = Vec::new();
        line_only.paint_quads(small_bounds, 1.25, ink, |q| line_quads.push(q.bounds));
        assert_eq!(line_quads.len(), 1);
        assert!(f32::from(line_quads[0].size.width) > 0.0);
        assert!(f32::from(line_quads[0].size.height) > 0.0);

        // Box >= 8 logical px emits 4 outline quads; box < 8 logical px emits 1 solid quad (D5/K9).
        let mut doc = Doc::new();
        doc.apply(place_resistor("R1", 0, 0)).unwrap();
        let mut small_circuit = PreviewSummary::from_doc(&doc).unwrap();
        assert_eq!(small_circuit.symbols.len(), 1);
        let encoded = ron::to_string(&small_circuit).unwrap();
        let decoded: PreviewSummary = ron::from_str(&encoded).unwrap();
        assert_eq!(small_circuit, decoded);
        // New summaries suppress the bounding box in favor of artwork.
        let mut artwork_quads = Vec::new();
        small_circuit.paint_quads(small_bounds, 1.0, ink, |q| artwork_quads.push(q.bounds));
        assert!(artwork_quads.is_empty());
        // Legacy summaries retain the old box fallback.
        small_circuit.symbols = Arc::from([]);
        let mut outline_quads = Vec::new();
        small_circuit.paint_quads(small_bounds, 1.0, ink, |q| outline_quads.push(q.bounds));
        assert_eq!(outline_quads.len(), 4);

        let far_circuit = PreviewSummary {
            symbols: Arc::from([]),
            bounds: PreviewBox {
                min_x: 0,
                min_y: 0,
                max_x: 200 * GRID_NM,
                max_y: 100 * GRID_NM,
            },
            boxes: small_circuit.boxes,
            wires: Arc::from([]),
        };
        let mut lod_quads = Vec::new();
        far_circuit.paint_quads(small_bounds, 1.5, ink, |q| lod_quads.push(q.bounds));
        assert_eq!(lod_quads.len(), 1);
    }

    #[test]
    fn preview_validation_allows_1d_wire_bounds_and_rejects_or_skips_collapsed_part_boxes() {
        use omnia_doc::{Part, PlaceDef, SymbolId};

        // (a) Single horizontal and single vertical wires with 1D bounds pass validation.
        let mut h_doc = Doc::new();
        h_doc
            .apply(Command::AddWires(vec![Wire {
                a: Pt { x: 0, y: GRID_NM },
                b: Pt {
                    x: 4 * GRID_NM,
                    y: GRID_NM,
                },
            }]))
            .unwrap();
        let h_summary = PreviewSummary::from_doc(&h_doc).expect("horizontal wire summary");
        assert_eq!(h_summary.bounds.min_y, h_summary.bounds.max_y);
        assert!(h_summary.bounds.min_x < h_summary.bounds.max_x);
        h_summary
            .validate()
            .expect("1D horizontal wire bounds valid");

        let mut v_doc = Doc::new();
        v_doc
            .apply(Command::AddWires(vec![Wire {
                a: Pt { x: GRID_NM, y: 0 },
                b: Pt {
                    x: GRID_NM,
                    y: 4 * GRID_NM,
                },
            }]))
            .unwrap();
        let v_summary = PreviewSummary::from_doc(&v_doc).expect("vertical wire summary");
        assert_eq!(v_summary.bounds.min_x, v_summary.bounds.max_x);
        assert!(v_summary.bounds.min_y < v_summary.bounds.max_y);
        v_summary.validate().expect("1D vertical wire bounds valid");

        // (b) PreviewSummary::validate rejects zero-width and zero-height boxes in `boxes`.
        let zero_width = PreviewSummary {
            symbols: Arc::from([]),
            bounds: PreviewBox {
                min_x: 0,
                min_y: 0,
                max_x: 100,
                max_y: 100,
            },
            boxes: Arc::from([PreviewBox {
                min_x: 50,
                min_y: 10,
                max_x: 50,
                max_y: 90,
            }]),
            wires: Arc::from([]),
        };
        assert!(zero_width.validate().is_err());

        let zero_height = PreviewSummary {
            symbols: Arc::from([]),
            bounds: PreviewBox {
                min_x: 0,
                min_y: 0,
                max_x: 100,
                max_y: 100,
            },
            boxes: Arc::from([PreviewBox {
                min_x: 10,
                min_y: 50,
                max_x: 90,
                max_y: 50,
            }]),
            wires: Arc::from([]),
        };
        assert!(zero_height.validate().is_err());

        // (c) Collapsed part geometry during `from_doc` skips collapsed boxes and returns `None`
        // when no drawable primitives remain, or a valid wire-only summary when wires exist.
        let collapsed_cmd = |designator: &str, min_x, min_y, max_x, max_y| Command::PlacePart {
            part: Part {
                symbol: SymbolId(0),
                at: Pt::ZERO,
                orient: Orient::default(),
                designator: designator.into(),
                value: "1k".into(),
            },
            local_pins: Vec::new(),
            local_bounds: Rect::new(Pt { x: min_x, y: min_y }, Pt { x: max_x, y: max_y }).unwrap(),
            def: PlaceDef::Unmodelled,
            params: Default::default(),
        };
        let mut only_collapsed = Doc::new();
        only_collapsed
            .apply(collapsed_cmd("U1", 0, 0, 0, GRID_NM))
            .unwrap();
        only_collapsed
            .apply(collapsed_cmd("U2", 0, 0, GRID_NM, 0))
            .unwrap();
        assert!(PreviewSummary::from_doc(&only_collapsed).is_none());

        only_collapsed
            .apply(Command::AddWires(vec![Wire {
                a: Pt { x: 0, y: 0 },
                b: Pt {
                    x: 4 * GRID_NM,
                    y: 0,
                },
            }]))
            .unwrap();
        let with_wire = PreviewSummary::from_doc(&only_collapsed)
            .expect("wire keeps summary valid when parts are collapsed");
        assert!(with_wire.boxes.is_empty());
        assert_eq!(with_wire.wires.len(), 1);
        with_wire
            .validate()
            .expect("collapsed boxes skipped cleanly");
    }

    #[test]
    fn u4_6_base64_visitor_matches_decoder_and_preserves_rejections() {
        let max_summary = PreviewSummary {
            symbols: Arc::from([]),
            bounds: PreviewBox {
                min_x: 0,
                min_y: 0,
                max_x: 20_000_000,
                max_y: 20_000_000,
            },
            boxes: Arc::from(
                (0..1200)
                    .map(|i| PreviewBox {
                        min_x: i * 10_000,
                        min_y: 0,
                        max_x: i * 10_000 + 5_000,
                        max_y: 5_000,
                    })
                    .collect::<Vec<_>>(),
            ),
            wires: Arc::from(
                (0..800)
                    .map(|i| PreviewWire {
                        vertical: i % 2 == 1,
                        line: i * 5_000,
                        start: 0,
                        end: 10_000,
                    })
                    .collect::<Vec<_>>(),
            ),
        };
        let ron_text = ron::to_string(&max_summary).expect("serialize max summary");
        let roundtrip: PreviewSummary = ron::from_str(&ron_text).expect("roundtrip max summary");
        assert_eq!(roundtrip, max_summary);
        roundtrip.validate().expect("valid 2000-primitive summary");

        // Odd byte counts for wires (13 bytes, 26 bytes) exercise both `=` and `==` padding paths.
        let one_wire = PreviewSummary {
            symbols: Arc::from([]),
            bounds: PreviewBox {
                min_x: 0,
                min_y: -1_000,
                max_x: 10_000,
                max_y: 1_000,
            },
            boxes: Arc::from([]),
            wires: Arc::from([PreviewWire {
                vertical: false,
                line: 0,
                start: 0,
                end: 10_000,
            }]),
        };
        let wire_ron = ron::to_string(&one_wire).expect("serialize one wire");
        let decoded_wire: PreviewSummary = ron::from_str(&wire_ron).expect("roundtrip one wire");
        assert_eq!(decoded_wire, one_wire);

        // `decode_base64` shares the streaming decoder and agrees byte-for-byte on encoded payloads.
        let raw_wires: Vec<u8> = [0u8]
            .into_iter()
            .chain(0i32.to_le_bytes())
            .chain(0i32.to_le_bytes())
            .chain(10_000i32.to_le_bytes())
            .collect();
        let encoded_wires = encode_base64(&raw_wires);
        assert_eq!(
            decode_base64(&encoded_wires, WIRE_BYTES).expect("decode_base64"),
            raw_wires
        );

        let empty_ron = "(bounds:(min_x:0,min_y:0,max_x:100,max_y:100),boxes:\"\",wires:\"\")";
        let empty: PreviewSummary = ron::from_str(empty_ron).expect("empty base64");
        assert!(empty.boxes.is_empty());
        assert!(empty.wires.is_empty());

        for bad_boxes in ["abc", "!!!!", "AB=A", "AB==", "AAAA"] {
            let bad = format!(
                "(bounds:(min_x:0,min_y:0,max_x:100,max_y:100),boxes:\"{bad_boxes}\",wires:\"\")"
            );
            assert!(
                ron::from_str::<PreviewSummary>(&bad).is_err(),
                "expected rejection for bad boxes payload {bad_boxes:?}"
            );
        }
        // Wire orientation byte `2` must be rejected by the visitor.
        let bad_orient = encode_base64(&[2, 0, 0, 0, 0, 0, 0, 0, 0, 10, 0, 0, 0]);
        let bad_wire_ron = format!(
            "(bounds:(min_x:0,min_y:0,max_x:100,max_y:100),boxes:\"\",wires:\"{bad_orient}\")"
        );
        assert!(ron::from_str::<PreviewSummary>(&bad_wire_ron).is_err());
    }

    #[gpui::test]
    fn u4_6_paint_quads_and_home_preview_element_paint_layer_stay_deterministic(
        cx: &mut gpui::TestAppContext,
    ) {
        let summary = PreviewSummary {
            symbols: Arc::from([]),
            bounds: PreviewBox {
                min_x: 0,
                min_y: 0,
                max_x: 20_000_000,
                max_y: 20_000_000,
            },
            boxes: Arc::from(
                (0..1000)
                    .map(|i| PreviewBox {
                        min_x: (i % 40) * 400_000,
                        min_y: (i / 40) * 400_000,
                        max_x: (i % 40) * 400_000 + 200_000,
                        max_y: (i / 40) * 400_000 + 200_000,
                    })
                    .collect::<Vec<_>>(),
            ),
            wires: Arc::from(
                (0..1000)
                    .map(|i| PreviewWire {
                        vertical: i % 2 == 0,
                        line: (i % 40) * 400_000,
                        start: 0,
                        end: 10_000_000,
                    })
                    .collect::<Vec<_>>(),
            ),
        };
        let bounds = Bounds::new(point(px(12.0), px(24.0)), size(px(260.0), px(176.0)));
        let ink = Hsla::default();
        let mut first = Vec::new();
        summary.paint_quads(bounds, 1.25, ink, |q| first.push(q.bounds));
        let mut second = Vec::new();
        summary.paint_quads(bounds, 1.25, ink, |q| second.push(q.bounds));
        assert!(!first.is_empty());
        assert_eq!(first, second);

        let (_, vcx) = cx.add_window_view(|_, _| PreviewHarness(summary.clone()));
        vcx.run_until_parked();

        struct PreviewHarness(PreviewSummary);
        impl gpui::Render for PreviewHarness {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                use gpui::IntoElement as _;
                HomePreviewElement::new(self.0.clone(), Hsla::default()).into_any_element()
            }
        }
    }
}
