//! D4/D6/K8/K9/K11/G14/G15: cached horizontal schematic labels with direct glyph emission.
//!
//! Draws part designators, part values, net labels and pin numbers in the sheet's top paint layer:
//! - Typography (K8, Q3): designators and values in Inter SemiBold 17 px (`stage/ink`), stacked on
//!   a shared left edge at a 22 px step (`build-omnia.mjs`); net labels and pin numbers in Inter
//!   Medium 13 px (`stage/ink-secondary`). `Part` currently has a single `value` field (K8's 12 px
//!   secondary value style is reserved for future multi-field parts). Single-pin symbols (such as
//!   ground) intentionally omit pin numbers; multi-pin symbols show every pin number.
//! - Bucketing (K11, D6): logical font sizes are quantised to 0.5 px steps, capped at
//!   [`MAX_FONT_PX`] so the non-evicting glyph atlas stays bounded across K4's zoom range.
//!   Each label caches one [`ShapedLine`] shaped once at its 100%-zoom base size (K8) and
//!   reshapes only when its text changes; on paint, metrics and glyph positions scale linearly to
//!   the active K11 bucket and emit directly at that bucket's font size, so zooming across
//!   buckets or moving across scale factors never reshapes on the hot path. Pin numbers share one
//!   cached line per `(symbol, pin)` across all parts of that symbol.
//! - LOD (K9, D5, T0.6): ordinary text (designators, values, net labels) hides below 6.5 px font
//!   size; pin numbers then stay visible down to K9's 2.5 px pin-number and junction-dot threshold
//!   (31.25% zoom), matching D5's drop order. Visible labels are viewport-culled before enforcing
//!   K9's 700-label per-frame cap, which hides smallest first and breaks equal-size ties by world
//!   geometry `(y, x)` and then lowest id.
//! - Placement: on each `Doc::revision` change (never on steady-state frames), part labels pick a
//!   deterministic clearance-maximising side via local `Doc::query` so labels avoid neighbouring
//!   symbols, wires and rails while keeping warm frames allocation-free (B10).
//! - Direct glyph emission (D4, S5): paints cached glyphs with `Window::paint_glyph` /
//!   `Window::paint_emoji` inside one layer rather than opening a nested layer per label.

use std::{cmp::Reverse, sync::Arc};

use gpui::{
    Bounds, Font, FontWeight, Hsla, Pixels, ShapedLine, SharedString, TextRun, Window, point, px,
};
use omnia_doc::{
    Doc, DocLineage, GRID_NM, Isometry, ItemId, LabelId, Orient, Part, PartId, Pt, Rect,
    SHEET_LIMIT_NM, SymbolId, TextField,
};
use omnia_symbols::{SymbolDef, SymbolLibrary};

use crate::{
    LayerVisibility,
    camera::Camera,
    sheet::{SheetPaintScope, lod},
    snap_px::snap_logical,
};

/// View geometry for [`TextCache::paint_agent_ghost_labels`].
pub(crate) struct GhostLabelView<'a> {
    pub(crate) camera: &'a Camera,
    pub(crate) viewport: Bounds<Pixels>,
    pub(crate) scale_factor: f32,
}

/// Target parameters for [`TextCache::paint_follow_net_labels`] (`W3.6`, `K9`, `B10`).
pub(crate) struct FollowLabelPaint<'a> {
    pub(crate) doc: &'a Doc,
    pub(crate) camera: &'a Camera,
    pub(crate) viewport: Bounds<Pixels>,
    pub(crate) scale_factor: f32,
    pub(crate) affected_labels: &'a [LabelId],
    pub(crate) plan_labels_sorted: &'a [(LabelId, Pt)],
    pub(crate) is_refused: bool,
    pub(crate) moved_ink: Hsla,
    pub(crate) invalid_ink: Hsla,
    pub(crate) sheet_ink: Hsla,
    pub(crate) stationary_ink: Hsla,
    pub(crate) theme: &'static omnia_theme::Theme,
    /// D5 / T8.2: hidden net names paint no follow text and take no cap place.
    pub(crate) layers: LayerVisibility,
    /// Optional cap masks + app context for painting KiCad-style global label flags (`INV7`).
    pub(crate) flag_ctx: Option<(&'a super::symbols::Masks, &'a gpui::App)>,
}

/// Target parameters for [`TextCache::paint_drag_item_labels`] (`T8.1`, `B10`, `INV6`).
pub(crate) struct DragLabelPaint<'a> {
    pub(crate) doc: &'a Doc,
    pub(crate) items: &'a [ItemId],
    pub(crate) transform: Isometry,
    pub(crate) conflict: bool,
    pub(crate) valid_ink: Hsla,
    pub(crate) invalid_ink: Hsla,
    pub(crate) valid_outline: Hsla,
    pub(crate) invalid_outline: Hsla,
    pub(crate) theme: &'static omnia_theme::Theme,
    pub(crate) camera: &'a Camera,
    pub(crate) viewport: Bounds<Pixels>,
    pub(crate) scale_factor: f32,
    /// D5 / T8.2: hidden label kinds paint no drag text.
    pub(crate) layers: LayerVisibility,
    /// Optional cap masks + app context for painting global label flags from the exact same
    /// shaped layout and K9 bucket as their text (`INV7`, `B10`).
    pub(crate) flag_ctx: Option<(&'a super::symbols::Masks, &'a gpui::App)>,
}

/// Target parameters for [`TextCache::paint_paste_item_labels`] (`T8.1`, `B10`, `INV6`).
pub(crate) struct PasteLabelPaint<'a> {
    pub(crate) clip: &'a omnia_doc::Clip,
    pub(crate) at: Pt,
    pub(crate) orient: Orient,
    pub(crate) valid_ink: Hsla,
    pub(crate) invalid_ink: Hsla,
    pub(crate) valid_outline: Hsla,
    pub(crate) invalid_outline: Hsla,
    pub(crate) theme: &'static omnia_theme::Theme,
    pub(crate) camera: &'a Camera,
    pub(crate) viewport: Bounds<Pixels>,
    pub(crate) scale_factor: f32,
    /// D5 / T8.2: hidden label kinds paint no paste text.
    pub(crate) layers: LayerVisibility,
    /// Optional cap masks + app context for painting global label flags from the exact same
    /// shaped layout and K9 bucket as their text (`INV7`, `B10`).
    pub(crate) flag_ctx: Option<(&'a super::symbols::Masks, &'a gpui::App)>,
}

struct FnScope<'a, F: FnMut(&mut dyn FnMut())>(&'a std::cell::RefCell<F>);

impl<F: FnMut(&mut dyn FnMut())> SheetPaintScope for FnScope<'_, F> {
    fn gpui(&self, paint: impl FnOnce()) {
        let mut paint = Some(paint);
        (self.0.borrow_mut())(&mut || {
            if let Some(work) = paint.take() {
                work();
            }
        });
    }
}

#[derive(Clone, Copy)]
struct GlyphEmitView<'a> {
    camera: &'a Camera,
    viewport: Bounds<Pixels>,
    scale_factor: f32,
}

#[derive(Clone, Copy, Debug)]
struct ArtSegment {
    a: (i32, i32),
    b: (i32, i32),
}

#[derive(Clone, Copy, Debug)]
struct ArtSubpath {
    start_seg: u32,
    seg_count: u32,
    closed: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct ArtGeomRange {
    seg_start: u32,
    seg_count: u32,
    sub_start: u32,
    sub_count: u32,
    half_stroke_nm: i32,
}

/// K8/Q3: part designator and value size at 100% zoom, in logical pixels.
pub const PART_LABEL_PX: f64 = 17.0;
/// K8: net label size at 100% zoom, in logical pixels.
pub const NET_LABEL_PX: f64 = 13.0;
/// K8: pin number size at 100% zoom, in logical pixels.
pub const PIN_NUMBER_PX: f64 = 13.0;
const RAIL_MARGIN_PX: f64 = 4.0;
const RAIL_GAP_PX: f64 = 4.0;

/// `build-omnia.mjs` (`lab`): 22 px line step for 17 px stacked designator and value.
const PART_LINE_STEP_RATIO: f64 = 22.0 / 17.0;
/// K3: 1 logical px at 100% zoom in nanometres (2,540,000 / 20).
const PX_TO_NM_100: f64 = GRID_NM as f64 / 20.0;

/// K9: ordinary text hides below this logical font size.
pub const MIN_TEXT_PX: f64 = 6.5;
/// K11: font sizes quantise to 0.5 logical px buckets.
pub const FONT_BUCKET_STEP_PX: f64 = 0.5;
/// K11 (T3.1): upper bound on rasterised logical font size so the non-evicting glyph atlas stays
/// bounded through K4's 3200% zoom sweep.
pub const MAX_FONT_PX: f64 = 128.0;
/// K9 (T0.6): maximum visible labels painted per frame; past this, smallest hide first.
pub const MAX_VISIBLE_LABELS: usize = 700;

/// Quantised K11 font-size bucket stored as exact half-pixel steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct FontBucket {
    pub(super) half_px: u16,
}

impl FontBucket {
    /// Returns the K11 0.5 px bucket for ordinary text, or `None` when hidden by K9 (< 6.5 px).
    pub(super) fn from_logical(logical_px: f64) -> Option<Self> {
        if !logical_px.is_finite() || logical_px < MIN_TEXT_PX {
            return None;
        }
        Self::quantise(logical_px)
    }

    /// Quantises any positive logical font size to the nearest K11 0.5 px step, capped at
    /// [`MAX_FONT_PX`]. Used by pin numbers, which follow K9's 2.5 px pin/junction threshold
    /// rather than the 6.5 px ordinary-text floor (D5).
    pub(super) fn quantise(logical_px: f64) -> Option<Self> {
        if !logical_px.is_finite() || logical_px < FONT_BUCKET_STEP_PX {
            return None;
        }
        let clamped = logical_px.min(MAX_FONT_PX);
        let half_px = (clamped / FONT_BUCKET_STEP_PX).round() as u16;
        debug_assert!(half_px > 0);
        Some(Self { half_px })
    }

    pub(super) fn pixels(self) -> Pixels {
        px(f32::from(self.half_px) * FONT_BUCKET_STEP_PX as f32)
    }
}

/// K9/D5 visibility and K11 bucket for pin numbers at `camera`'s zoom.
///
/// Ordinary text hides below 6.5 px font size first; pin numbers then stay visible down to K9's
/// 2.5 px pin-number and junction-dot threshold (31.25% zoom), hiding together with junctions.
pub(super) fn pin_number_bucket(camera: &Camera) -> Option<FontBucket> {
    lod::junction_diameter(camera)?;
    FontBucket::quantise(PIN_NUMBER_PX * camera.zoom())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
enum LabelKind {
    Designator = 0,
    Value = 1,
    NetLabel = 2,
    PinNumber = 3,
}

/// Deterministic world-space side chosen for a part's stacked designator + value block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
enum LabelPlacement {
    #[default]
    AboveCenter,
    BelowCenter,
    BelowLeft,
    BelowRight,
    AboveRight,
    AboveLeft,
    RightCenter,
    LeftCenter,
    UpperRight,
    LowerRight,
    UpperLeft,
    LowerLeft,
}

#[derive(Clone, Copy, Debug)]
struct Candidate {
    kind: LabelKind,
    bucket: FontBucket,
    world: Pt,
    id: u32,
    extra: u16,
    symbol: SymbolId,
}

/// Deterministic keep-order for K9's visible-label cap: largest font size wins, then equal-size
/// ties break by world geometry `(y, x)` first, then lowest document id (per AGENTS.md), with
/// kind and pin index breaking same-point / same-part ties.
fn priority_key(c: &Candidate) -> (Reverse<u16>, i32, i32, u32, u8, u16) {
    (
        Reverse(c.bucket.half_px),
        c.world.y,
        c.world.x,
        c.id,
        c.kind as u8,
        c.extra,
    )
}

#[derive(Clone, Copy, Debug)]
enum OverlayCandidate {
    Sheet(Candidate),
    Follow {
        id: LabelId,
        at: Pt,
        color: Hsla,
        bucket: FontBucket,
    },
}

fn overlay_priority_key(c: &OverlayCandidate) -> (Reverse<u16>, i32, i32, u32, u8, u16) {
    match *c {
        OverlayCandidate::Sheet(candidate) => priority_key(&candidate),
        OverlayCandidate::Follow { id, at, bucket, .. } => (
            Reverse(bucket.half_px),
            at.y,
            at.x,
            id.0,
            LabelKind::NetLabel as u8,
            0,
        ),
    }
}

/// A candidate ready to draw: line, colour, optional rail background, logical left and baseline.
type ResolvedLabel<'a> = (&'a ShapedLine, Hsla, Option<Hsla>, f64, f64);

struct EmitCtx<'a> {
    doc: &'a Doc,
    camera: &'a Camera,
    viewport: Bounds<Pixels>,
    scale_factor: f32,
    ink: Hsla,
    ink_secondary: Hsla,
    theme: &'static omnia_theme::Theme,
}

#[derive(Debug, Default)]
struct CachedLine {
    /// Prepared single-line display string, updated in `sync()` on `Doc::revision` changes so the
    /// paint hot path never allocates to escape or copy label text (B10).
    display: SharedString,
    /// Line shaped once at its kind's 100%-zoom base size (D6); metrics and glyph offsets scale
    /// linearly to the active K11 bucket on paint.
    line: Option<ShapedLine>,
}

impl CachedLine {
    fn clear(&mut self) {
        self.display = SharedString::default();
        self.line = None;
    }

    fn sync_text(&mut self, raw: &Arc<str>) {
        if raw.is_empty() {
            self.clear();
            return;
        }
        if !self.display.is_empty() && matches_escaped(self.display.as_str(), raw) {
            return;
        }
        self.display = prepare_display(raw);
        self.line = None;
    }

    fn sync_shared_text(&mut self, raw: &SharedString) {
        if raw.is_empty() {
            self.clear();
            return;
        }
        if !self.display.is_empty() && matches_escaped(self.display.as_str(), raw.as_str()) {
            return;
        }
        self.display = if needs_escape(raw.as_str()) {
            escape_single_line(raw.as_str())
        } else {
            raw.clone()
        };
        self.line = None;
    }
}

#[derive(Debug, Default)]
struct PartLines {
    designator: CachedLine,
    value: CachedLine,
    /// `PD6` display text (`Part::value` plus its declared unit when the raw text omits it),
    /// computed once per revision so label metrics and painting use the painted string.
    value_text: SharedString,
    placement: LabelPlacement,
    placed_world: Option<Rect>,
}

impl PartLines {
    fn clear(&mut self) {
        self.designator.clear();
        self.value.clear();
        self.value_text = SharedString::default();
        self.placement = LabelPlacement::default();
        self.placed_world = None;
    }
}

#[derive(Clone, Copy, Debug)]
struct Buckets {
    part: Option<FontBucket>,
    net: Option<FontBucket>,
    pin: Option<FontBucket>,
}

#[derive(Clone, Copy, Debug)]
struct LineMetrics {
    width: f64,
    ascent: f64,
    descent: f64,
    font_size: f64,
}

#[derive(Clone, Copy, Debug)]
struct PartLabelLayout {
    placement: LabelPlacement,
    is_value: bool,
    has_both: bool,
    block_w: f64,
}

/// Hit-test result for an independently interactive part designator or value label.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PartLabelHit {
    pub(crate) part: PartId,
    pub(crate) field: TextField,
    /// Screen-space logical bounding box of the label text.
    pub(crate) screen_bounds: Bounds<Pixels>,
    /// World-space top-left origin of the label text (suitable for anchoring a drag or editor).
    pub(crate) world_origin: Pt,
}

/// Inputs for [`TextCache::query_part_labels_in_rect`] (`WD8`, `D5`, `B10`).
pub(crate) struct PartLabelQuery<'a> {
    pub(crate) doc: &'a Doc,
    pub(crate) camera: &'a Camera,
    pub(crate) world_rect: Rect,
    pub(crate) mode: omnia_doc::prefs::SelectMode,
    pub(crate) scale_factor: f32,
    pub(crate) layers: LayerVisibility,
}

/// Canonical deterministic sort key for a part designator or value label (`PartId`, then field).
#[inline]
pub(crate) fn part_label_sort_key(part: PartId, field: TextField) -> (u32, u8) {
    let field_order = match field {
        TextField::Designator => 0,
        TextField::Value => 1,
        TextField::Label => 2,
    };
    (part.0, field_order)
}

#[inline]
fn is_part_label_hidden(hidden: &[(PartId, TextField)], part: PartId, field: TextField) -> bool {
    let key = part_label_sort_key(part, field);
    hidden
        .binary_search_by_key(&key, |&(p, f)| part_label_sort_key(p, f))
        .is_ok()
}

/// Per-frame inputs for [`TextCache::paint`].
pub(super) struct TextFrame<'a> {
    pub(super) doc: &'a Doc,
    pub(super) parts: &'a [ItemId],
    pub(super) labels: &'a [ItemId],
    pub(super) hidden: &'a [ItemId],
    /// Canonically sorted part designator or value labels hidden on the sheet while dragged in
    /// the overlay.
    pub(super) hidden_part_labels: &'a [(PartId, TextField)],
    pub(super) reserved_follow_labels: usize,
    /// D5 / T8.2: hidden label kinds are dropped before K9's cap and never drawn.
    pub(super) layers: LayerVisibility,
    pub(super) camera: &'a Camera,
    pub(super) viewport: Bounds<Pixels>,
    pub(super) scale_factor: f32,
    pub(super) ink: Hsla,
    pub(super) ink_secondary: Hsla,
    pub(super) theme: &'static omnia_theme::Theme,
}

/// Pre-synced [`TextCache`] built off the UI thread after loading a document (`UB10`, `D8`).
///
/// Computing deterministic part-label placements across a large document runs thousands of
/// spatial queries against `Doc`; preparing the cache on the background executor right after
/// `Doc::load` avoids stalling the first UI-thread paint of a newly opened sheet (`B5`).
#[derive(Debug)]
pub struct PreparedTextCache(pub(super) TextCache);

impl PreparedTextCache {
    /// Computes deterministic display strings, part-label placements, and query overhang bounds
    /// for `doc` at its current `Doc::revision` without touching any window or text system.
    pub fn prepare(doc: &Doc) -> Self {
        let mut cache = TextCache::new();
        cache.sync(doc);
        Self(cache)
    }
}

/// Persistent per-sheet shaped-line cache and reusable candidate buffer (D6, B10).
#[derive(Debug)]
pub(crate) struct TextCache {
    library: Arc<SymbolLibrary>,
    /// Tight symbol-local visual artwork bounds (in nm, including half-stroke margin), indexed by
    /// `SymbolId::index()`, computed once at construction so circular sources and other wide
    /// symbols keep labels cleanly clear of their artwork at every zoom.
    art_bounds: Vec<Rect>,
    /// Precomputed symbol-local SVG stroke segments and closed subpaths indexed by `art_geoms`
    /// so visible body vs label overlap tests need no SVG parsing or allocations (`T8.1`, `K14`).
    art_geoms: Vec<ArtGeomRange>,
    art_segments: Vec<ArtSegment>,
    art_subpaths: Vec<ArtSubpath>,
    pin_offsets: Vec<usize>,
    pin_lines: Vec<CachedLine>,
    part_lines: Vec<PartLines>,
    label_lines: Vec<CachedLine>,
    paste_part_lines: Vec<PartLines>,
    paste_net_lines: Vec<CachedLine>,
    candidates: Vec<Candidate>,
    /// Runner-up sheet label candidates deferred by `SheetView` when follow labels are active so
    /// K9 global priority (`font size`, `(y, x)`, `id`) applies across both layers without
    /// repainting `SheetView` during pointer motion (`W3.6`, `K9`, `INV11`, `B10`).
    sheet_displaced: Vec<Candidate>,
    /// Reusable buffer for combined sheet runner-up + follow-label selection under K9's shared
    /// 700-label cap (`W3.6`, `K9`, `B10`).
    overlay_candidates: Vec<OverlayCandidate>,
    /// Whether the most recent `SheetView` paint hit `MAX_VISIBLE_LABELS` and dropped labels.
    label_cap_truncated: bool,
    /// Reusable buffer for agent-preview ghost labels so warm overlay paints allocate nothing (`A4.3`, `B10`).
    agent_ghost_lines: Vec<CachedLine>,
    /// Count of labels emitted by `SheetView` on its most recent paint (`K9` shared cap, `W3.6`).
    sheet_painted_labels: usize,
    query_buf: Vec<ItemId>,
    rail_pills: Vec<Rect>,
    max_net_chars: usize,
    /// Largest live global-label scale factor (`0.0` when the document has no global labels).
    max_global_label_scale: f64,
    /// Max world-space overhang `(left, right, top, bottom)` of any placed part label beyond the
    /// part's visual body, computed once per revision so edge-crossing labels are never missed.
    max_part_overhang_nm: (i32, i32, i32, i32),
    doc_lineage: Option<DocLineage>,
    doc_revision: Option<u64>,
    semibold: Font,
    medium: Font,
    #[cfg(test)]
    shape_count: u64,
    #[cfg(test)]
    placement_runs: u64,
}

impl TextCache {
    pub(crate) fn new() -> Self {
        let library = SymbolLibrary::builtin();
        let mut art_bounds = Vec::with_capacity(library.len());
        let mut art_geoms = Vec::with_capacity(library.len());
        let mut art_segments = Vec::new();
        let mut art_subpaths = Vec::new();
        for def in library.iter() {
            let (bounds, geom) = parse_symbol_art(def, &mut art_segments, &mut art_subpaths);
            art_bounds.push(bounds);
            art_geoms.push(geom);
        }
        let mut pin_offsets = Vec::with_capacity(library.len());
        let mut pin_lines = Vec::new();
        for def in library.iter() {
            pin_offsets.push(pin_lines.len());
            for pin in def.pins {
                pin_lines.push(CachedLine {
                    display: prepare_static_display(pin.number),
                    line: None,
                });
            }
        }
        let inter = SharedString::new_static("Inter");
        Self {
            library,
            art_bounds,
            art_geoms,
            art_segments,
            art_subpaths,
            pin_offsets,
            pin_lines,
            part_lines: Vec::new(),
            label_lines: Vec::new(),
            paste_part_lines: Vec::new(),
            paste_net_lines: Vec::new(),
            candidates: Vec::with_capacity(MAX_VISIBLE_LABELS * 2),
            sheet_displaced: Vec::with_capacity(MAX_VISIBLE_LABELS),
            overlay_candidates: Vec::with_capacity(MAX_VISIBLE_LABELS * 2),
            label_cap_truncated: false,
            agent_ghost_lines: Vec::new(),
            sheet_painted_labels: 0,
            query_buf: Vec::new(),
            rail_pills: Vec::new(),
            max_net_chars: 0,
            max_global_label_scale: 0.0,
            max_part_overhang_nm: (0, 0, 0, 0),
            doc_lineage: None,
            doc_revision: None,
            semibold: Font {
                weight: FontWeight::SEMIBOLD,
                ..gpui::font(inter.clone())
            },
            medium: Font {
                weight: FontWeight::MEDIUM,
                ..gpui::font(inter)
            },
            #[cfg(test)]
            shape_count: 0,
            #[cfg(test)]
            placement_runs: 0,
        }
    }

    pub(crate) fn is_synced_for(&self, doc: &Doc) -> bool {
        self.doc_revision == Some(doc.revision()) && self.doc_lineage == Some(doc.lineage())
    }

    #[cfg(test)]
    pub(crate) fn placement_runs(&self) -> u64 {
        self.placement_runs
    }

    /// Releases cached `ShapedLine`s for deleted, emptied, or edited items on `Doc::revision`
    /// changes while preserving slot capacity, prepares escaped display strings once per revision,
    /// and computes deterministic part-label placements once per revision (B10).
    fn sync(&mut self, doc: &Doc) {
        let revision = doc.revision();
        let lineage = doc.lineage();
        if self.doc_revision != Some(revision) || self.doc_lineage != Some(lineage) {
            self.doc_revision = Some(revision);
            self.doc_lineage = Some(lineage);
            let total_items = doc.part_count() + doc.wires().count() + doc.labels().count();
            self.query_buf.clear();
            self.query_buf.reserve(total_items);

            let max_part = doc
                .parts()
                .map(|(id, _)| id.0 as usize + 1)
                .max()
                .unwrap_or(0);
            if self.part_lines.len() < max_part {
                self.part_lines.resize_with(max_part, PartLines::default);
            }
            for (idx, slot) in self.part_lines.iter_mut().enumerate() {
                let part_id = PartId(idx as u32);
                match doc.part(part_id) {
                    None => slot.clear(),
                    Some(part) => {
                        let unit = doc.part_value_unit(part_id);
                        let value_text_unchanged = match unit {
                            Some(unit) => {
                                slot.value_text.len() == part.value.len() + unit.len()
                                    && slot.value_text.starts_with(part.value.as_ref())
                                    && slot.value_text.ends_with(unit)
                            }
                            None => slot.value_text.as_str() == part.value.as_ref(),
                        };
                        if !value_text_unchanged {
                            slot.value_text = match unit {
                                Some(unit) => SharedString::from(format!("{}{unit}", part.value)),
                                None => SharedString::from(part.value.clone()),
                            };
                        }
                        let value_text = slot.value_text.clone();
                        slot.designator.sync_text(&part.designator);
                        slot.value.sync_shared_text(&value_text);
                        slot.placed_world = None;
                    }
                }
            }

            let max_label = doc
                .labels()
                .map(|(id, _)| id.0 as usize + 1)
                .max()
                .unwrap_or(0);
            if self.label_lines.len() < max_label {
                self.label_lines.resize_with(max_label, CachedLine::default);
            }
            let mut max_net_chars = 0usize;
            let mut max_global_label_scale = 0.0_f64;
            for (idx, slot) in self.label_lines.iter_mut().enumerate() {
                let lid = LabelId(idx as u32);
                match doc.label(lid) {
                    None => slot.clear(),
                    Some(label) => {
                        slot.sync_text(&label.text);
                        max_net_chars = max_net_chars.max(slot.display.chars().count());
                        if let Some(scale) =
                            doc.label_kind(lid).and_then(omnia_doc::LabelKind::scale)
                        {
                            max_global_label_scale = max_global_label_scale.max(scale.factor());
                        }
                    }
                }
            }
            self.max_net_chars = max_net_chars;
            self.max_global_label_scale = max_global_label_scale;

            self.place_part_labels(doc);
        }
    }

    /// Computes a deterministic clearance-maximising [`LabelPlacement`] for each labeled part once
    /// per document revision using local `Doc::query` checks against neighbouring symbols, wires,
    /// labels, and already-placed sibling part labels.
    fn place_part_labels(&mut self, doc: &Doc) {
        #[cfg(test)]
        {
            self.placement_runs += 1;
        }
        let doc_bounds = document_visual_bounds(doc, &self.library, &self.art_bounds);
        let pad_nm = (4.0 * PX_TO_NM_100).round() as i32;

        self.rail_pills.clear();
        for (part_id, part) in doc.parts() {
            if !part.value.is_empty()
                && self
                    .library
                    .try_get(part.symbol)
                    .is_some_and(|def| def.class == omnia_symbols::SymbolClass::PowerRail)
            {
                let text = self
                    .part_lines
                    .get(part_id.0 as usize)
                    .map_or(part.value.as_ref(), |s| s.value_text.as_str());
                self.rail_pills.push(rail_pill_world_rect(part, text));
            }
        }

        for idx in 0..self.part_lines.len() {
            let part_id = PartId(idx as u32);
            let Some(part) = doc.part(part_id) else {
                continue;
            };
            if part.symbol.index() >= self.library.len()
                || (part.designator.is_empty() && part.value.is_empty())
            {
                self.part_lines[idx].placed_world = None;
                continue;
            }
            let def = self.library.get(part.symbol);
            if def.class == omnia_symbols::SymbolClass::PowerRail && !part.value.is_empty() {
                let pill = rail_pill_world_rect(part, self.part_lines[idx].value_text.as_str());
                self.part_lines[idx].placed_world = Some(pill);
                if part.designator.is_empty() {
                    continue;
                }
            }
            let value_text = self.part_lines[idx].value_text.clone();
            let has_both = !part.designator.is_empty() && !part.value.is_empty();
            let max_chars = flattened_char_len(&part.designator)
                .max(flattened_char_len(value_text.as_str()))
                .max(1);
            let block_w_nm = ((max_chars as f64 * 10.5) * PX_TO_NM_100).round() as i32;
            let block_h_nm = (if has_both { 40.0 } else { 18.0 } * PX_TO_NM_100).round() as i32;

            let candidates = candidate_placements(part, def);
            let mut best = (
                u32::MAX,
                0usize,
                candidates[0],
                Rect {
                    min: part.at,
                    max: part.at,
                },
            );

            for (order, &placement) in candidates.iter().enumerate() {
                let art = self.art_bounds[part.symbol.index()];
                let rect = placement_world_rect(part, def, art, placement, block_w_nm, block_h_nm);
                let query_rect = expand_rect(rect, pad_nm);
                doc.query(query_rect, &mut self.query_buf);

                let mut score = if self
                    .rail_pills
                    .iter()
                    .any(|&pill| rects_overlap(query_rect, pill))
                {
                    1_000
                } else {
                    0u32
                };
                for &item in &self.query_buf {
                    match item {
                        ItemId::Part(other_id) if other_id != part_id => {
                            if let Some(other) = doc.part(other_id)
                                && other.symbol.index() < self.library.len()
                            {
                                let other_def = self.library.get(other.symbol);
                                let other_art = self.art_bounds[other.symbol.index()];
                                let body = part_visual_body(other, other_def, other_art);
                                if rects_overlap(query_rect, body) {
                                    score = score.saturating_add(100);
                                }
                            }
                            if let Some(placed) = self
                                .part_lines
                                .get(other_id.0 as usize)
                                .and_then(|s| s.placed_world)
                                && rects_overlap(query_rect, placed)
                            {
                                score = score.saturating_add(80);
                            }
                        }
                        ItemId::Part(_) => {}
                        ItemId::Wire(wire_id) => {
                            if let Some(wire) = doc.wire(wire_id)
                                && segment_hits_rect(wire.a, wire.b, query_rect)
                            {
                                score = score.saturating_add(50);
                            }
                        }
                        ItemId::Label(label_id) => {
                            if let Some(label) = doc.label(label_id) {
                                let lw = (flattened_char_len(&label.text).max(1) as f64
                                    * 8.0
                                    * PX_TO_NM_100)
                                    .round() as i32;
                                let lh = (14.0 * PX_TO_NM_100).round() as i32;
                                let lrect = Rect {
                                    min: Pt {
                                        x: label.at.x,
                                        y: label.at.y.saturating_sub(lh),
                                    },
                                    max: Pt {
                                        x: label.at.x.saturating_add(lw),
                                        y: label.at.y,
                                    },
                                };
                                if rects_overlap(query_rect, lrect) {
                                    score = score.saturating_add(40);
                                }
                            }
                        }
                    }
                }

                if let Some(bounds) = doc_bounds {
                    if rect.min.x < bounds.min.x {
                        score = score.saturating_add(10);
                    }
                    if rect.max.x > bounds.max.x {
                        score = score.saturating_add(10);
                    }
                    if rect.min.y < bounds.min.y {
                        score = score.saturating_add(10);
                    }
                    if rect.max.y > bounds.max.y {
                        score = score.saturating_add(10);
                    }
                }

                if (score, order) < (best.0, best.1) {
                    best = (score, order, placement, rect);
                    if score == 0 {
                        break;
                    }
                }
            }

            self.part_lines[idx].placement = best.2;
            let mut placed =
                if def.class == omnia_symbols::SymbolClass::PowerRail && !part.value.is_empty() {
                    best.3.union(rail_pill_world_rect(
                        part,
                        self.part_lines[idx].value_text.as_str(),
                    ))
                } else {
                    best.3
                };
            let line_h_nm = (18.0 * PX_TO_NM_100).round() as i32;
            for (field, text) in [
                (
                    TextField::Designator,
                    SharedString::from(part.designator.clone()),
                ),
                (TextField::Value, value_text),
            ] {
                if !text.is_empty()
                    && let Some(off) = doc.part_label_offset(part_id, field)
                {
                    let w_nm = ((flattened_char_len(text.as_str()).max(1) as f64 * 10.5)
                        * PX_TO_NM_100)
                        .round() as i32;
                    let origin = Pt {
                        x: part.at.x.saturating_add(off.x),
                        y: part.at.y.saturating_add(off.y),
                    };
                    let manual_rect = Rect {
                        min: origin,
                        max: Pt {
                            x: origin.x.saturating_add(w_nm),
                            y: origin.y.saturating_add(line_h_nm),
                        },
                    };
                    placed = placed.union(manual_rect);
                }
            }
            self.part_lines[idx].placed_world = Some(placed);
        }

        // Record maximum world overhang of placed part labels beyond each part's visual body so
        // `paint` queries just enough margin around the viewport to never miss edge-crossing text.
        let mut overhang = (0i32, 0i32, 0i32, 0i32);
        for (idx, slot) in self.part_lines.iter().enumerate() {
            let Some(placed) = slot.placed_world else {
                continue;
            };
            let Some(part) = doc.part(PartId(idx as u32)) else {
                continue;
            };
            if part.symbol.index() >= self.library.len() {
                continue;
            }
            let body = part_visual_body(
                part,
                self.library.get(part.symbol),
                self.art_bounds[part.symbol.index()],
            );
            overhang.0 = overhang.0.max(body.min.x.saturating_sub(placed.min.x));
            overhang.1 = overhang.1.max(placed.max.x.saturating_sub(body.max.x));
            overhang.2 = overhang.2.max(body.min.y.saturating_sub(placed.min.y));
            overhang.3 = overhang.3.max(placed.max.y.saturating_sub(body.max.y));
        }
        self.max_part_overhang_nm = overhang;
    }

    /// Computes a viewport query rect expanded by label overhang so long net labels anchored off
    /// the left/bottom edge and part labels extending outside part bounds are still discovered.
    fn expanded_query_area(&self, camera: &Camera, buckets: Buckets) -> Option<Rect> {
        let scale = camera.scale();
        let zoom = camera.zoom();
        let mut left_nm = 0i32;
        let mut right_nm = 0i32;
        let mut top_nm = 0i32;
        let mut bottom_nm = 0i32;

        if let Some(part_bucket) = buckets.part {
            let (ol, or, ot, ob) = self.max_part_overhang_nm;
            // Add a small extra margin for proportional/wide glyphs beyond the placement estimate.
            // Overhang is mirrored when expanding the query box: a label extending RIGHT of a part
            // by `or` can enter the viewport from a part off the LEFT edge, so expand `left_nm` by
            // `or` (and symmetrically `right_nm` by `ol`, `top_nm` by `ob`, `bottom_nm` by `ot`).
            let extra_px = f64::from(part_bucket.pixels()) * 2.0;
            let extra_nm = (extra_px / scale).ceil() as i32;
            if ol > 0 || or > 0 || ot > 0 || ob > 0 {
                left_nm = left_nm.max(or.saturating_add(extra_nm));
                right_nm = right_nm.max(ol.saturating_add(extra_nm));
                top_nm = top_nm.max(ob.saturating_add(extra_nm));
                bottom_nm = bottom_nm.max(ot.saturating_add(extra_nm));
            }
        }
        let max_net_bucket = buckets
            .net
            .into_iter()
            .chain(self.max_global_bucket(zoom))
            .max();
        if let Some(net_bucket) = max_net_bucket
            && self.max_net_chars > 0
        {
            let font_px = f64::from(net_bucket.pixels());
            let flag_extra = if self.max_global_label_scale > 0.0 {
                3.0 * super::global_label::BASE_FLAG_HEIGHT_PX * zoom * self.max_global_label_scale
            } else {
                0.0
            };
            let max_w_px = self.max_net_chars as f64 * font_px * 1.25 + 4.0 * zoom + flag_extra;
            let net_left_nm = (max_w_px / scale).ceil() as i32;
            let net_bottom_nm = ((font_px * 1.3 + flag_extra) / scale).ceil() as i32;
            let net_top_nm = ((font_px * 0.5 + flag_extra) / scale).ceil() as i32;
            left_nm = left_nm.max(net_left_nm);
            if self.max_global_label_scale > 0.0 {
                right_nm = right_nm.max(net_left_nm);
            }
            bottom_nm = bottom_nm.max(net_bottom_nm);
            top_nm = top_nm.max(net_top_nm);
        }
        if left_nm == 0 && right_nm == 0 && top_nm == 0 && bottom_nm == 0 {
            return None;
        }
        let view = camera.visible();
        Some(Rect {
            min: Pt {
                x: view.min.x.saturating_sub(left_nm).max(-SHEET_LIMIT_NM),
                y: view.min.y.saturating_sub(top_nm).max(-SHEET_LIMIT_NM),
            },
            max: Pt {
                x: view.max.x.saturating_add(right_nm).min(SHEET_LIMIT_NM),
                y: view.max.y.saturating_add(bottom_nm).min(SHEET_LIMIT_NM),
            },
        })
    }

    /// Collects viewport-visible label candidates (expanding the index query by label overhang so
    /// edge-crossing net/part labels are never missed), enforces K9's 700-label cap (hiding
    /// smallest first, ties by geometry then id), shapes only cache misses, and emits glyphs
    /// directly inside one paint layer (D4, S5).
    #[cfg(test)]
    pub(super) fn paint(
        &mut self,
        frame: &TextFrame<'_>,
        window: &mut Window,
        scope: &impl SheetPaintScope,
    ) {
        self.paint_with_flags(frame, None, window, scope);
    }

    pub(super) fn paint_with_flags(
        &mut self,
        frame: &TextFrame<'_>,
        flag_ctx: Option<(&super::symbols::Masks, &gpui::App)>,
        window: &mut Window,
        scope: &impl SheetPaintScope,
    ) {
        self.sync(frame.doc);
        self.sheet_displaced.clear();
        self.sheet_painted_labels = 0;

        let buckets = Buckets {
            part: FontBucket::from_logical(PART_LABEL_PX * frame.camera.zoom()),
            net: FontBucket::from_logical(NET_LABEL_PX * frame.camera.zoom()),
            pin: pin_number_bucket(frame.camera),
        };
        if buckets.part.is_none()
            && buckets.net.is_none()
            && self.max_global_bucket(frame.camera.zoom()).is_none()
            && buckets.pin.is_none()
        {
            return;
        }

        if let Some(area) = self.expanded_query_area(frame.camera, buckets) {
            frame.doc.query(area, &mut self.query_buf);
            self.collect_from_query_buf(frame, buckets, window, scope);
        } else {
            self.collect_candidates(frame, buckets, Some(window), scope);
        }
        if self.candidates.is_empty() && self.sheet_displaced.is_empty() {
            return;
        }

        // Shape any cache misses before opening the paint layer (including runner-up candidates
        // deferred to the overlay so warm overlay frames allocate nothing, B10).
        self.shape_missing(frame, window, scope);
        if self.candidates.is_empty() {
            return;
        }

        // Paint all kept labels in one sheet text layer via direct glyph emission (D4, G5, S5).
        let mut emitted = 0usize;
        scope.gpui(|| {
            window.paint_layer(|window| {
                scope.omnia(|| {
                    emitted = self.emit_glyphs(frame, flag_ctx, window, scope);
                });
            });
        });
        self.sheet_painted_labels = emitted;
    }

    /// Paints moved and stationary hidden follow-preview net label text together with any runner-up
    /// sheet label candidates deferred by `SheetView`, enforcing K9's global 700-label cap and
    /// `(font size, y, x, id)` priority across both layers without repainting `SheetView` during
    /// pointer motion (`W3.6`, `K9`, `INV11`, `B10`).
    ///
    /// Culls each follow label by its actual glyph bounding box against `target.viewport` rather
    /// than the marker anchor margin so long labels extending into the viewport remain visible.
    pub(crate) fn paint_follow_net_labels(
        &mut self,
        target: FollowLabelPaint<'_>,
        window: &mut Window,
        mut gpui_call: impl FnMut(&mut dyn FnMut()),
    ) -> usize {
        self.sync(target.doc);
        let budget = MAX_VISIBLE_LABELS.saturating_sub(self.sheet_painted_labels);
        if budget == 0 {
            return 0;
        }
        let zoom = target.camera.zoom();
        let net_bucket =
            FontBucket::from_logical(NET_LABEL_PX * zoom).filter(|_| target.layers.net_names);
        let max_global_bucket = self
            .max_global_bucket(zoom)
            .filter(|_| target.layers.net_names);
        if net_bucket.is_none() && max_global_bucket.is_none() && self.sheet_displaced.is_empty() {
            return 0;
        }

        let gpui_cell = std::cell::RefCell::new(&mut gpui_call);
        let scope = FnScope(&gpui_cell);
        let v_left = f32::from(target.viewport.left());
        let v_right = f32::from(target.viewport.right());
        let v_top = f32::from(target.viewport.top());
        let v_bottom = f32::from(target.viewport.bottom());

        self.overlay_candidates.clear();
        for &c in &self.sheet_displaced {
            self.overlay_candidates.push(OverlayCandidate::Sheet(c));
        }

        if net_bucket.is_some() || max_global_bucket.is_some() {
            let push_visible =
                |cache: &mut Self, id: LabelId, at: Pt, color: Hsla, window: &Window| {
                    let kind = target
                        .doc
                        .label_kind(id)
                        .unwrap_or(omnia_doc::LabelKind::Local);
                    let bucket = match kind {
                        omnia_doc::LabelKind::Local => net_bucket,
                        omnia_doc::LabelKind::Global { scale, .. } => {
                            FontBucket::from_logical(NET_LABEL_PX * scale.factor() * zoom)
                        }
                    };
                    let Some(bucket) = bucket else {
                        return;
                    };
                    cache.ensure_label_slot_shaped(id, color, window, &scope);
                    let Some(line) = cache
                        .label_lines
                        .get(id.0 as usize)
                        .and_then(|s| s.line.as_ref())
                    else {
                        return;
                    };
                    let visible = match kind {
                        omnia_doc::LabelKind::Local => {
                            let anchor = target.camera.world_to_screen(at);
                            let origin_x =
                                snap_logical(anchor.x + 2.0 * zoom, target.scale_factor) as f32;
                            let baseline_y = snap_logical(anchor.y, target.scale_factor) as f32;
                            let scale = font_scale_f32(line, bucket);
                            let top_y = baseline_y - f32::from(line.ascent) * scale;
                            let bottom_y = baseline_y + f32::from(line.descent).max(0.0) * scale;
                            let right_x = origin_x + f32::from(line.width) * scale;
                            !(right_x < v_left
                                || origin_x > v_right
                                || bottom_y < v_top
                                || top_y > v_bottom)
                        }
                        omnia_doc::LabelKind::Global {
                            shape,
                            orient,
                            scale,
                        } => {
                            let m = metrics_from_shaped(line, bucket);
                            let layout = super::global_label::GlobalLabelLayout::compute(
                                at,
                                (m.width, m.ascent, m.descent),
                                shape,
                                orient,
                                scale,
                                target.camera,
                            );
                            layout.intersects_viewport(target.viewport)
                        }
                    };
                    if !visible {
                        return;
                    }
                    if cache.overlay_candidates.len() == MAX_VISIBLE_LABELS * 2 {
                        cache
                            .overlay_candidates
                            .select_nth_unstable_by_key(budget, overlay_priority_key);
                        cache.overlay_candidates.truncate(budget);
                    }
                    cache.overlay_candidates.push(OverlayCandidate::Follow {
                        id,
                        at,
                        color,
                        bucket,
                    });
                };

            if !target.is_refused {
                for &(id, moved_at) in target.plan_labels_sorted {
                    let color = if moved_at.is_in_bounds() {
                        target.moved_ink
                    } else {
                        target.invalid_ink
                    };
                    push_visible(self, id, moved_at, color, window);
                }
            }
            for &id in target.affected_labels {
                if (target.is_refused
                    || target
                        .plan_labels_sorted
                        .binary_search_by_key(&id.0, |(lid, _)| lid.0)
                        .is_err())
                    && let Some(label) = target.doc.label(id)
                {
                    push_visible(self, id, label.at, target.stationary_ink, window);
                }
            }
        }

        if self.overlay_candidates.is_empty() {
            return 0;
        }
        if self.overlay_candidates.len() > budget {
            self.overlay_candidates
                .select_nth_unstable_by_key(budget, overlay_priority_key);
            self.overlay_candidates.truncate(budget);
        }
        // Deterministic paint order regardless of select_nth_unstable partitioning.
        self.overlay_candidates.sort_unstable_by_key(|c| match *c {
            OverlayCandidate::Sheet(c) => (0u8, c.kind as u8, c.id, c.extra),
            OverlayCandidate::Follow { id, .. } => (1u8, LabelKind::NetLabel as u8, id.0, 0),
        });

        let emit_ctx = EmitCtx {
            doc: target.doc,
            camera: target.camera,
            viewport: target.viewport,
            scale_factor: target.scale_factor,
            ink: target.sheet_ink,
            ink_secondary: target.stationary_ink,
            theme: target.theme,
        };
        let view = GlyphEmitView {
            camera: target.camera,
            viewport: target.viewport,
            scale_factor: target.scale_factor,
        };
        let mut emitted = 0usize;
        for &candidate in &self.overlay_candidates {
            match candidate {
                OverlayCandidate::Sheet(c) => {
                    if self.emit_candidate_with_flags(c, &emit_ctx, target.flag_ctx, window, &scope)
                    {
                        emitted += 1;
                    }
                }
                OverlayCandidate::Follow {
                    id,
                    at,
                    color,
                    bucket,
                } => {
                    let Some(line) = self
                        .label_lines
                        .get(id.0 as usize)
                        .and_then(|s| s.line.as_ref())
                    else {
                        continue;
                    };
                    if let Some(omnia_doc::LabelKind::Global {
                        shape,
                        orient,
                        scale,
                    }) = target.doc.label_kind(id)
                    {
                        let m = metrics_from_shaped(line, bucket);
                        let layout = super::global_label::GlobalLabelLayout::compute(
                            at,
                            (m.width, m.ascent, m.descent),
                            shape,
                            orient,
                            scale,
                            target.camera,
                        );
                        if !layout.intersects_viewport(target.viewport) {
                            continue;
                        }
                        if let Some((masks, cx)) = target.flag_ctx {
                            super::global_label::paint_global_label_flag(
                                &layout,
                                super::global_label::FlagPaintStyle {
                                    fill: super::gpui_color(target.theme.stage_instrument_body)
                                        .opacity(0.65),
                                    stroke: color,
                                    scale_factor: target.scale_factor,
                                    draw_anchor_dot: true,
                                },
                                masks,
                                window,
                                cx,
                                &scope,
                            );
                        }
                        if emit_glyph_line(
                            line,
                            bucket,
                            layout.text_origin,
                            (color, None),
                            view,
                            window,
                            &scope,
                        ) {
                            emitted += 1;
                        }
                    } else {
                        emit_shaped_net_label(
                            line,
                            NetLabelStyle {
                                at,
                                color,
                                bucket,
                                camera: target.camera,
                                scale_factor: target.scale_factor,
                            },
                            window,
                            &scope,
                        );
                        emitted += 1;
                    }
                }
            }
        }
        emitted
    }

    /// View geometry for [`Self::paint_agent_ghost_labels`].
    pub(crate) fn paint_agent_ghost_labels<'a>(
        &mut self,
        count: usize,
        labels: impl Iterator<Item = (&'a omnia_doc::Label, Hsla)>,
        view: GhostLabelView<'_>,
        window: &mut Window,
        mut gpui_call: impl FnMut(&mut dyn FnMut()),
    ) {
        let GhostLabelView {
            camera,
            viewport,
            scale_factor,
        } = view;
        if count == 0 {
            return;
        }
        let Some(bucket) = FontBucket::from_logical(NET_LABEL_PX * camera.zoom()) else {
            return;
        };
        if self.agent_ghost_lines.len() < count {
            self.agent_ghost_lines
                .resize_with(count, CachedLine::default);
        }
        let gpui_cell = std::cell::RefCell::new(&mut gpui_call);
        let scope = FnScope(&gpui_cell);
        let zoom = camera.zoom();
        let v_left = f32::from(viewport.left());
        let v_right = f32::from(viewport.right());
        let v_top = f32::from(viewport.top());
        let v_bottom = f32::from(viewport.bottom());

        for (idx, (label, color)) in labels.enumerate() {
            let slot = &mut self.agent_ghost_lines[idx];
            slot.sync_text(&label.text);
            if slot.display.is_empty() {
                continue;
            }
            if shape_slot_if_missing(
                slot,
                NET_LABEL_PX as f32,
                &self.medium,
                color,
                window,
                &scope,
            ) {
                #[cfg(test)]
                {
                    self.shape_count += 1;
                }
            }
            let Some(line) = slot.line.as_ref() else {
                continue;
            };
            let anchor = camera.world_to_screen(label.at);
            let origin_x = snap_logical(anchor.x + 2.0 * zoom, scale_factor) as f32;
            let baseline_y = snap_logical(anchor.y, scale_factor) as f32;
            let scale = font_scale_f32(line, bucket);
            let top_y = baseline_y - f32::from(line.ascent) * scale;
            let bottom_y = baseline_y + f32::from(line.descent).max(0.0) * scale;
            let right_x = origin_x + f32::from(line.width) * scale;
            if right_x < v_left || origin_x > v_right || bottom_y < v_top || top_y > v_bottom {
                continue;
            }
            emit_shaped_net_label(
                line,
                NetLabelStyle {
                    at: label.at,
                    color,
                    bucket,
                    camera,
                    scale_factor,
                },
                window,
                &scope,
            );
        }
    }

    #[cfg(test)]
    pub(crate) fn paint_sheet_for_test(
        &mut self,
        doc: &Doc,
        hidden: &[ItemId],
        reserved_follow_labels: usize,
        view: (&Camera, Bounds<Pixels>),
        inks: (Hsla, Hsla, &'static omnia_theme::Theme),
        window: &mut Window,
    ) -> usize {
        self.paint_sheet_layers_for_test(
            doc,
            (hidden, reserved_follow_labels, LayerVisibility::ALL),
            view,
            inks,
            window,
        )
    }

    #[cfg(test)]
    pub(crate) fn paint_sheet_layers_for_test(
        &mut self,
        doc: &Doc,
        (hidden, reserved_follow_labels, layers): (&[ItemId], usize, LayerVisibility),
        view: (&Camera, Bounds<Pixels>),
        inks: (Hsla, Hsla, &'static omnia_theme::Theme),
        window: &mut Window,
    ) -> usize {
        let mut parts = Vec::new();
        let mut labels = Vec::new();
        for (id, _) in doc.parts() {
            parts.push(ItemId::Part(id));
        }
        for (id, _) in doc.labels() {
            labels.push(ItemId::Label(id));
        }
        let frame = TextFrame {
            doc,
            parts: &parts,
            labels: &labels,
            hidden,
            hidden_part_labels: &[],
            reserved_follow_labels,
            layers,
            camera: view.0,
            viewport: view.1,
            scale_factor: 1.0,
            ink: inks.0,
            ink_secondary: inks.1,
            theme: inks.2,
        };
        self.paint(&frame, window, &());
        self.sheet_painted_labels
    }

    #[cfg(test)]
    pub(crate) fn overlay_winner_summary_for_test(&self) -> (Vec<LabelId>, Vec<LabelId>) {
        let mut follow = Vec::new();
        let mut sheet_net = Vec::new();
        for &c in &self.overlay_candidates {
            match c {
                OverlayCandidate::Follow { id, .. } => follow.push(id),
                OverlayCandidate::Sheet(c) if c.kind == LabelKind::NetLabel => {
                    sheet_net.push(LabelId(c.id));
                }
                OverlayCandidate::Sheet(_) => {}
            }
        }
        (follow, sheet_net)
    }

    #[inline]
    fn max_global_bucket(&self, zoom: f64) -> Option<FontBucket> {
        (self.max_global_label_scale > 0.0)
            .then(|| FontBucket::from_logical(NET_LABEL_PX * self.max_global_label_scale * zoom))
            .flatten()
    }

    fn collect_from_query_buf(
        &mut self,
        frame: &TextFrame<'_>,
        buckets: Buckets,
        window: &Window,
        scope: &impl SheetPaintScope,
    ) {
        self.candidates.clear();
        let any_net_visible =
            buckets.net.is_some() || self.max_global_bucket(frame.camera.zoom()).is_some();
        let len = self.query_buf.len();
        for qi in 0..len {
            let item = self.query_buf[qi];
            if crate::sheet::is_hidden(frame.hidden, item) {
                continue;
            }
            match item {
                ItemId::Part(part_id) if buckets.part.is_some() || buckets.pin.is_some() => {
                    self.collect_part_item(part_id, frame, buckets, Some(window), scope);
                }
                ItemId::Label(label_id) if any_net_visible => {
                    self.collect_label_item(label_id, buckets.net, frame, Some(window), scope);
                }
                _ => {}
            }
        }
        let reserved = if any_net_visible {
            frame.reserved_follow_labels
        } else {
            0
        };
        self.finish_candidates(reserved);
    }

    fn collect_candidates(
        &mut self,
        frame: &TextFrame<'_>,
        buckets: Buckets,
        window: Option<&Window>,
        scope: &impl SheetPaintScope,
    ) {
        self.candidates.clear();

        if buckets.part.is_some() || buckets.pin.is_some() {
            for &item in frame.parts {
                if crate::sheet::is_hidden(frame.hidden, item) {
                    continue;
                }
                let ItemId::Part(part_id) = item else {
                    continue;
                };
                self.collect_part_item(part_id, frame, buckets, window, scope);
            }
        }

        let any_net_visible =
            buckets.net.is_some() || self.max_global_bucket(frame.camera.zoom()).is_some();
        if any_net_visible {
            for &item in frame.labels {
                if crate::sheet::is_hidden(frame.hidden, item) {
                    continue;
                }
                let ItemId::Label(label_id) = item else {
                    continue;
                };
                self.collect_label_item(label_id, buckets.net, frame, window, scope);
            }
        }

        let reserved = if any_net_visible {
            frame.reserved_follow_labels
        } else {
            0
        };
        self.finish_candidates(reserved);
    }

    fn finish_candidates(&mut self, reserved_follow_labels: usize) {
        self.label_cap_truncated = self.candidates.len() > MAX_VISIBLE_LABELS;
        if self.candidates.len() > MAX_VISIBLE_LABELS {
            self.candidates
                .select_nth_unstable_by_key(MAX_VISIBLE_LABELS, priority_key);
            self.candidates.truncate(MAX_VISIBLE_LABELS);
        }
        self.sheet_displaced.clear();
        if reserved_follow_labels > 0
            && self.candidates.len() + reserved_follow_labels > MAX_VISIBLE_LABELS
        {
            let keep = MAX_VISIBLE_LABELS.saturating_sub(reserved_follow_labels);
            if keep > 0 {
                self.candidates
                    .select_nth_unstable_by_key(keep, priority_key);
            }
            self.sheet_displaced
                .extend_from_slice(&self.candidates[keep..]);
            self.candidates.truncate(keep);
        }
        // Deterministic paint order regardless of select_nth_unstable partitioning.
        self.candidates
            .sort_unstable_by_key(|c| (c.kind, c.id, c.extra));
    }

    fn ensure_part_slot_shaped(
        &mut self,
        part_id: PartId,
        is_value: bool,
        ink: Hsla,
        window: &Window,
        scope: &impl SheetPaintScope,
    ) {
        let Some(slots) = self.part_lines.get_mut(part_id.0 as usize) else {
            return;
        };
        let slot = if is_value {
            &mut slots.value
        } else {
            &mut slots.designator
        };
        if shape_slot_if_missing(
            slot,
            PART_LABEL_PX as f32,
            &self.semibold,
            ink,
            window,
            scope,
        ) {
            #[cfg(test)]
            {
                self.shape_count += 1;
            }
        }
    }

    fn ensure_label_slot_shaped(
        &mut self,
        label_id: LabelId,
        ink: Hsla,
        window: &Window,
        scope: &impl SheetPaintScope,
    ) {
        let Some(slot) = self.label_lines.get_mut(label_id.0 as usize) else {
            return;
        };
        if shape_slot_if_missing(slot, NET_LABEL_PX as f32, &self.medium, ink, window, scope) {
            #[cfg(test)]
            {
                self.shape_count += 1;
            }
        }
    }

    fn ensure_pin_slot_shaped(
        &mut self,
        slot_idx: usize,
        ink: Hsla,
        window: &Window,
        scope: &impl SheetPaintScope,
    ) {
        let slot = &mut self.pin_lines[slot_idx];
        if shape_slot_if_missing(slot, PIN_NUMBER_PX as f32, &self.medium, ink, window, scope) {
            #[cfg(test)]
            {
                self.shape_count += 1;
            }
        }
    }

    fn collect_part_item(
        &mut self,
        part_id: PartId,
        frame: &TextFrame<'_>,
        buckets: Buckets,
        window: Option<&Window>,
        scope: &impl SheetPaintScope,
    ) {
        let Some(part) = frame.doc.part(part_id) else {
            return;
        };
        if part.symbol.index() >= self.library.len() {
            return;
        }
        let value_text = self.part_lines.get(part_id.0 as usize).map_or_else(
            || SharedString::from(part.value.clone()),
            |slots| slots.value_text.clone(),
        );
        let has_desig = !part.designator.is_empty()
            && !is_part_label_hidden(frame.hidden_part_labels, part_id, TextField::Designator);
        let has_value = !part.value.is_empty()
            && !is_part_label_hidden(frame.hidden_part_labels, part_id, TextField::Value);
        let full_has_both = !part.designator.is_empty() && !part.value.is_empty();
        // D5 / T8.2: a hidden kind is never a candidate, but its metrics still enter the shared
        // block layout below so a visible sibling keeps its position.
        let show_desig = frame.layers.designators;
        let show_value = frame.layers.values;
        if let Some(bucket) = buckets.part
            && (has_desig || has_value)
            && (show_desig || show_value)
        {
            let slots = self.part_lines.get(part_id.0 as usize);
            let placement = slots.map_or(LabelPlacement::default(), |s| s.placement);
            let has_both = full_has_both;
            let pair_flag = u16::from(has_both);
            let art = self.art_bounds[part.symbol.index()];

            let desig_cached = slots.is_some_and(|s| s.designator.line.is_some());
            let value_cached = slots.is_some_and(|s| s.value.line.is_some());

            // If either field is unshaped and the conservative part-label box straddles a viewport
            // edge, shape before culling so edited or wide strings never get misclassified.
            if let Some(window) = window
                && ((has_desig && !desig_cached) || (has_value && !value_cached))
            {
                let def = self.library.get(part.symbol);
                let desig_c = has_desig.then(|| {
                    conservative_metrics(slots.map(|s| &s.designator), &part.designator, bucket)
                });
                let value_c = has_value.then(|| {
                    conservative_metrics(slots.map(|s| &s.value), value_text.as_str(), bucket)
                });
                let block_w_c = desig_c
                    .map_or(0.0, |m| m.width)
                    .max(value_c.map_or(0.0, |m| m.width));
                let mut any_intersects = false;
                let mut all_strictly_inside = true;
                for (is_value, opt_m) in [(false, desig_c), (true, value_c)] {
                    let Some(m) = opt_m else {
                        continue;
                    };
                    let layout = PartLabelLayout {
                        placement,
                        is_value,
                        has_both,
                        block_w: block_w_c,
                    };
                    let field = if is_value {
                        TextField::Value
                    } else {
                        TextField::Designator
                    };
                    let (lx, by) = part_label_origin(
                        frame.doc.part_label_offset(part_id, field),
                        part,
                        def,
                        art,
                        layout,
                        m,
                        frame.camera,
                    );
                    let hits =
                        label_intersects_viewport(lx, by, m, frame.scale_factor, frame.viewport);
                    let inside = label_strictly_inside_viewport(
                        lx,
                        by,
                        m,
                        frame.scale_factor,
                        frame.viewport,
                    );
                    any_intersects |= hits;
                    all_strictly_inside &= inside;
                }
                if !any_intersects {
                    // Definitely outside viewport; skip part text without shaping.
                    if let Some(pin_bucket) = buckets.pin {
                        self.collect_part_pins(part_id, pin_bucket, frame, Some(window), scope);
                    }
                    return;
                }
                if !all_strictly_inside {
                    if has_desig {
                        self.ensure_part_slot_shaped(part_id, false, frame.ink, window, scope);
                    }
                    if has_value {
                        self.ensure_part_slot_shaped(part_id, true, frame.ink, window, scope);
                    }
                }
            }

            let def = self.library.get(part.symbol);
            let slots = self.part_lines.get(part_id.0 as usize);
            let desig_m = has_desig
                .then(|| line_metrics(slots.map(|s| &s.designator), &part.designator, bucket));
            let value_m = has_value
                .then(|| line_metrics(slots.map(|s| &s.value), value_text.as_str(), bucket));
            let block_w = desig_m
                .map_or(0.0, |m| m.width)
                .max(value_m.map_or(0.0, |m| m.width));

            if show_desig && let Some(m) = desig_m {
                let layout = PartLabelLayout {
                    placement,
                    is_value: false,
                    has_both,
                    block_w,
                };
                let (left_x, baseline_y) = part_label_origin(
                    frame.doc.part_label_offset(part_id, TextField::Designator),
                    part,
                    def,
                    art,
                    layout,
                    m,
                    frame.camera,
                );
                if label_intersects_viewport(
                    left_x,
                    baseline_y,
                    m,
                    frame.scale_factor,
                    frame.viewport,
                ) {
                    push_candidate(
                        &mut self.candidates,
                        Candidate {
                            kind: LabelKind::Designator,
                            bucket,
                            world: part.at,
                            id: part_id.0,
                            extra: pair_flag,
                            symbol: part.symbol,
                        },
                    );
                }
            }
            if show_value && let Some(m) = value_m {
                let layout = PartLabelLayout {
                    placement,
                    is_value: true,
                    has_both,
                    block_w,
                };
                let (left_x, baseline_y) = part_label_origin(
                    frame.doc.part_label_offset(part_id, TextField::Value),
                    part,
                    def,
                    art,
                    layout,
                    m,
                    frame.camera,
                );
                if label_intersects_viewport(
                    left_x,
                    baseline_y,
                    m,
                    frame.scale_factor,
                    frame.viewport,
                ) {
                    push_candidate(
                        &mut self.candidates,
                        Candidate {
                            kind: LabelKind::Value,
                            bucket,
                            world: part.at,
                            id: part_id.0,
                            extra: pair_flag,
                            symbol: part.symbol,
                        },
                    );
                }
            }
        }
        if let Some(bucket) = buckets.pin {
            self.collect_part_pins(part_id, bucket, frame, window, scope);
        }
    }

    fn pin_origin(
        &self,
        part: &Part,
        def: &SymbolDef,
        pin: Pt,
        metrics: LineMetrics,
        camera: &Camera,
    ) -> (f64, f64) {
        let (mut x, y) = pin_number_origin(part, def, pin, metrics, camera);
        loop {
            let next_x = self
                .rail_pills
                .iter()
                .filter_map(|pill| {
                    let min = camera.world_to_screen(pill.min);
                    let max = camera.world_to_screen(pill.max);
                    (x < max.x
                        && x + metrics.width > min.x
                        && y - metrics.ascent < max.y
                        && y + metrics.descent > min.y)
                        .then_some(max.x + RAIL_GAP_PX * camera.zoom())
                })
                .fold(x, f64::max);
            if next_x == x {
                return (x, y);
            }
            x = next_x;
        }
    }

    fn collect_part_pins(
        &mut self,
        part_id: PartId,
        bucket: FontBucket,
        frame: &TextFrame<'_>,
        window: Option<&Window>,
        scope: &impl SheetPaintScope,
    ) {
        if !frame.layers.pin_numbers {
            return;
        }
        let Some(part) = frame.doc.part(part_id) else {
            return;
        };
        if part.symbol.index() >= self.library.len() {
            return;
        }
        let pin_count = self.library.get(part.symbol).pins.len();
        if pin_count <= 1 {
            return;
        }
        let pin_base = self.pin_offsets[part.symbol.index()];
        for pin_idx in 0..pin_count {
            let (pin_number, pin_at) = {
                let pin = &self.library.get(part.symbol).pins[pin_idx];
                (pin.number, pin.at)
            };
            if pin_number.is_empty() {
                continue;
            }
            let slot_idx = pin_base + pin_idx;
            let cached = self.pin_lines[slot_idx].line.is_some();
            if let Some(window) = window
                && !cached
            {
                let def = self.library.get(part.symbol);
                let cm = conservative_metrics(Some(&self.pin_lines[slot_idx]), pin_number, bucket);
                let (lx, by) = self.pin_origin(part, def, pin_at, cm, frame.camera);
                if !label_intersects_viewport(lx, by, cm, frame.scale_factor, frame.viewport) {
                    continue;
                }
                if !label_strictly_inside_viewport(lx, by, cm, frame.scale_factor, frame.viewport) {
                    self.ensure_pin_slot_shaped(slot_idx, frame.ink_secondary, window, scope);
                }
            }
            let def = self.library.get(part.symbol);
            let m = line_metrics(Some(&self.pin_lines[slot_idx]), pin_number, bucket);
            let (left_x, baseline_y) = self.pin_origin(part, def, pin_at, m, frame.camera);
            if !label_intersects_viewport(left_x, baseline_y, m, frame.scale_factor, frame.viewport)
            {
                continue;
            }
            let pin_world = part.at + part.orient.apply(pin_at);
            push_candidate(
                &mut self.candidates,
                Candidate {
                    kind: LabelKind::PinNumber,
                    bucket,
                    world: pin_world,
                    id: part_id.0,
                    extra: pin_idx as u16,
                    symbol: part.symbol,
                },
            );
        }
    }

    fn collect_label_item(
        &mut self,
        label_id: LabelId,
        net_bucket: Option<FontBucket>,
        frame: &TextFrame<'_>,
        window: Option<&Window>,
        scope: &impl SheetPaintScope,
    ) {
        if !frame.layers.net_names {
            return;
        }
        let Some(label) = frame.doc.label(label_id) else {
            return;
        };
        if label.text.is_empty() {
            return;
        }
        if let Some(omnia_doc::LabelKind::Global {
            shape,
            orient,
            scale,
        }) = frame.doc.label_kind(label_id)
        {
            let Some(bucket) =
                FontBucket::from_logical(NET_LABEL_PX * scale.factor() * frame.camera.zoom())
            else {
                return;
            };
            let cached = self
                .label_lines
                .get(label_id.0 as usize)
                .is_some_and(|s| s.line.is_some());
            if let Some(window) = window
                && !cached
            {
                let cm = conservative_metrics(
                    self.label_lines.get(label_id.0 as usize),
                    &label.text,
                    bucket,
                );
                let conservative_layout = super::global_label::GlobalLabelLayout::compute(
                    label.at,
                    (cm.width, cm.ascent, cm.descent),
                    shape,
                    orient,
                    scale,
                    frame.camera,
                );
                if !conservative_layout.intersects_viewport(frame.viewport) {
                    return;
                }
                self.ensure_label_slot_shaped(label_id, frame.ink, window, scope);
            }
            let metrics = if let Some(line) = self
                .label_lines
                .get(label_id.0 as usize)
                .and_then(|s| s.line.as_ref())
            {
                let m = metrics_from_shaped(line, bucket);
                (m.width, m.ascent, m.descent)
            } else {
                let eff_zoom = frame.camera.zoom() * scale.factor();
                (
                    super::global_label::estimate_text_width_px(&label.text, eff_zoom),
                    super::global_label::FALLBACK_ASCENT_PX * eff_zoom,
                    super::global_label::FALLBACK_DESCENT_PX * eff_zoom,
                )
            };
            let layout = super::global_label::GlobalLabelLayout::compute(
                label.at,
                metrics,
                shape,
                orient,
                scale,
                frame.camera,
            );
            if !layout.intersects_viewport(frame.viewport) {
                return;
            }
            push_candidate(
                &mut self.candidates,
                Candidate {
                    kind: LabelKind::NetLabel,
                    bucket,
                    world: label.at,
                    id: label_id.0,
                    extra: 0,
                    symbol: SymbolId(0),
                },
            );
            return;
        }
        let Some(bucket) = net_bucket else {
            return;
        };
        let anchor = frame.camera.world_to_screen(label.at);
        let left_x = anchor.x + 2.0 * frame.camera.zoom();
        let baseline_y = anchor.y;
        let cached = self
            .label_lines
            .get(label_id.0 as usize)
            .is_some_and(|s| s.line.is_some());
        if let Some(window) = window
            && !cached
        {
            let cm = conservative_metrics(
                self.label_lines.get(label_id.0 as usize),
                &label.text,
                bucket,
            );
            if !label_intersects_viewport(
                left_x,
                baseline_y,
                cm,
                frame.scale_factor,
                frame.viewport,
            ) {
                return;
            }
            if !label_strictly_inside_viewport(
                left_x,
                baseline_y,
                cm,
                frame.scale_factor,
                frame.viewport,
            ) {
                self.ensure_label_slot_shaped(label_id, frame.ink_secondary, window, scope);
            }
        }
        let m = line_metrics(
            self.label_lines.get(label_id.0 as usize),
            &label.text,
            bucket,
        );
        if !label_intersects_viewport(left_x, baseline_y, m, frame.scale_factor, frame.viewport) {
            return;
        }
        push_candidate(
            &mut self.candidates,
            Candidate {
                kind: LabelKind::NetLabel,
                bucket,
                world: label.at,
                id: label_id.0,
                extra: 0,
                symbol: SymbolId(0),
            },
        );
    }

    fn shape_candidate(
        &mut self,
        c: Candidate,
        frame: &TextFrame<'_>,
        window: &Window,
        scope: &impl SheetPaintScope,
    ) {
        match c.kind {
            LabelKind::Designator | LabelKind::Value => {
                let is_value = c.kind == LabelKind::Value;
                self.ensure_part_slot_shaped(PartId(c.id), is_value, frame.ink, window, scope);
                // D5 / T8.2: the shared block width reads both lines, so a hidden sibling is
                // shaped too and the visible label lands where it does with every layer on.
                let sibling_hidden = if is_value {
                    !frame.layers.designators
                } else {
                    !frame.layers.values
                };
                if c.extra != 0 && sibling_hidden {
                    self.ensure_part_slot_shaped(PartId(c.id), !is_value, frame.ink, window, scope);
                }
            }
            LabelKind::NetLabel => {
                self.ensure_label_slot_shaped(LabelId(c.id), frame.ink_secondary, window, scope);
            }
            LabelKind::PinNumber => {
                let slot_idx = self.pin_offsets[c.symbol.index()] + usize::from(c.extra);
                self.ensure_pin_slot_shaped(slot_idx, frame.ink_secondary, window, scope);
            }
        }
    }

    fn shape_missing(
        &mut self,
        frame: &TextFrame<'_>,
        window: &Window,
        scope: &impl SheetPaintScope,
    ) {
        for index in 0..self.candidates.len() {
            let c = self.candidates[index];
            self.shape_candidate(c, frame, window, scope);
        }
        for index in 0..self.sheet_displaced.len() {
            let c = self.sheet_displaced[index];
            self.shape_candidate(c, frame, window, scope);
        }
    }

    fn emit_glyphs(
        &self,
        frame: &TextFrame<'_>,
        flag_ctx: Option<(&super::symbols::Masks, &gpui::App)>,
        window: &mut Window,
        scope: &impl SheetPaintScope,
    ) -> usize {
        let ctx = EmitCtx {
            doc: frame.doc,
            camera: frame.camera,
            viewport: frame.viewport,
            scale_factor: frame.scale_factor,
            ink: frame.ink,
            ink_secondary: frame.ink_secondary,
            theme: frame.theme,
        };
        let mut emitted = 0usize;
        for &c in &self.candidates {
            if self.emit_candidate_with_flags(c, &ctx, flag_ctx, window, scope) {
                emitted += 1;
            }
        }
        emitted
    }

    fn emit_candidate_with_flags(
        &self,
        c: Candidate,
        ctx: &EmitCtx<'_>,
        flag_ctx: Option<(&super::symbols::Masks, &gpui::App)>,
        window: &mut Window,
        scope: &impl SheetPaintScope,
    ) -> bool {
        let view = GlyphEmitView {
            camera: ctx.camera,
            viewport: ctx.viewport,
            scale_factor: ctx.scale_factor,
        };
        if c.kind == LabelKind::NetLabel
            && let Some(omnia_doc::LabelKind::Global {
                shape,
                orient,
                scale,
            }) = ctx.doc.label_kind(LabelId(c.id))
            && let Some(label) = ctx.doc.label(LabelId(c.id))
            && let Some(line) = self
                .label_lines
                .get(c.id as usize)
                .and_then(|s| s.line.as_ref())
        {
            let m = metrics_from_shaped(line, c.bucket);
            let layout = super::global_label::GlobalLabelLayout::compute(
                label.at,
                (m.width, m.ascent, m.descent),
                shape,
                orient,
                scale,
                ctx.camera,
            );
            if !layout.intersects_viewport(ctx.viewport) {
                return false;
            }
            if let Some((masks, cx)) = flag_ctx {
                super::global_label::paint_global_label_flag(
                    &layout,
                    super::global_label::FlagPaintStyle {
                        fill: super::gpui_color(ctx.theme.stage_instrument_body),
                        stroke: ctx.ink,
                        scale_factor: ctx.scale_factor,
                        draw_anchor_dot: true,
                    },
                    masks,
                    window,
                    cx,
                    scope,
                );
            }
            return emit_glyph_line(
                line,
                c.bucket,
                layout.text_origin,
                (ctx.ink, None),
                view,
                window,
                scope,
            );
        }
        let Some((line, color, rail_bg, left_x, baseline_y)) = self.resolve_candidate(c, ctx)
        else {
            return false;
        };
        emit_glyph_line(
            line,
            c.bucket,
            (left_x, baseline_y),
            (color, rail_bg),
            view,
            window,
            scope,
        )
    }

    /// Computes screen-space [`super::global_label::GlobalLabelLayout`] for a live global label
    /// using cached shaped metrics when available (or conservative fallback metrics otherwise).
    /// Returns `None` when net labels are below the minimum readable zoom bucket (`< 50%` zoom,
    /// where `SheetView` does not paint flags).
    pub(crate) fn global_label_layout(
        &self,
        doc: &Doc,
        id: LabelId,
        camera: &Camera,
    ) -> Option<super::global_label::GlobalLabelLayout> {
        let label = doc.label(id)?;
        let omnia_doc::LabelKind::Global {
            shape,
            orient,
            scale,
        } = doc.label_kind(id)?
        else {
            return None;
        };
        let eff_zoom = camera.zoom() * scale.factor();
        let bucket = FontBucket::from_logical(NET_LABEL_PX * eff_zoom)?;
        let metrics = if let Some(line) = self
            .label_lines
            .get(id.0 as usize)
            .and_then(|s| s.line.as_ref())
        {
            let m = metrics_from_shaped(line, bucket);
            (m.width, m.ascent, m.descent)
        } else {
            (
                super::global_label::estimate_text_width_px(&label.text, eff_zoom),
                super::global_label::FALLBACK_ASCENT_PX * eff_zoom,
                super::global_label::FALLBACK_DESCENT_PX * eff_zoom,
            )
        };
        Some(super::global_label::GlobalLabelLayout::compute(
            label.at, metrics, shape, orient, scale, camera,
        ))
    }

    /// Hit-tests visible global labels at `screen_pos` (logical px), checking their full flag
    /// outline box. Skips labels that are invisible at the current zoom or dropped by the K9
    /// visible-label cap. Reuses `query_buf` so warm calls allocate nothing (`B10`, `D5`).
    pub(crate) fn hit_test_global_label(
        &mut self,
        doc: &Doc,
        camera: &Camera,
        screen_pos: gpui::Point<f64>,
        layers: LayerVisibility,
    ) -> Option<LabelId> {
        if !layers.net_names || !doc.has_global_labels() {
            return None;
        }
        self.sync(doc);
        let zoom = camera.zoom();
        let max_scale = self.max_global_label_scale.max(1.0);
        // Below K9's minimum font bucket even for the largest global label, no flag is drawn.
        FontBucket::from_logical(NET_LABEL_PX * max_scale * zoom)?;
        let world = camera.screen_to_world(screen_pos);
        let max_chars = self.max_net_chars.max(16) as f64;
        let reach_px = max_chars * NET_LABEL_PX * max_scale * zoom * 1.25
            + 3.0 * super::global_label::BASE_FLAG_HEIGHT_PX * max_scale * zoom;
        let reach_nm = (reach_px / camera.scale()).ceil() as i32;
        let limit = i64::from(SHEET_LIMIT_NM);
        let coord = |v: i32, delta: i64| (i64::from(v) + delta).clamp(-limit, limit) as i32;
        doc.query(
            Rect {
                min: Pt {
                    x: coord(world.x, -i64::from(reach_nm)),
                    y: coord(world.y, -i64::from(reach_nm)),
                },
                max: Pt {
                    x: coord(world.x, i64::from(reach_nm)),
                    y: coord(world.y, i64::from(reach_nm)),
                },
            },
            &mut self.query_buf,
        );
        let mut best: Option<(f64, u32, LabelId)> = None;
        for &item in &self.query_buf {
            let ItemId::Label(id) = item else {
                continue;
            };
            let Some(layout) = self.global_label_layout(doc, id, camera) else {
                continue;
            };
            if !layout.contains_screen_point(screen_pos, 2.0) {
                continue;
            }
            if self.label_cap_truncated
                && !self
                    .candidates
                    .iter()
                    .any(|c| c.kind == LabelKind::NetLabel && c.id == id.0)
            {
                continue;
            }
            let center = layout.center();
            let dx = screen_pos.x - center.x;
            let dy = screen_pos.y - center.y;
            let dist_sq = dx * dx + dy * dy;
            let replace = best.is_none_or(|(bd, bid, _)| {
                dist_sq.total_cmp(&bd).then_with(|| id.0.cmp(&bid)).is_lt()
            });
            if replace {
                best = Some((dist_sq, id.0, id));
            }
        }
        best.map(|(_, _, id)| id)
    }

    /// The shaped line, colours and logical `(left, baseline)` origin `emit_candidate` draws `c`
    /// at, or `None` when it has nothing to draw.
    fn resolve_candidate(&self, c: Candidate, ctx: &EmitCtx<'_>) -> Option<ResolvedLabel<'_>> {
        let zoom = ctx.camera.zoom();
        let mut rail_bg = None;
        let (line, color, left_x, baseline_y) = match c.kind {
            LabelKind::Designator | LabelKind::Value => {
                let part = ctx.doc.part(PartId(c.id))?;
                let slots = self.part_lines.get(c.id as usize)?;
                let is_value = c.kind == LabelKind::Value;
                let slot = if is_value {
                    &slots.value
                } else {
                    &slots.designator
                };
                let line = slot.line.as_ref()?;
                let def = self.library.get(part.symbol);
                let art = self.art_bounds[part.symbol.index()];
                let (desig_w, value_w) = part_slot_widths(part, slots, c.bucket);
                let m = metrics_from_shaped(line, c.bucket);
                let layout = PartLabelLayout {
                    placement: slots.placement,
                    is_value,
                    has_both: c.extra != 0,
                    block_w: desig_w.max(value_w),
                };
                let field = if is_value {
                    TextField::Value
                } else {
                    TextField::Designator
                };
                let (left_x, baseline_y) = part_label_origin(
                    ctx.doc.part_label_offset(PartId(c.id), field),
                    part,
                    def,
                    art,
                    layout,
                    m,
                    ctx.camera,
                );
                let rail = layout.is_value && def.class == omnia_symbols::SymbolClass::PowerRail;
                let color = if rail {
                    rail_bg = Some(super::gpui_color(ctx.theme.stage_tag_bg));
                    super::gpui_color(ctx.theme.stage_tag_text)
                } else {
                    ctx.ink
                };
                (line, color, left_x, baseline_y)
            }
            LabelKind::NetLabel => {
                let label = ctx.doc.label(LabelId(c.id))?;
                let line = self
                    .label_lines
                    .get(c.id as usize)
                    .and_then(|s| s.line.as_ref())?;
                let anchor = ctx.camera.world_to_screen(label.at);
                (line, ctx.ink_secondary, anchor.x + 2.0 * zoom, anchor.y)
            }
            LabelKind::PinNumber => {
                let part = ctx.doc.part(PartId(c.id))?;
                let pin_idx = usize::from(c.extra);
                let slot_idx = self.pin_offsets[c.symbol.index()] + pin_idx;
                let line = self.pin_lines[slot_idx].line.as_ref()?;
                let def = self.library.get(part.symbol);
                let (left_x, baseline_y) = self.pin_origin(
                    part,
                    def,
                    def.pins[pin_idx].at,
                    metrics_from_shaped(line, c.bucket),
                    ctx.camera,
                );
                let ink = if def.class == omnia_symbols::SymbolClass::Instrument {
                    super::gpui_color(if pin_idx == 0 {
                        ctx.theme.probe_a
                    } else {
                        ctx.theme.probe_b
                    })
                } else {
                    ctx.ink_secondary
                };
                (line, ink, left_x, baseline_y)
            }
        };
        Some((line, color, rail_bg, left_x, baseline_y))
    }

    /// World rect that must be queried to find every part whose designator or value label can
    /// intersect `rect`: `rect` expanded by the recorded label overhang (mirrored, as in
    /// [`Self::expanded_query_area`]) plus a small glyph-width margin.
    fn label_rect_query_area(&self, rect: Rect, camera: &Camera, bucket: FontBucket) -> Rect {
        let (ol, or, ot, ob) = self.max_part_overhang_nm;
        let extra_nm = (f64::from(bucket.pixels()) * 2.0 / camera.scale()).ceil() as i32;
        let limit = i64::from(SHEET_LIMIT_NM);
        let coord = |v: i32, delta: i64| (i64::from(v) + delta).clamp(-limit, limit) as i32;
        let grow = |overhang: i32| i64::from(overhang) + i64::from(extra_nm);
        Rect {
            min: Pt {
                x: coord(rect.min.x, -grow(or)),
                y: coord(rect.min.y, -grow(ob)),
            },
            max: Pt {
                x: coord(rect.max.x, grow(ol)),
                y: coord(rect.max.y, grow(ot)),
            },
        }
    }

    /// World rect that must be queried to find every part whose designator or value label can
    /// contain world point `world`: the point expanded by the recorded label overhang (mirrored,
    /// as in [`Self::expanded_query_area`]) plus a small glyph-width margin. Its size depends only
    /// on the largest overhang, never on the viewport or the number of visible parts.
    fn label_pointer_query_area(&self, world: Pt, camera: &Camera, bucket: FontBucket) -> Rect {
        self.label_rect_query_area(
            Rect {
                min: world,
                max: world,
            },
            camera,
            bucket,
        )
    }

    /// Returns canonically sorted `(PartId, TextField)` labels whose visible screen-space boxes
    /// match `query.world_rect` under `query.mode` (`SelectMode::Intersecting` or
    /// `SelectMode::Enclosed`, WD8). Excludes fixed power-rail value pills, empty text, hidden
    /// layers (`D5`), and zoom levels where part labels are hidden by LOD. Allocates nothing once
    /// `out` and `self.query_buf` have capacity (`B10`).
    pub(crate) fn query_part_labels_in_rect(
        &mut self,
        query: &PartLabelQuery<'_>,
        out: &mut Vec<(PartId, TextField)>,
    ) {
        let PartLabelQuery {
            doc,
            camera,
            world_rect,
            mode,
            scale_factor,
            layers,
        } = *query;
        out.clear();
        if !layers.designators && !layers.values {
            return;
        }
        self.sync(doc);
        let Some(bucket) = FontBucket::from_logical(PART_LABEL_PX * camera.zoom()) else {
            return;
        };
        let area = Rect {
            min: Pt {
                x: world_rect.min.x.min(world_rect.max.x),
                y: world_rect.min.y.min(world_rect.max.y),
            },
            max: Pt {
                x: world_rect.min.x.max(world_rect.max.x),
                y: world_rect.min.y.max(world_rect.max.y),
            },
        };
        let p0 = camera.world_to_screen(area.min);
        let p1 = camera.world_to_screen(area.max);
        let band_left = p0.x.min(p1.x);
        let band_right = p0.x.max(p1.x);
        let band_top = p0.y.min(p1.y);
        let band_bottom = p0.y.max(p1.y);

        let query_area = self.label_rect_query_area(area, camera, bucket);
        doc.query(query_area, &mut self.query_buf);

        for qi in 0..self.query_buf.len() {
            let ItemId::Part(part_id) = self.query_buf[qi] else {
                continue;
            };
            let Some(part) = doc.part(part_id) else {
                continue;
            };
            if part.symbol.index() >= self.library.len() {
                continue;
            }
            let def = self.library.get(part.symbol);
            for field in [TextField::Designator, TextField::Value] {
                if field == TextField::Value && def.class == omnia_symbols::SymbolClass::PowerRail {
                    continue;
                }
                let shown = match field {
                    TextField::Designator => layers.designators,
                    _ => layers.values,
                };
                if !shown {
                    continue;
                }
                let Some((bounds, _)) =
                    self.compute_part_label_box(doc, part_id, field, bucket, camera, scale_factor)
                else {
                    continue;
                };
                let left = f64::from(bounds.left());
                let right = f64::from(bounds.right());
                let top = f64::from(bounds.top());
                let bottom = f64::from(bounds.bottom());
                let matched = match mode {
                    omnia_doc::prefs::SelectMode::Intersecting => {
                        left <= band_right
                            && right >= band_left
                            && top <= band_bottom
                            && bottom >= band_top
                    }
                    omnia_doc::prefs::SelectMode::Enclosed => {
                        left >= band_left
                            && right <= band_right
                            && top >= band_top
                            && bottom <= band_bottom
                    }
                };
                if matched {
                    out.push((part_id, field));
                }
            }
        }
        out.sort_unstable_by_key(|&(p, f)| part_label_sort_key(p, f));
        out.dedup();
    }

    /// Hit-tests part designator and value labels at `screen_pos` (logical px).
    ///
    /// A label is hit only when the pointer is inside its own text box (no tolerance inflation).
    /// A pin or wire within `priority_radius_nm` of the pointer keeps priority, so no label is
    /// returned there. Overlapping labels resolve by pointer distance to the box centre, then
    /// lowest part id, then field. Only parts near the pointer are queried (`B10`): the query
    /// rect is the pointer expanded by the label overhang, and it reuses `query_buf`, so a warm
    /// call allocates nothing. Excludes fixed power-rail value pills.
    /// Hit-tests interactive part designator and value labels at `screen_pos`.
    ///
    /// Uses exact screen-space glyph bounds (`K14`, no padding), breaks ties by pointer distance to
    /// box centre and then lowest `PartId` / field, and honours K14 priority: when `prefer_label`
    /// is `false`, any pin or wire within `priority_radius_nm` OR any part's visible stroke/closed
    /// body beats overlapping label text. When `prefer_label` is `true` (`Ctrl` / `Cmd` override),
    /// the overlapping label stays selectable/draggable directly. Reuses `query_buf` so warm calls
    /// allocate nothing (`B10`). Excludes fixed power-rail value pills. A label on a layer that
    /// `layers` hides is never hit (`D5`, `T8.2`).
    pub(crate) fn hit_test_part_label(
        &mut self,
        doc: &Doc,
        camera: &Camera,
        screen_pos: gpui::Point<f64>,
        scale_factor: f32,
        priority_radius_nm: i32,
        (prefer_label, layers): (bool, LayerVisibility),
    ) -> Option<PartLabelHit> {
        if !layers.designators && !layers.values {
            return None;
        }
        self.sync(doc);
        let bucket = FontBucket::from_logical(PART_LABEL_PX * camera.zoom())?;
        let world = camera.screen_to_world(screen_pos);
        let area = self.label_pointer_query_area(world, camera, bucket);
        doc.query(area, &mut self.query_buf);

        // (distance to box centre squared, part id, field) is the deterministic tie-break key.
        let mut best: Option<(f64, PartLabelHit)> = None;
        for qi in 0..self.query_buf.len() {
            let ItemId::Part(part_id) = self.query_buf[qi] else {
                continue;
            };
            let Some(part) = doc.part(part_id) else {
                continue;
            };
            if part.symbol.index() >= self.library.len() {
                continue;
            }
            let def = self.library.get(part.symbol);
            for field in [TextField::Designator, TextField::Value] {
                if field == TextField::Value && def.class == omnia_symbols::SymbolClass::PowerRail {
                    continue;
                }
                // D5 / K14 / T8.2: a label on a hidden layer is never hit.
                let shown = match field {
                    TextField::Designator => layers.designators,
                    _ => layers.values,
                };
                if !shown {
                    continue;
                }
                let Some((bounds, world_origin)) =
                    self.compute_part_label_box(doc, part_id, field, bucket, camera, scale_factor)
                else {
                    continue;
                };
                let inside = screen_pos.x >= f64::from(bounds.left())
                    && screen_pos.x <= f64::from(bounds.right())
                    && screen_pos.y >= f64::from(bounds.top())
                    && screen_pos.y <= f64::from(bounds.bottom());
                if !inside {
                    continue;
                }
                let center = bounds.center();
                let dx = screen_pos.x - f64::from(center.x);
                let dy = screen_pos.y - f64::from(center.y);
                let distance_sq = dx * dx + dy * dy;
                let candidate = PartLabelHit {
                    part: part_id,
                    field,
                    screen_bounds: bounds,
                    world_origin,
                };
                let replace = best.is_none_or(|(prev_distance, prev)| {
                    distance_sq
                        .total_cmp(&prev_distance)
                        .then_with(|| candidate.part.0.cmp(&prev.part.0))
                        .then_with(|| (candidate.field as u8).cmp(&(prev.field as u8)))
                        .is_lt()
                });
                if replace {
                    best = Some((distance_sq, candidate));
                }
            }
        }
        let (_, hit) = best?;
        if !prefer_label
            && (self.pin_or_wire_near(doc, world, priority_radius_nm)
                || self.part_visible_body_near(doc, world, camera))
        {
            return None;
        }
        Some(hit)
    }

    /// Returns whether `world` hits any part's visible symbol stroke, closed interior polygon,
    /// filled instrument body, or power-rail value pill (`T8.1`, `K14`, `B10`). Reuses `query_buf`.
    fn part_visible_body_near(&mut self, doc: &Doc, world: Pt, camera: &Camera) -> bool {
        let extra_tol_nm = (3.4 / camera.scale()).min(3.4 * PX_TO_NM_100).round() as i64;
        let query_pad_nm = (2.0 * PX_TO_NM_100).round() as i64 + extra_tol_nm;
        if self
            .rail_pills
            .iter()
            .any(|&pill| point_near_rect(world, pill, query_pad_nm))
        {
            return true;
        }
        let limit = i64::from(SHEET_LIMIT_NM);
        let coord = |v: i32, delta: i64| (i64::from(v) + delta).clamp(-limit, limit) as i32;
        doc.query(
            Rect {
                min: Pt {
                    x: coord(world.x, -query_pad_nm),
                    y: coord(world.y, -query_pad_nm),
                },
                max: Pt {
                    x: coord(world.x, query_pad_nm),
                    y: coord(world.y, query_pad_nm),
                },
            },
            &mut self.query_buf,
        );
        self.query_buf.iter().any(|&item| {
            let ItemId::Part(id) = item else {
                return false;
            };
            let Some(part) = doc.part(id) else {
                return false;
            };
            if part.symbol.index() >= self.library.len() {
                return false;
            }
            let Some(dx) = world.x.checked_sub(part.at.x) else {
                return false;
            };
            let Some(dy) = world.y.checked_sub(part.at.y) else {
                return false;
            };
            let local = part.orient.inverse().apply(Pt { x: dx, y: dy });
            let def = self.library.get(part.symbol);
            if def.class == omnia_symbols::SymbolClass::Instrument {
                return point_near_rect(local, def.bounds, query_pad_nm);
            }
            let geom = self.art_geoms[part.symbol.index()];
            let tol_nm = i64::from(geom.half_stroke_nm).max(PX_TO_NM_100 as i64) + extra_tol_nm;
            let tol_sq = i128::from(tol_nm) * i128::from(tol_nm);
            let segs = &self.art_segments
                [geom.seg_start as usize..(geom.seg_start + geom.seg_count) as usize];
            if segs
                .iter()
                .any(|seg| point_segment_within_sq(local, seg.a, seg.b, tol_sq))
            {
                return true;
            }
            let subs = &self.art_subpaths
                [geom.sub_start as usize..(geom.sub_start + geom.sub_count) as usize];
            subs.iter().any(|sub| {
                sub.closed
                    && point_in_closed_subpath(
                        local,
                        &self.art_segments
                            [sub.start_seg as usize..(sub.start_seg + sub.seg_count) as usize],
                    )
            })
        })
    }

    /// Returns whether any pin or wire lies within `radius_nm` of `world` (inclusive, Euclidean).
    /// Reuses `query_buf`.
    fn pin_or_wire_near(&mut self, doc: &Doc, world: Pt, radius_nm: i32) -> bool {
        let radius = i64::from(radius_nm.max(0));
        let limit = i64::from(SHEET_LIMIT_NM);
        let coord = |v: i32, delta: i64| (i64::from(v) + delta).clamp(-limit, limit) as i32;
        doc.query(
            Rect {
                min: Pt {
                    x: coord(world.x, -radius),
                    y: coord(world.y, -radius),
                },
                max: Pt {
                    x: coord(world.x, radius),
                    y: coord(world.y, radius),
                },
            },
            &mut self.query_buf,
        );
        let radius_sq = radius * radius;
        self.query_buf.iter().any(|&item| match item {
            ItemId::Part(id) => doc
                .pins(id)
                .is_some_and(|pins| pins.iter().any(|&pin| world.distance_sq(pin) <= radius_sq)),
            ItemId::Wire(id) => doc.wire(id).is_some_and(|wire| {
                let nearest = Pt {
                    x: world
                        .x
                        .clamp(wire.a.x.min(wire.b.x), wire.a.x.max(wire.b.x)),
                    y: world
                        .y
                        .clamp(wire.a.y.min(wire.b.y), wire.a.y.max(wire.b.y)),
                };
                world.distance_sq(nearest) <= radius_sq
            }),
            ItemId::Label(_) => false,
        })
    }

    /// Returns the tight visible artwork bounds of `part_id` in world nm (from the symbol's
    /// stroked/filled SVG artwork bounds including half-stroke margin, falling back to `def.bounds`
    /// for instruments or symbols without SVG artwork).
    pub(crate) fn part_artwork_bounds(&self, doc: &Doc, part_id: PartId) -> Option<Rect> {
        let part = doc.part(part_id)?;
        if part.symbol.index() >= self.library.len() {
            return None;
        }
        let def = self.library.get(part.symbol);
        let local = if def.class == omnia_symbols::SymbolClass::Instrument {
            def.bounds
        } else {
            self.art_bounds[part.symbol.index()]
        };
        let (min_x, max_x, min_y, max_y) = oriented_rect_nm(part, local);
        Some(Rect {
            min: Pt {
                x: part.at.x.saturating_add(min_x),
                y: part.at.y.saturating_add(min_y),
            },
            max: Pt {
                x: part.at.x.saturating_add(max_x),
                y: part.at.y.saturating_add(max_y),
            },
        })
    }

    /// Returns the screen-space bounds and world top-left origin for a part's designator or value
    /// label at the current camera zoom, or `None` when empty or hidden by LOD.
    pub(crate) fn part_label_screen_bounds(
        &mut self,
        doc: &Doc,
        part_id: PartId,
        field: TextField,
        camera: &Camera,
        scale_factor: f32,
    ) -> Option<(Bounds<Pixels>, Pt)> {
        self.sync(doc);
        let bucket = FontBucket::from_logical(PART_LABEL_PX * camera.zoom())?;
        self.compute_part_label_box(doc, part_id, field, bucket, camera, scale_factor)
    }

    fn compute_part_label_box(
        &self,
        doc: &Doc,
        part_id: PartId,
        field: TextField,
        bucket: FontBucket,
        camera: &Camera,
        scale_factor: f32,
    ) -> Option<(Bounds<Pixels>, Pt)> {
        let part = doc.part(part_id)?;
        if part.symbol.index() >= self.library.len() {
            return None;
        }
        let is_value = match field {
            TextField::Designator => false,
            TextField::Value => true,
            TextField::Label => return None,
        };
        let slots = self.part_lines.get(part_id.0 as usize);
        let value_text = slots.map_or(part.value.as_ref(), |s| s.value_text.as_str());
        let text = if is_value {
            value_text
        } else {
            part.designator.as_ref()
        };
        if text.is_empty() {
            return None;
        }
        let def = self.library.get(part.symbol);
        let art = self.art_bounds[part.symbol.index()];
        let placement = slots.map_or(LabelPlacement::default(), |s| s.placement);
        let has_both = !part.designator.is_empty() && !part.value.is_empty();
        let desig_w = if part.designator.is_empty() {
            0.0
        } else {
            line_metrics(slots.map(|s| &s.designator), &part.designator, bucket).width
        };
        let value_w = if part.value.is_empty() {
            0.0
        } else {
            line_metrics(slots.map(|s| &s.value), value_text, bucket).width
        };
        let m = line_metrics(
            slots.map(|s| if is_value { &s.value } else { &s.designator }),
            text,
            bucket,
        );
        let layout = PartLabelLayout {
            placement,
            is_value,
            has_both,
            block_w: desig_w.max(value_w),
        };
        let (left_x, baseline_y) = part_label_origin(
            doc.part_label_offset(part_id, field),
            part,
            def,
            art,
            layout,
            m,
            camera,
        );
        let origin_x = snap_logical(left_x, scale_factor) as f32;
        let baseline_y_snapped = snap_logical(baseline_y, scale_factor) as f32;
        let top_y = baseline_y_snapped - m.ascent as f32;
        let bottom_y = baseline_y_snapped + m.descent as f32;
        let right_x = origin_x + m.width as f32;
        let bounds = Bounds::from_corners(
            point(px(origin_x), px(top_y)),
            point(px(right_x), px(bottom_y)),
        );
        let world_origin = doc
            .part_label_offset(part_id, field)
            .map(|off| Pt {
                x: part.at.x.saturating_add(off.x),
                y: part.at.y.saturating_add(off.y),
            })
            .unwrap_or_else(|| camera.screen_to_world(point(left_x, baseline_y - m.ascent)));
        Some((bounds, world_origin))
    }

    #[cfg(test)]
    pub(crate) fn preview_part_label_screen_bounds(
        &mut self,
        doc: &Doc,
        part_id: PartId,
        field: TextField,
        transform: Isometry,
        camera: &Camera,
        scale_factor: f32,
    ) -> Option<Bounds<Pixels>> {
        self.sync(doc);
        let bucket = FontBucket::from_logical(PART_LABEL_PX * camera.zoom())?;
        let part = doc.part(part_id)?;
        if part.symbol.index() >= self.library.len() {
            return None;
        }
        let is_value = match field {
            TextField::Designator => false,
            TextField::Value => true,
            TextField::Label => return None,
        };
        let slots = self.part_lines.get(part_id.0 as usize);
        let text = if is_value {
            slots.map_or(part.value.as_ref(), |s| s.value_text.as_str())
        } else {
            part.designator.as_ref()
        };
        if text.is_empty() {
            return None;
        }
        let (moved_at, _) = transform_pt_clamped(transform, part.at);
        let by = isometry_orient(transform);
        let moved_part = Part {
            at: moved_at,
            orient: part.orient.then(by),
            ..part.clone()
        };
        let def = self.library.get(part.symbol);
        let art = self.art_bounds[part.symbol.index()];
        let settled = slots.map_or(LabelPlacement::default(), |s| s.placement);
        let placement = preview_placement(settled, part.orient, &moved_part, def, by);
        let (desig_w, value_w) = match slots {
            Some(s) => part_slot_widths(&moved_part, s, bucket),
            None => (
                line_metrics(None, &part.designator, bucket).width,
                line_metrics(None, &part.value, bucket).width,
            ),
        };
        let m = line_metrics(
            slots.map(|s| if is_value { &s.value } else { &s.designator }),
            text,
            bucket,
        );
        let layout = PartLabelLayout {
            placement,
            is_value,
            has_both: !part.designator.is_empty() && !part.value.is_empty(),
            block_w: desig_w.max(value_w),
        };
        let manual_offset = doc.part_label_offset(part_id, field).map(|o| by.apply(o));
        let (left_x, baseline_y) =
            part_label_origin(manual_offset, &moved_part, def, art, layout, m, camera);
        let origin_x = snap_logical(left_x, scale_factor) as f32;
        let baseline_y_snapped = snap_logical(baseline_y, scale_factor) as f32;
        Some(Bounds::from_corners(
            point(px(origin_x), px(baseline_y_snapped - m.ascent as f32)),
            point(
                px(origin_x + m.width as f32),
                px(baseline_y_snapped + m.descent as f32),
            ),
        ))
    }

    /// Paints a single dragged part designator or value label at `world_origin` in the overlay
    /// without touching `SheetView` during pointer motion (`INV11`, `B10`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_dragged_part_label(
        &mut self,
        doc: &Doc,
        part_id: PartId,
        field: TextField,
        world_origin: Pt,
        color: Hsla,
        camera: &Camera,
        scale_factor: f32,
        window: &mut Window,
        mut gpui_call: impl FnMut(&mut dyn FnMut()),
    ) -> Option<Bounds<Pixels>> {
        self.sync(doc);
        let bucket = FontBucket::from_logical(PART_LABEL_PX * camera.zoom())?;
        let is_value = match field {
            TextField::Designator => false,
            TextField::Value => true,
            TextField::Label => return None,
        };
        let gpui_cell = std::cell::RefCell::new(&mut gpui_call);
        let scope = FnScope(&gpui_cell);
        self.ensure_part_slot_shaped(part_id, is_value, color, window, &scope);
        let slots = self.part_lines.get(part_id.0 as usize)?;
        let line = if is_value {
            slots.value.line.as_ref()?
        } else {
            slots.designator.line.as_ref()?
        };
        let m = metrics_from_shaped(line, bucket);
        let screen = camera.world_to_screen(world_origin);
        let origin_x = snap_logical(screen.x, scale_factor) as f32;
        let baseline_y = snap_logical(screen.y + m.ascent, scale_factor) as f32;
        paint_line_glyphs(line, bucket, origin_x, baseline_y, color, window, &scope);
        let scale = font_scale_f32(line, bucket);
        let top_y = baseline_y - f32::from(line.ascent) * scale;
        let bottom_y = baseline_y + f32::from(line.descent).max(0.0) * scale;
        let right_x = origin_x + f32::from(line.width) * scale;
        Some(Bounds::from_corners(
            point(px(origin_x), px(top_y)),
            point(px(right_x), px(bottom_y)),
        ))
    }

    /// Paints designators, values, and net labels for dragged items at their live preview transform
    /// inside `OverlayView`, reusing cached `ShapedLine`s (`T8.1`, `B10`, `INV6`, `INV11`).
    pub(crate) fn paint_drag_item_labels(
        &mut self,
        paint: DragLabelPaint<'_>,
        window: &mut Window,
        mut gpui_call: impl FnMut(&mut dyn FnMut()),
    ) {
        self.sync(paint.doc);
        let part_bucket = FontBucket::from_logical(PART_LABEL_PX * paint.camera.zoom());
        let net_bucket = FontBucket::from_logical(NET_LABEL_PX * paint.camera.zoom());
        let max_global_bucket = self.max_global_bucket(paint.camera.zoom());
        if part_bucket.is_none() && net_bucket.is_none() && max_global_bucket.is_none() {
            return;
        }
        let gpui_cell = std::cell::RefCell::new(&mut gpui_call);
        let scope = FnScope(&gpui_cell);
        let view = GlyphEmitView {
            camera: paint.camera,
            viewport: paint.viewport,
            scale_factor: paint.scale_factor,
        };
        let zoom = paint.camera.zoom();
        let by = isometry_orient(paint.transform);

        for &item in paint.items {
            match item {
                ItemId::Part(part_id) => {
                    let Some(bucket) = part_bucket else {
                        continue;
                    };
                    let Some(part) = paint.doc.part(part_id) else {
                        continue;
                    };
                    if part.symbol.index() >= self.library.len() {
                        continue;
                    }
                    let (moved_at, in_bounds) = transform_pt_clamped(paint.transform, part.at);
                    let valid = in_bounds && !paint.conflict;
                    let ink = if valid {
                        paint.valid_ink
                    } else {
                        paint.invalid_ink
                    };
                    if !part.designator.is_empty() {
                        self.ensure_part_slot_shaped(part_id, false, ink, window, &scope);
                    }
                    if !part.value.is_empty() {
                        self.ensure_part_slot_shaped(part_id, true, ink, window, &scope);
                    }
                    let Some(slots) = self.part_lines.get(part_id.0 as usize) else {
                        continue;
                    };
                    let moved_part = Part {
                        at: moved_at,
                        orient: part.orient.then(by),
                        ..part.clone()
                    };
                    let def = self.library.get(part.symbol);
                    let art = self.art_bounds[part.symbol.index()];
                    let placement =
                        preview_placement(slots.placement, part.orient, &moved_part, def, by);
                    let desig_offset = paint
                        .doc
                        .part_label_offset(part_id, TextField::Designator)
                        .map(|o| by.apply(o));
                    let value_offset = paint
                        .doc
                        .part_label_offset(part_id, TextField::Value)
                        .map(|o| by.apply(o));
                    paint_part_slots(
                        PartSlotPaint {
                            part: &moved_part,
                            def,
                            art,
                            slots,
                            placement,
                            offsets: (desig_offset, value_offset),
                            shown: (paint.layers.designators, paint.layers.values),
                            bucket,
                            style: (paint.valid_ink, paint.invalid_ink, valid, paint.theme),
                            view,
                        },
                        window,
                        &scope,
                    );
                }
                ItemId::Label(label_id) => {
                    if !paint.layers.net_names {
                        continue;
                    }
                    let Some(label) = paint.doc.label(label_id) else {
                        continue;
                    };
                    let kind = paint
                        .doc
                        .label_kind(label_id)
                        .unwrap_or(omnia_doc::LabelKind::Local);
                    let bucket = match kind {
                        omnia_doc::LabelKind::Local => net_bucket,
                        omnia_doc::LabelKind::Global { scale, .. } => {
                            FontBucket::from_logical(NET_LABEL_PX * scale.factor() * zoom)
                        }
                    };
                    let Some(bucket) = bucket else {
                        continue;
                    };
                    let (moved_at, in_bounds) = transform_pt_clamped(paint.transform, label.at);
                    let valid = in_bounds && !paint.conflict;
                    let ink = if valid {
                        paint.valid_ink
                    } else {
                        paint.invalid_ink
                    };
                    let outline = if valid {
                        paint.valid_outline
                    } else {
                        paint.invalid_outline
                    };
                    self.ensure_label_slot_shaped(label_id, ink, window, &scope);
                    let Some(line) = self
                        .label_lines
                        .get(label_id.0 as usize)
                        .and_then(|s| s.line.as_ref())
                    else {
                        continue;
                    };
                    let origin = match kind {
                        omnia_doc::LabelKind::Local => {
                            let anchor = paint.camera.world_to_screen(moved_at);
                            (anchor.x + 2.0 * zoom, anchor.y)
                        }
                        omnia_doc::LabelKind::Global {
                            shape,
                            orient,
                            scale,
                        } => {
                            let m = metrics_from_shaped(line, bucket);
                            let layout = super::global_label::GlobalLabelLayout::compute(
                                moved_at,
                                (m.width, m.ascent, m.descent),
                                shape,
                                orient.then(by),
                                scale,
                                paint.camera,
                            );
                            if !layout.intersects_viewport(paint.viewport) {
                                continue;
                            }
                            if let Some((masks, cx)) = paint.flag_ctx {
                                super::global_label::paint_global_label_flag(
                                    &layout,
                                    super::global_label::FlagPaintStyle {
                                        fill: super::gpui_color(paint.theme.stage_instrument_body)
                                            .opacity(0.65),
                                        stroke: outline,
                                        scale_factor: paint.scale_factor,
                                        draw_anchor_dot: true,
                                    },
                                    masks,
                                    window,
                                    cx,
                                    &scope,
                                );
                            }
                            layout.text_origin
                        }
                    };
                    emit_glyph_line(line, bucket, origin, (ink, None), view, window, &scope);
                }
                ItemId::Wire(_) => {}
            }
        }
    }

    /// Paints designators, values, and net labels for a clipboard `Paste` preview inside
    /// `OverlayView`, reusing `paste_part_lines` / `paste_net_lines` (`T8.1`, `B10`, `INV6`).
    pub(crate) fn paint_paste_item_labels(
        &mut self,
        paint: PasteLabelPaint<'_>,
        window: &mut Window,
        mut gpui_call: impl FnMut(&mut dyn FnMut()),
    ) {
        let part_bucket = FontBucket::from_logical(PART_LABEL_PX * paint.camera.zoom());
        let net_bucket = FontBucket::from_logical(NET_LABEL_PX * paint.camera.zoom());
        let max_paste_global_scale = paint
            .clip
            .label_kinds()
            .iter()
            .filter_map(|k| k.scale().map(omnia_doc::GlobalLabelScale::factor))
            .fold(0.0_f64, f64::max);
        let any_paste_net = paint.layers.net_names
            && (net_bucket.is_some()
                || (max_paste_global_scale > 0.0
                    && FontBucket::from_logical(
                        NET_LABEL_PX * max_paste_global_scale * paint.camera.zoom(),
                    )
                    .is_some()));
        if part_bucket.is_none() && !any_paste_net {
            return;
        }
        let gpui_cell = std::cell::RefCell::new(&mut gpui_call);
        let scope = FnScope(&gpui_cell);
        let view = GlyphEmitView {
            camera: paint.camera,
            viewport: paint.viewport,
            scale_factor: paint.scale_factor,
        };
        let zoom = paint.camera.zoom();

        if let Some(bucket) = part_bucket {
            let needed = paint.clip.parts().len();
            if self.paste_part_lines.len() < needed {
                self.paste_part_lines
                    .resize_with(needed, PartLines::default);
            }
            for (idx, cp) in paint.clip.parts().iter().enumerate() {
                if cp.part.symbol.index() >= self.library.len() {
                    continue;
                }
                let (moved_at, in_bounds) = offset_pt_clamped(paint.at, paint.orient, cp.part.at);
                let ink = if in_bounds {
                    paint.valid_ink
                } else {
                    paint.invalid_ink
                };
                let slots = &mut self.paste_part_lines[idx];
                slots.designator.sync_text(&cp.part.designator);
                slots.value.sync_text(&cp.part.value);
                if shape_slot_if_missing(
                    &mut slots.designator,
                    PART_LABEL_PX as f32,
                    &self.semibold,
                    ink,
                    window,
                    &scope,
                ) {
                    #[cfg(test)]
                    {
                        self.shape_count += 1;
                    }
                }
                if shape_slot_if_missing(
                    &mut slots.value,
                    PART_LABEL_PX as f32,
                    &self.semibold,
                    ink,
                    window,
                    &scope,
                ) {
                    #[cfg(test)]
                    {
                        self.shape_count += 1;
                    }
                }
                let moved_part = Part {
                    at: moved_at,
                    orient: cp.part.orient.then(paint.orient),
                    ..cp.part.clone()
                };
                let def = self.library.get(cp.part.symbol);
                let art = self.art_bounds[cp.part.symbol.index()];
                let placement = candidate_placements(&moved_part, def)[0];
                let desig_offset = cp.designator_offset.map(|o| paint.orient.apply(o));
                let value_offset = cp.value_offset.map(|o| paint.orient.apply(o));
                paint_part_slots(
                    PartSlotPaint {
                        part: &moved_part,
                        def,
                        art,
                        slots,
                        placement,
                        offsets: (desig_offset, value_offset),
                        shown: (paint.layers.designators, paint.layers.values),
                        bucket,
                        style: (paint.valid_ink, paint.invalid_ink, in_bounds, paint.theme),
                        view,
                    },
                    window,
                    &scope,
                );
            }
        }

        if any_paste_net {
            let needed = paint.clip.labels().len();
            if self.paste_net_lines.len() < needed {
                self.paste_net_lines
                    .resize_with(needed, CachedLine::default);
            }
            for (idx, label) in paint.clip.labels().iter().enumerate() {
                let kind = paint
                    .clip
                    .label_kinds()
                    .get(idx)
                    .copied()
                    .unwrap_or(omnia_doc::LabelKind::Local);
                let bucket = match kind {
                    omnia_doc::LabelKind::Local => net_bucket,
                    omnia_doc::LabelKind::Global { scale, .. } => {
                        FontBucket::from_logical(NET_LABEL_PX * scale.factor() * zoom)
                    }
                };
                let Some(bucket) = bucket else {
                    continue;
                };
                let (moved_at, in_bounds) = offset_pt_clamped(paint.at, paint.orient, label.at);
                let ink = if in_bounds {
                    paint.valid_ink
                } else {
                    paint.invalid_ink
                };
                let outline = if in_bounds {
                    paint.valid_outline
                } else {
                    paint.invalid_outline
                };
                let slot = &mut self.paste_net_lines[idx];
                slot.sync_text(&label.text);
                if shape_slot_if_missing(
                    slot,
                    NET_LABEL_PX as f32,
                    &self.medium,
                    ink,
                    window,
                    &scope,
                ) {
                    #[cfg(test)]
                    {
                        self.shape_count += 1;
                    }
                }
                let Some(line) = slot.line.as_ref() else {
                    continue;
                };
                let origin = match kind {
                    omnia_doc::LabelKind::Local => {
                        let anchor = paint.camera.world_to_screen(moved_at);
                        (anchor.x + 2.0 * zoom, anchor.y)
                    }
                    omnia_doc::LabelKind::Global {
                        shape,
                        orient,
                        scale,
                    } => {
                        let m = metrics_from_shaped(line, bucket);
                        let layout = super::global_label::GlobalLabelLayout::compute(
                            moved_at,
                            (m.width, m.ascent, m.descent),
                            shape,
                            orient.then(paint.orient),
                            scale,
                            paint.camera,
                        );
                        if !layout.intersects_viewport(paint.viewport) {
                            continue;
                        }
                        if let Some((masks, cx)) = paint.flag_ctx {
                            super::global_label::paint_global_label_flag(
                                &layout,
                                super::global_label::FlagPaintStyle {
                                    fill: super::gpui_color(paint.theme.stage_instrument_body)
                                        .opacity(0.65),
                                    stroke: outline,
                                    scale_factor: paint.scale_factor,
                                    draw_anchor_dot: true,
                                },
                                masks,
                                window,
                                cx,
                                &scope,
                            );
                        }
                        layout.text_origin
                    }
                };
                emit_glyph_line(line, bucket, origin, (ink, None), view, window, &scope);
            }
        }
    }
}

/// Keeps `candidates` bounded to `2 * MAX_VISIBLE_LABELS` with in-place selection so it never
/// reallocates regardless of sheet size (B10, K9).
fn push_candidate(candidates: &mut Vec<Candidate>, candidate: Candidate) {
    if candidates.len() == MAX_VISIBLE_LABELS * 2 {
        candidates.select_nth_unstable_by_key(MAX_VISIBLE_LABELS, priority_key);
        candidates.truncate(MAX_VISIBLE_LABELS);
    }
    candidates.push(candidate);
}

fn needs_escape(text: &str) -> bool {
    text.bytes().any(|b| b == b'\n' || b == b'\r' || b == b'\\')
}

/// Injectively flattens control breaks and backslashes (`\\` -> `\\\\`, `\n` -> `\\n`,
/// `\r` -> `\\r`) so single-line shaping never panics and distinct net names (including raw
/// newline vs literal `\n`) remain visually distinct.
fn escape_single_line(text: &str) -> SharedString {
    let mut out = String::with_capacity(text.len() + 4);
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    SharedString::from(out)
}

fn prepare_display(raw: &Arc<str>) -> SharedString {
    if needs_escape(raw) {
        escape_single_line(raw)
    } else {
        SharedString::from(raw.clone())
    }
}

fn prepare_static_display(raw: &'static str) -> SharedString {
    if needs_escape(raw) {
        escape_single_line(raw)
    } else {
        SharedString::new_static(raw)
    }
}

/// Allocation-free check whether `cached` equals `escape_single_line(raw)`.
fn matches_escaped(cached: &str, raw: &str) -> bool {
    if !needs_escape(raw) {
        return cached == raw;
    }
    let mut rest = cached.as_bytes();
    for &b in raw.as_bytes() {
        let expected: &[u8] = match b {
            b'\\' => b"\\\\",
            b'\n' => b"\\n",
            b'\r' => b"\\r",
            _ => {
                let Some((&head, tail)) = rest.split_first() else {
                    return false;
                };
                if head != b {
                    return false;
                }
                rest = tail;
                continue;
            }
        };
        let Some(tail) = rest.strip_prefix(expected) else {
            return false;
        };
        rest = tail;
    }
    rest.is_empty()
}

fn flattened_char_len(text: &str) -> usize {
    text.chars()
        .map(|c| {
            if c == '\n' || c == '\r' || c == '\\' {
                2
            } else {
                1
            }
        })
        .sum()
}

fn font_scale_f32(line: &ShapedLine, bucket: FontBucket) -> f32 {
    let base = f32::from(line.font_size);
    let target = f32::from(bucket.pixels());
    debug_assert!(base > 0.0);
    if target == base { 1.0 } else { target / base }
}

fn font_scale_f64(line: &ShapedLine, bucket: FontBucket) -> f64 {
    let base = f64::from(line.font_size);
    let target = f64::from(bucket.pixels());
    debug_assert!(base > 0.0);
    if target == base { 1.0 } else { target / base }
}

fn metrics_from_shaped(line: &ShapedLine, bucket: FontBucket) -> LineMetrics {
    let scale = font_scale_f64(line, bucket);
    LineMetrics {
        width: f64::from(line.width) * scale,
        ascent: f64::from(line.ascent) * scale,
        descent: f64::from(line.descent).max(0.0) * scale,
        font_size: f64::from(bucket.pixels()),
    }
}

fn line_metrics(slot: Option<&CachedLine>, raw_text: &str, bucket: FontBucket) -> LineMetrics {
    if let Some(line) = slot.and_then(|s| s.line.as_ref()) {
        return metrics_from_shaped(line, bucket);
    }
    let font_size = f64::from(bucket.pixels());
    let chars = slot.filter(|s| !s.display.is_empty()).map_or_else(
        || flattened_char_len(raw_text),
        |s| s.display.chars().count(),
    );
    LineMetrics {
        width: chars as f64 * font_size * 0.62,
        ascent: font_size * 0.9,
        descent: font_size * 0.25,
        font_size,
    }
}

/// Conservative upper-bound metrics used only for unshaped edge-band detection so wide glyphs
/// (e.g. `WW`) cannot be prematurely culled before shaping.
fn conservative_metrics(
    slot: Option<&CachedLine>,
    raw_text: &str,
    bucket: FontBucket,
) -> LineMetrics {
    if let Some(line) = slot.and_then(|s| s.line.as_ref()) {
        return metrics_from_shaped(line, bucket);
    }
    let font_size = f64::from(bucket.pixels());
    let chars = slot.filter(|s| !s.display.is_empty()).map_or_else(
        || flattened_char_len(raw_text),
        |s| s.display.chars().count(),
    );
    LineMetrics {
        width: chars as f64 * font_size * 1.25,
        ascent: font_size * 1.2,
        descent: font_size * 0.45,
        font_size,
    }
}

fn label_intersects_viewport(
    left_x: f64,
    baseline_y: f64,
    m: LineMetrics,
    sf: f32,
    viewport: Bounds<Pixels>,
) -> bool {
    let origin_x = snap_logical(left_x, sf) as f32;
    let baseline_y = snap_logical(baseline_y, sf) as f32;
    let top_y = baseline_y - m.ascent as f32;
    let bottom_y = baseline_y + m.descent as f32;
    let right_x = origin_x + m.width as f32;
    !(right_x < f32::from(viewport.left())
        || origin_x > f32::from(viewport.right())
        || bottom_y < f32::from(viewport.top())
        || top_y > f32::from(viewport.bottom()))
}

fn label_strictly_inside_viewport(
    left_x: f64,
    baseline_y: f64,
    m: LineMetrics,
    sf: f32,
    viewport: Bounds<Pixels>,
) -> bool {
    let origin_x = snap_logical(left_x, sf) as f32;
    let baseline_y = snap_logical(baseline_y, sf) as f32;
    let top_y = baseline_y - m.ascent as f32;
    let bottom_y = baseline_y + m.descent as f32;
    let right_x = origin_x + m.width as f32;
    origin_x >= f32::from(viewport.left())
        && right_x <= f32::from(viewport.right())
        && top_y >= f32::from(viewport.top())
        && bottom_y <= f32::from(viewport.bottom())
}

fn shape_display_line(
    display: &SharedString,
    font_size: Pixels,
    font: &Font,
    color: Hsla,
    window: &Window,
    scope: &impl SheetPaintScope,
) -> ShapedLine {
    let mut out = None;
    let shared = display.clone();
    scope.gpui(|| {
        let run = TextRun {
            len: shared.len(),
            font: font.clone(),
            color,
            ..Default::default()
        };
        out = Some(
            window
                .text_system()
                .shape_line(shared, font_size, &[run], None),
        );
    });
    out.expect("scope.gpui runs closure")
}

struct NetLabelStyle<'a> {
    at: Pt,
    color: Hsla,
    bucket: FontBucket,
    camera: &'a Camera,
    scale_factor: f32,
}

fn emit_shaped_net_label(
    line: &ShapedLine,
    style: NetLabelStyle<'_>,
    window: &mut Window,
    scope: &impl SheetPaintScope,
) {
    let bucket_px = style.bucket.pixels();
    let anchor = style.camera.world_to_screen(style.at);
    let origin_x = snap_logical(anchor.x + 2.0 * style.camera.zoom(), style.scale_factor) as f32;
    let baseline_y = snap_logical(anchor.y, style.scale_factor) as f32;
    let scale = font_scale_f32(line, style.bucket);
    for run in &line.runs {
        for glyph in &run.glyphs {
            let pos = point(
                px(origin_x + f32::from(glyph.position.x) * scale),
                px(baseline_y + f32::from(glyph.position.y) * scale),
            );
            scope.gpui(|| {
                let result = if glyph.is_emoji {
                    window.paint_emoji(pos, run.font_id, glyph.id, bucket_px)
                } else {
                    window.paint_glyph(pos, run.font_id, glyph.id, bucket_px, style.color)
                };
                if let Err(error) = result {
                    eprintln!("overlay label glyph: {error}");
                }
            });
        }
    }
}

/// Parses a symbol's compiled SVG path data once at cache construction to compute both:
/// 1. tight symbol-local artwork bounds in nanometres (matching `symbol_art_bounds_nm`), and
/// 2. flattened symbol-local stroke segments + closed subpaths for visible body hit-testing (`T8.1`, `K14`).
fn parse_symbol_art(
    def: &SymbolDef,
    segments: &mut Vec<ArtSegment>,
    subpaths: &mut Vec<ArtSubpath>,
) -> (Rect, ArtGeomRange) {
    let seg_start = segments.len() as u32;
    let sub_start = subpaths.len() as u32;
    let vb = f64::from(def.art.view_box_size);
    if !vb.is_finite() || vb <= 0.0 || def.art.paths.is_empty() {
        return (
            def.bounds,
            ArtGeomRange {
                seg_start,
                seg_count: 0,
                sub_start,
                sub_count: 0,
                half_stroke_nm: 0,
            },
        );
    }
    let bx0 = f64::from(def.bounds.min.x);
    let bx1 = f64::from(def.bounds.max.x);
    let by0 = f64::from(def.bounds.min.y);
    let by1 = f64::from(def.bounds.max.y);
    let to_nm = |u: f64, v: f64| -> (i32, i32) {
        (
            (bx0 + (u / vb) * (bx1 - bx0)).round() as i32,
            (by0 + (v / vb) * (by1 - by0)).round() as i32,
        )
    };

    let mut min_u = f64::INFINITY;
    let mut max_u = f64::NEG_INFINITY;
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    let mut record = |u: f64, v: f64| {
        if u.is_finite() && v.is_finite() {
            min_u = min_u.min(u);
            max_u = max_u.max(u);
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
    };

    let push_seg = |segs: &mut Vec<ArtSegment>, x0: f64, y0: f64, x1: f64, y1: f64| {
        if x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite() {
            let a = to_nm(x0, y0);
            let b = to_nm(x1, y1);
            if a != b {
                segs.push(ArtSegment { a, b });
            }
        }
    };

    for path in def.art.paths {
        let bytes = path.d.as_bytes();
        let mut i = 0usize;
        let mut cmd = b'M';
        let mut prev_cmd = b' ';
        let mut cx = 0.0_f64;
        let mut cy = 0.0_f64;
        let mut sx = 0.0_f64;
        let mut sy = 0.0_f64;
        let mut c2x = 0.0_f64;
        let mut c2y = 0.0_f64;
        let mut qx = 0.0_f64;
        let mut qy = 0.0_f64;
        let mut cur_sub_start = segments.len() as u32;

        let finish_sub =
            |sub_start_seg: u32, closed: bool, segs: &[ArtSegment], subs: &mut Vec<ArtSubpath>| {
                let count = segs.len() as u32 - sub_start_seg;
                if count > 0 {
                    subs.push(ArtSubpath {
                        start_seg: sub_start_seg,
                        seg_count: count,
                        closed,
                    });
                }
            };

        let skip_sep = |bytes: &[u8], i: &mut usize| {
            while *i < bytes.len() && (bytes[*i].is_ascii_whitespace() || bytes[*i] == b',') {
                *i += 1;
            }
        };
        let next_num = |bytes: &[u8], i: &mut usize| -> Option<f64> {
            skip_sep(bytes, i);
            let start = *i;
            if *i < bytes.len() && matches!(bytes[*i], b'+' | b'-') {
                *i += 1;
            }
            let mut has_digit = false;
            while *i < bytes.len() && bytes[*i].is_ascii_digit() {
                has_digit = true;
                *i += 1;
            }
            if *i < bytes.len() && bytes[*i] == b'.' {
                *i += 1;
                while *i < bytes.len() && bytes[*i].is_ascii_digit() {
                    has_digit = true;
                    *i += 1;
                }
            }
            if !has_digit {
                *i = start;
                return None;
            }
            if *i < bytes.len() && matches!(bytes[*i], b'e' | b'E') {
                let exp_start = *i;
                *i += 1;
                if *i < bytes.len() && matches!(bytes[*i], b'+' | b'-') {
                    *i += 1;
                }
                let mut exp_digit = false;
                while *i < bytes.len() && bytes[*i].is_ascii_digit() {
                    exp_digit = true;
                    *i += 1;
                }
                if !exp_digit {
                    *i = exp_start;
                }
            }
            std::str::from_utf8(&bytes[start..*i]).ok()?.parse().ok()
        };

        while i < bytes.len() {
            skip_sep(bytes, &mut i);
            if i >= bytes.len() {
                break;
            }
            if bytes[i].is_ascii_alphabetic() {
                cmd = bytes[i];
                i += 1;
                if matches!(cmd, b'Z' | b'z') {
                    push_seg(segments, cx, cy, sx, sy);
                    finish_sub(cur_sub_start, true, segments, subpaths);
                    cur_sub_start = segments.len() as u32;
                    cx = sx;
                    cy = sy;
                    prev_cmd = cmd;
                    continue;
                }
            }
            let used_cmd = cmd;
            match cmd {
                b'M' => {
                    let (Some(x), Some(y)) = (next_num(bytes, &mut i), next_num(bytes, &mut i))
                    else {
                        break;
                    };
                    finish_sub(cur_sub_start, false, segments, subpaths);
                    cur_sub_start = segments.len() as u32;
                    cx = x;
                    cy = y;
                    sx = cx;
                    sy = cy;
                    cmd = b'L';
                    record(cx, cy);
                }
                b'm' => {
                    let (Some(dx), Some(dy)) = (next_num(bytes, &mut i), next_num(bytes, &mut i))
                    else {
                        break;
                    };
                    finish_sub(cur_sub_start, false, segments, subpaths);
                    cur_sub_start = segments.len() as u32;
                    cx += dx;
                    cy += dy;
                    sx = cx;
                    sy = cy;
                    cmd = b'l';
                    record(cx, cy);
                }
                b'L' => {
                    let (Some(x), Some(y)) = (next_num(bytes, &mut i), next_num(bytes, &mut i))
                    else {
                        break;
                    };
                    push_seg(segments, cx, cy, x, y);
                    cx = x;
                    cy = y;
                    record(cx, cy);
                }
                b'l' => {
                    let (Some(dx), Some(dy)) = (next_num(bytes, &mut i), next_num(bytes, &mut i))
                    else {
                        break;
                    };
                    push_seg(segments, cx, cy, cx + dx, cy + dy);
                    cx += dx;
                    cy += dy;
                    record(cx, cy);
                }
                b'H' => {
                    let Some(x) = next_num(bytes, &mut i) else {
                        break;
                    };
                    push_seg(segments, cx, cy, x, cy);
                    cx = x;
                    record(cx, cy);
                }
                b'h' => {
                    let Some(dx) = next_num(bytes, &mut i) else {
                        break;
                    };
                    push_seg(segments, cx, cy, cx + dx, cy);
                    cx += dx;
                    record(cx, cy);
                }
                b'V' => {
                    let Some(y) = next_num(bytes, &mut i) else {
                        break;
                    };
                    push_seg(segments, cx, cy, cx, y);
                    cy = y;
                    record(cx, cy);
                }
                b'v' => {
                    let Some(dy) = next_num(bytes, &mut i) else {
                        break;
                    };
                    push_seg(segments, cx, cy, cx, cy + dy);
                    cy += dy;
                    record(cx, cy);
                }
                b'C' => {
                    let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                    ) else {
                        break;
                    };
                    record(x1, y1);
                    record(x2, y2);
                    record(x, y);
                    flatten_cubic_segs(
                        (cx, cy),
                        (x1, y1),
                        (x2, y2),
                        (x, y),
                        &mut |ax, ay, bx, by| {
                            push_seg(segments, ax, ay, bx, by);
                        },
                    );
                    c2x = x2;
                    c2y = y2;
                    cx = x;
                    cy = y;
                }
                b'c' => {
                    let (Some(dx1), Some(dy1), Some(dx2), Some(dy2), Some(dx), Some(dy)) = (
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                    ) else {
                        break;
                    };
                    let (x1, y1, x2, y2, x, y) =
                        (cx + dx1, cy + dy1, cx + dx2, cy + dy2, cx + dx, cy + dy);
                    record(x1, y1);
                    record(x2, y2);
                    record(x, y);
                    flatten_cubic_segs(
                        (cx, cy),
                        (x1, y1),
                        (x2, y2),
                        (x, y),
                        &mut |ax, ay, bx, by| {
                            push_seg(segments, ax, ay, bx, by);
                        },
                    );
                    c2x = x2;
                    c2y = y2;
                    cx = x;
                    cy = y;
                }
                b'S' | b's' => {
                    let (Some(ax2), Some(ay2), Some(ax), Some(ay)) = (
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                    ) else {
                        break;
                    };
                    let (x2, y2, x, y) = if cmd == b'S' {
                        (ax2, ay2, ax, ay)
                    } else {
                        (cx + ax2, cy + ay2, cx + ax, cy + ay)
                    };
                    let (x1, y1) = if matches!(prev_cmd, b'C' | b'c' | b'S' | b's') {
                        (2.0 * cx - c2x, 2.0 * cy - c2y)
                    } else {
                        (cx, cy)
                    };
                    record(x2, y2);
                    record(x, y);
                    flatten_cubic_segs(
                        (cx, cy),
                        (x1, y1),
                        (x2, y2),
                        (x, y),
                        &mut |ax0, ay0, bx0, by0| {
                            push_seg(segments, ax0, ay0, bx0, by0);
                        },
                    );
                    c2x = x2;
                    c2y = y2;
                    cx = x;
                    cy = y;
                }
                b'Q' | b'q' => {
                    let (Some(ax1), Some(ay1), Some(ax), Some(ay)) = (
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                    ) else {
                        break;
                    };
                    let (x1, y1, x, y) = if cmd == b'Q' {
                        (ax1, ay1, ax, ay)
                    } else {
                        (cx + ax1, cy + ay1, cx + ax, cy + ay)
                    };
                    record(x1, y1);
                    record(x, y);
                    flatten_quad_segs((cx, cy), (x1, y1), (x, y), &mut |ax0, ay0, bx0, by0| {
                        push_seg(segments, ax0, ay0, bx0, by0);
                    });
                    qx = x1;
                    qy = y1;
                    cx = x;
                    cy = y;
                }
                b'T' | b't' => {
                    let (Some(ax), Some(ay)) = (next_num(bytes, &mut i), next_num(bytes, &mut i))
                    else {
                        break;
                    };
                    let (x, y) = if cmd == b'T' {
                        (ax, ay)
                    } else {
                        (cx + ax, cy + ay)
                    };
                    let (x1, y1) = if matches!(prev_cmd, b'Q' | b'q' | b'T' | b't') {
                        (2.0 * cx - qx, 2.0 * cy - qy)
                    } else {
                        (cx, cy)
                    };
                    flatten_quad_segs((cx, cy), (x1, y1), (x, y), &mut |ax0, ay0, bx0, by0| {
                        push_seg(segments, ax0, ay0, bx0, by0);
                    });
                    qx = x1;
                    qy = y1;
                    cx = x;
                    cy = y;
                    record(cx, cy);
                }
                b'A' | b'a' => {
                    let (Some(_), Some(_), Some(_), Some(_), Some(_), Some(x), Some(y)) = (
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                        next_num(bytes, &mut i),
                    ) else {
                        break;
                    };
                    let (nx, ny) = if cmd == b'A' {
                        (x, y)
                    } else {
                        (cx + x, cy + y)
                    };
                    push_seg(segments, cx, cy, nx, ny);
                    cx = nx;
                    cy = ny;
                    record(cx, cy);
                }
                _ => break,
            }
            prev_cmd = used_cmd;
        }
        finish_sub(cur_sub_start, false, segments, subpaths);
    }

    if !min_u.is_finite() || !min_v.is_finite() {
        return (
            def.bounds,
            ArtGeomRange {
                seg_start,
                seg_count: segments.len() as u32 - seg_start,
                sub_start,
                sub_count: subpaths.len() as u32 - sub_start,
                half_stroke_nm: 0,
            },
        );
    }
    let pad = f64::from(def.art.original_stroke_units) * 0.5;
    let u0 = (min_u - pad).clamp(0.0, vb) / vb;
    let u1 = (max_u + pad).clamp(0.0, vb) / vb;
    let v0 = (min_v - pad).clamp(0.0, vb) / vb;
    let v1 = (max_v + pad).clamp(0.0, vb) / vb;
    let half_stroke_nm = ((pad / vb) * (bx1 - bx0)).round().max(0.0) as i32;
    let bounds = Rect {
        min: Pt {
            x: (bx0 + u0 * (bx1 - bx0)).floor() as i32,
            y: (by0 + v0 * (by1 - by0)).floor() as i32,
        },
        max: Pt {
            x: (bx0 + u1 * (bx1 - bx0)).ceil() as i32,
            y: (by0 + v1 * (by1 - by0)).ceil() as i32,
        },
    };
    (
        bounds,
        ArtGeomRange {
            seg_start,
            seg_count: segments.len() as u32 - seg_start,
            sub_start,
            sub_count: subpaths.len() as u32 - sub_start,
            half_stroke_nm,
        },
    )
}

fn flatten_cubic_segs(
    (x0, y0): (f64, f64),
    (x1, y1): (f64, f64),
    (x2, y2): (f64, f64),
    (x3, y3): (f64, f64),
    push: &mut impl FnMut(f64, f64, f64, f64),
) {
    const STEPS: usize = 8;
    let mut px = x0;
    let mut py = y0;
    for step in 1..=STEPS {
        let t = step as f64 / STEPS as f64;
        let u = 1.0 - t;
        let nx = u * u * u * x0 + 3.0 * u * u * t * x1 + 3.0 * u * t * t * x2 + t * t * t * x3;
        let ny = u * u * u * y0 + 3.0 * u * u * t * y1 + 3.0 * u * t * t * y2 + t * t * t * y3;
        push(px, py, nx, ny);
        px = nx;
        py = ny;
    }
}

fn flatten_quad_segs(
    (x0, y0): (f64, f64),
    (x1, y1): (f64, f64),
    (x2, y2): (f64, f64),
    push: &mut impl FnMut(f64, f64, f64, f64),
) {
    const STEPS: usize = 8;
    let mut px = x0;
    let mut py = y0;
    for step in 1..=STEPS {
        let t = step as f64 / STEPS as f64;
        let u = 1.0 - t;
        let nx = u * u * x0 + 2.0 * u * t * x1 + t * t * x2;
        let ny = u * u * y0 + 2.0 * u * t * y1 + t * t * y2;
        push(px, py, nx, ny);
        px = nx;
        py = ny;
    }
}

fn oriented_rect_nm(part: &Part, local: Rect) -> (i32, i32, i32, i32) {
    let c0 = part.orient.apply(local.min);
    let c1 = part.orient.apply(local.max);
    (
        c0.x.min(c1.x),
        c0.x.max(c1.x),
        c0.y.min(c1.y),
        c0.y.max(c1.y),
    )
}

fn oriented_part_bounds_nm(part: &Part, def: &SymbolDef) -> (i32, i32, i32, i32) {
    oriented_rect_nm(part, def.bounds)
}

/// Tight visual body box in world nm (excludes the empty square padding on 2-pin symbols while
/// respecting wider circular artwork such as voltage and current sources).
fn part_visual_body(part: &Part, def: &SymbolDef, art_bounds: Rect) -> Rect {
    let (mut min_x, mut max_x, mut min_y, mut max_y) = oriented_part_bounds_nm(part, def);
    if def.pins.len() == 2 {
        let (art_min_x, art_max_x, art_min_y, art_max_y) = oriented_rect_nm(part, art_bounds);
        let is_vertical = part.orient.apply(Pt { x: 1, y: 0 }).x == 0;
        if is_vertical {
            let cx = min_x.midpoint(max_x);
            let default_half = (max_x - min_x) / 4;
            let art_half = (art_max_x - cx).max(cx - art_min_x);
            let half = default_half.max(art_half);
            min_x = cx - half;
            max_x = cx + half;
        } else {
            let cy = min_y.midpoint(max_y);
            let default_half = (max_y - min_y) / 4;
            let art_half = (art_max_y - cy).max(cy - art_min_y);
            let half = default_half.max(art_half);
            min_y = cy - half;
            max_y = cy + half;
        }
    }
    Rect {
        min: Pt {
            x: part.at.x.saturating_add(min_x),
            y: part.at.y.saturating_add(min_y),
        },
        max: Pt {
            x: part.at.x.saturating_add(max_x),
            y: part.at.y.saturating_add(max_y),
        },
    }
}

fn document_visual_bounds(doc: &Doc, library: &SymbolLibrary, art_bounds: &[Rect]) -> Option<Rect> {
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    let mut any = false;

    for (_, part) in doc.parts() {
        if part.symbol.index() >= library.len() {
            continue;
        }
        let body = part_visual_body(
            part,
            library.get(part.symbol),
            art_bounds[part.symbol.index()],
        );
        min_x = min_x.min(body.min.x);
        min_y = min_y.min(body.min.y);
        max_x = max_x.max(body.max.x);
        max_y = max_y.max(body.max.y);
        any = true;
    }
    for (_, wire) in doc.wires() {
        min_x = min_x.min(wire.a.x).min(wire.b.x);
        min_y = min_y.min(wire.a.y).min(wire.b.y);
        max_x = max_x.max(wire.a.x).max(wire.b.x);
        max_y = max_y.max(wire.a.y).max(wire.b.y);
        any = true;
    }
    for (_, label) in doc.labels() {
        min_x = min_x.min(label.at.x);
        min_y = min_y.min(label.at.y);
        max_x = max_x.max(label.at.x);
        max_y = max_y.max(label.at.y);
        any = true;
    }

    any.then_some(Rect {
        min: Pt { x: min_x, y: min_y },
        max: Pt { x: max_x, y: max_y },
    })
}

fn expand_rect(r: Rect, pad: i32) -> Rect {
    Rect {
        min: Pt {
            x: r.min.x.saturating_sub(pad).max(-SHEET_LIMIT_NM),
            y: r.min.y.saturating_sub(pad).max(-SHEET_LIMIT_NM),
        },
        max: Pt {
            x: r.max.x.saturating_add(pad).min(SHEET_LIMIT_NM),
            y: r.max.y.saturating_add(pad).min(SHEET_LIMIT_NM),
        },
    }
}

fn rects_overlap(a: Rect, b: Rect) -> bool {
    a.min.x <= b.max.x && a.max.x >= b.min.x && a.min.y <= b.max.y && a.max.y >= b.min.y
}

fn segment_hits_rect(a: Pt, b: Pt, r: Rect) -> bool {
    let seg_min_x = a.x.min(b.x);
    let seg_max_x = a.x.max(b.x);
    let seg_min_y = a.y.min(b.y);
    let seg_max_y = a.y.max(b.y);
    seg_min_x <= r.max.x && seg_max_x >= r.min.x && seg_min_y <= r.max.y && seg_max_y >= r.min.y
}

fn candidate_placements(part: &Part, def: &SymbolDef) -> &'static [LabelPlacement] {
    let is_vertical = part.orient.apply(Pt { x: 1, y: 0 }).x == 0;
    if is_vertical {
        return &[
            LabelPlacement::RightCenter,
            LabelPlacement::LeftCenter,
            LabelPlacement::AboveCenter,
            LabelPlacement::BelowCenter,
        ];
    }
    let (_, _, min_y, max_y) = oriented_part_bounds_nm(part, def);
    let center_y = i64::from(min_y) + (i64::from(max_y) - i64::from(min_y)) / 2;
    let top_threshold = (i64::from(max_y) - i64::from(min_y)) * 2 / 5;
    let has_top_pin = def.pins.iter().any(|pin| {
        let py = i64::from(part.orient.apply(pin.at).y);
        py - center_y < -top_threshold
    });
    if has_top_pin {
        &[
            LabelPlacement::UpperRight,
            LabelPlacement::LowerRight,
            LabelPlacement::UpperLeft,
            LabelPlacement::LowerLeft,
            LabelPlacement::AboveCenter,
            LabelPlacement::BelowCenter,
        ]
    } else {
        &[
            LabelPlacement::AboveCenter,
            LabelPlacement::BelowCenter,
            LabelPlacement::BelowLeft,
            LabelPlacement::BelowRight,
            LabelPlacement::AboveRight,
            LabelPlacement::AboveLeft,
            LabelPlacement::RightCenter,
            LabelPlacement::LeftCenter,
        ]
    }
}

/// Computes `(left_x, top_y)` for a part's label block in any uniform scale unit (screen px or
/// world nm), given the part's oriented box `(min_x, max_x, min_y, max_y)`, the symbol artwork's
/// perpendicular half-extents `(art_half_x, art_half_y)` beyond the center, block size `(w, h)`,
/// and margin gap.
fn block_origin_in_units(
    box_rect: (f64, f64, f64, f64),
    art_half: (f64, f64),
    placement: LabelPlacement,
    block_size: (f64, f64),
    gap: f64,
) -> (f64, f64) {
    let (box_min_x, box_max_x, box_min_y, box_max_y) = box_rect;
    let (block_w, block_h) = block_size;
    let cx = (box_min_x + box_max_x) * 0.5;
    let cy = (box_min_y + box_max_y) * 0.5;
    let box_w = box_max_x - box_min_x;
    let box_h = box_max_y - box_min_y;
    let side_extent = (0.25 * box_w).max(art_half.0);
    let vert_extent = (0.25 * box_h).max(art_half.1);
    let side_gap = side_extent + gap;
    let vert_gap = vert_extent + gap;
    let below_shift = 0.25 * box_w;
    let above_shift = 0.42 * box_w;

    match placement {
        LabelPlacement::AboveCenter => (cx - block_w * 0.5, cy - vert_gap - block_h),
        LabelPlacement::BelowCenter => (cx - block_w * 0.5, cy + vert_gap),
        LabelPlacement::BelowLeft => (cx - below_shift - block_w, cy + vert_gap),
        LabelPlacement::BelowRight => (cx + below_shift, cy + vert_gap),
        LabelPlacement::AboveRight => (cx + above_shift, cy - vert_gap - block_h),
        LabelPlacement::AboveLeft => (cx - above_shift - block_w, cy - vert_gap - block_h),
        LabelPlacement::RightCenter => (cx + side_gap, cy - block_h * 0.5),
        LabelPlacement::LeftCenter => (cx - side_gap - block_w, cy - block_h * 0.5),
        LabelPlacement::UpperRight => (cx + 0.25 * box_w, box_min_y),
        LabelPlacement::LowerRight => (cx + 0.25 * box_w, box_max_y - block_h),
        LabelPlacement::UpperLeft => (cx - 0.25 * box_w - block_w, box_min_y),
        LabelPlacement::LowerLeft => (cx - 0.25 * box_w - block_w, box_max_y - block_h),
    }
}

/// Label clearance in nm. Two-pin symbols reserve just the perpendicular extent.
/// The optocoupler enclosure needs clearance on both axes, including fallback placements.
fn oriented_body_half_extents_nm(part: &Part, def: &SymbolDef, art_bounds: Rect) -> (f64, f64) {
    let enclosed = def.name == "Optocoupler-Omnia-NPN";
    if !enclosed && def.pins.len() != 2 {
        return (0.0, 0.0);
    }
    let (min_x, max_x, min_y, max_y) = oriented_part_bounds_nm(part, def);
    let (art_min_x, art_max_x, art_min_y, art_max_y) = oriented_rect_nm(part, art_bounds);
    let cx = (f64::from(min_x) + f64::from(max_x)) * 0.5;
    let cy = (f64::from(min_y) + f64::from(max_y)) * 0.5;
    let hx = (f64::from(art_max_x) - cx).max(cx - f64::from(art_min_x));
    let hy = (f64::from(art_max_y) - cy).max(cy - f64::from(art_min_y));
    if enclosed {
        (hx, hy)
    } else if part.orient.apply(Pt { x: 1, y: 0 }).x == 0 {
        (hx, 0.0)
    } else {
        (0.0, hy)
    }
}

fn placement_world_rect(
    part: &Part,
    def: &SymbolDef,
    art_bounds: Rect,
    placement: LabelPlacement,
    block_w_nm: i32,
    block_h_nm: i32,
) -> Rect {
    let (min_x, max_x, min_y, max_y) = oriented_part_bounds_nm(part, def);
    let art_half = oriented_body_half_extents_nm(part, def, art_bounds);
    let gap_nm = 4.0 * PX_TO_NM_100;
    let (lx, ty) = block_origin_in_units(
        (
            f64::from(part.at.x) + f64::from(min_x),
            f64::from(part.at.x) + f64::from(max_x),
            f64::from(part.at.y) + f64::from(min_y),
            f64::from(part.at.y) + f64::from(max_y),
        ),
        art_half,
        placement,
        (f64::from(block_w_nm), f64::from(block_h_nm)),
        gap_nm,
    );
    let left = lx.round() as i32;
    let top = ty.round() as i32;
    Rect {
        min: Pt { x: left, y: top },
        max: Pt {
            x: left.saturating_add(block_w_nm),
            y: top.saturating_add(block_h_nm),
        },
    }
}

/// Computes horizontal screen `(left_x, baseline_y)` for a part's designator or value (D6).
/// Stacked designator + value lines share one `left_x` (`build-omnia.mjs:170`).
pub(super) fn part_labels_visible(camera: &Camera) -> bool {
    FontBucket::from_logical(PART_LABEL_PX * camera.zoom()).is_some()
}

fn rail_label_top(part: &Part, height: f64, zoom: f64) -> f64 {
    let clearance = (RAIL_GAP_PX + RAIL_MARGIN_PX * 0.5) * zoom;
    if part.value.starts_with(['-', '−']) {
        clearance
    } else {
        -clearance - height
    }
}

/// `text` is the painted value label (`PD6`: `Part::value` plus any declared unit).
fn rail_pill_world_rect(part: &Part, text: &str) -> Rect {
    // The collision pass runs before shaping. Reserve the nominal line height and a
    // conservative glyph width, plus the same margins used by the painted pill.
    let width = flattened_char_len(text) as f64 * PART_LABEL_PX;
    let height = 24.0;
    let half_w = ((width * 0.5 + RAIL_MARGIN_PX) * PX_TO_NM_100).ceil() as i32;
    let top = rail_label_top(part, height, 1.0);
    let min_y = ((top - RAIL_MARGIN_PX * 0.5) * PX_TO_NM_100).floor() as i32;
    let max_y = ((top + height + RAIL_MARGIN_PX * 0.5) * PX_TO_NM_100).ceil() as i32;
    Rect {
        min: Pt {
            x: part.at.x.saturating_sub(half_w),
            y: part.at.y.saturating_add(min_y),
        },
        max: Pt {
            x: part.at.x.saturating_add(half_w),
            y: part.at.y.saturating_add(max_y),
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn part_label_origin(
    manual_offset: Option<Pt>,
    part: &Part,
    def: &SymbolDef,
    art_bounds: Rect,
    layout: PartLabelLayout,
    m: LineMetrics,
    camera: &Camera,
) -> (f64, f64) {
    let zoom = camera.zoom();
    if def.class == omnia_symbols::SymbolClass::PowerRail && layout.is_value {
        let anchor = camera.world_to_screen(part.at);
        return (
            anchor.x - m.width * 0.5,
            anchor.y + rail_label_top(part, m.ascent + m.descent, zoom) + m.ascent,
        );
    }
    if let Some(offset) = manual_offset {
        let world = Pt {
            x: part.at.x.saturating_add(offset.x),
            y: part.at.y.saturating_add(offset.y),
        };
        let screen = camera.world_to_screen(world);
        return (screen.x, screen.y + m.ascent);
    }
    if def.class == omnia_symbols::SymbolClass::Instrument && !layout.is_value {
        let body = super::instruments::body_bounds(part, def, camera);
        return (
            f64::from(body.left()) - m.width - 12.0 * zoom,
            f64::from(body.center().y) + (m.ascent - m.descent) * 0.5,
        );
    }
    let scale = camera.scale();
    let anchor = camera.world_to_screen(part.at);
    let (min_x, max_x, min_y, max_y) = oriented_part_bounds_nm(part, def);
    let (art_hx_nm, art_hy_nm) = oriented_body_half_extents_nm(part, def, art_bounds);

    let line_h = m.ascent + m.descent;
    let line_step = m.font_size * PART_LINE_STEP_RATIO;
    let stack_h = if layout.has_both {
        line_step + line_h
    } else {
        line_h
    };
    let row_offset = if layout.is_value && layout.has_both {
        line_step
    } else {
        0.0
    };

    let (left_x, block_top_y) = block_origin_in_units(
        (
            anchor.x + f64::from(min_x) * scale,
            anchor.x + f64::from(max_x) * scale,
            anchor.y + f64::from(min_y) * scale,
            anchor.y + f64::from(max_y) * scale,
        ),
        (art_hx_nm * scale, art_hy_nm * scale),
        layout.placement,
        (layout.block_w, stack_h),
        4.0 * zoom,
    );
    (left_x, block_top_y + row_offset + m.ascent)
}

fn shape_slot_if_missing(
    slot: &mut CachedLine,
    px_size: f32,
    font: &Font,
    ink: Hsla,
    window: &Window,
    scope: &impl SheetPaintScope,
) -> bool {
    if slot.display.is_empty() || slot.line.is_some() {
        return false;
    }
    slot.line = Some(shape_display_line(
        &slot.display,
        px(px_size),
        font,
        ink,
        window,
        scope,
    ));
    true
}

fn part_slot_widths(part: &Part, slots: &PartLines, bucket: FontBucket) -> (f64, f64) {
    let desig_w = if part.designator.is_empty() {
        0.0
    } else {
        line_metrics(Some(&slots.designator), &part.designator, bucket).width
    };
    let value_w = if part.value.is_empty() {
        0.0
    } else {
        // Paste-preview slots never set `value_text`; they paint the raw clipboard text.
        let text = if slots.value_text.is_empty() {
            part.value.as_ref()
        } else {
            slots.value_text.as_str()
        };
        line_metrics(Some(&slots.value), text, bucket).width
    };
    (desig_w, value_w)
}

fn paint_line_glyphs(
    line: &ShapedLine,
    bucket: FontBucket,
    origin_x: f32,
    baseline_y: f32,
    color: Hsla,
    window: &mut Window,
    scope: &impl SheetPaintScope,
) {
    let bucket_px = bucket.pixels();
    let scale = font_scale_f32(line, bucket);
    for run in &line.runs {
        for glyph in &run.glyphs {
            let pos = point(
                px(origin_x + f32::from(glyph.position.x) * scale),
                px(baseline_y + f32::from(glyph.position.y) * scale),
            );
            scope.gpui(|| {
                let result = if glyph.is_emoji {
                    window.paint_emoji(pos, run.font_id, glyph.id, bucket_px)
                } else {
                    window.paint_glyph(pos, run.font_id, glyph.id, bucket_px, color)
                };
                if let Err(error) = result {
                    eprintln!("sheet glyph: {error}");
                }
            });
        }
    }
}

struct PartSlotPaint<'a> {
    part: &'a Part,
    def: &'a SymbolDef,
    art: Rect,
    slots: &'a PartLines,
    placement: LabelPlacement,
    offsets: (Option<Pt>, Option<Pt>),
    /// D5 / T8.2: `(designator, value)` layer flags; a hidden line still sizes the block.
    shown: (bool, bool),
    bucket: FontBucket,
    style: (Hsla, Hsla, bool, &'static omnia_theme::Theme),
    view: GlyphEmitView<'a>,
}

fn emit_glyph_line(
    line: &ShapedLine,
    bucket: FontBucket,
    (left_x, baseline_y): (f64, f64),
    (color, rail_bg): (Hsla, Option<Hsla>),
    view: GlyphEmitView<'_>,
    window: &mut Window,
    scope: &impl SheetPaintScope,
) -> bool {
    let zoom = view.camera.zoom();
    let v_left = f32::from(view.viewport.left());
    let v_right = f32::from(view.viewport.right());
    let v_top = f32::from(view.viewport.top());
    let v_bottom = f32::from(view.viewport.bottom());

    let scale = font_scale_f32(line, bucket);
    let origin_x = snap_logical(left_x, view.scale_factor) as f32;
    let baseline_y = snap_logical(baseline_y, view.scale_factor) as f32;
    let top_y = baseline_y - f32::from(line.ascent) * scale;
    let bottom_y = baseline_y + f32::from(line.descent).max(0.0) * scale;
    let right_x = origin_x + f32::from(line.width) * scale;
    let margin = if rail_bg.is_some() {
        (RAIL_MARGIN_PX * zoom) as f32
    } else {
        0.0
    };
    if right_x + margin < v_left
        || origin_x - margin > v_right
        || bottom_y + margin * 0.5 < v_top
        || top_y - margin * 0.5 > v_bottom
    {
        return false;
    }

    if let Some(bg) = rail_bg {
        let bounds = Bounds::from_corners(
            point(px(origin_x - margin), px(top_y - margin * 0.5)),
            point(px(right_x + margin), px(bottom_y + margin * 0.5)),
        );
        scope.gpui(|| {
            window.paint_quad(super::instruments::rounded(bounds, px(margin), bg));
        });
    }

    paint_line_glyphs(line, bucket, origin_x, baseline_y, color, window, scope);
    true
}

fn paint_part_slots(spec: PartSlotPaint<'_>, window: &mut Window, scope: &impl SheetPaintScope) {
    let PartSlotPaint {
        part: moved_part,
        def,
        art,
        slots,
        placement,
        offsets,
        shown,
        bucket,
        style: (valid_ink, invalid_ink, valid, theme),
        view,
    } = spec;
    let has_both = !moved_part.designator.is_empty() && !moved_part.value.is_empty();
    let (desig_w, value_w) = part_slot_widths(moved_part, slots, bucket);
    let block_w = desig_w.max(value_w);

    for (is_value, slot, manual_offset, show) in [
        (false, &slots.designator, offsets.0, shown.0),
        (true, &slots.value, offsets.1, shown.1),
    ] {
        if !show {
            continue;
        }
        let Some(line) = slot.line.as_ref() else {
            continue;
        };
        let m = metrics_from_shaped(line, bucket);
        let layout = PartLabelLayout {
            placement,
            is_value,
            has_both,
            block_w,
        };
        let (left_x, baseline_y) =
            part_label_origin(manual_offset, moved_part, def, art, layout, m, view.camera);
        let rail = is_value && def.class == omnia_symbols::SymbolClass::PowerRail;
        let (color, rail_bg) = if rail {
            if valid {
                (
                    super::gpui_color(theme.stage_tag_text).opacity(valid_ink.a),
                    Some(super::gpui_color(theme.stage_tag_bg).opacity(valid_ink.a)),
                )
            } else {
                (invalid_ink, Some(invalid_ink.opacity(0.22)))
            }
        } else if valid {
            (valid_ink, None)
        } else {
            (invalid_ink, None)
        };
        emit_glyph_line(
            line,
            bucket,
            (left_x, baseline_y),
            (color, rail_bg),
            view,
            window,
            scope,
        );
    }
}

fn preview_placement(
    settled: LabelPlacement,
    orig_orient: Orient,
    moved_part: &Part,
    def: &SymbolDef,
    by: Orient,
) -> LabelPlacement {
    if by == Orient::IDENTITY || moved_part.orient == orig_orient {
        return settled;
    }
    let orig_probe = Part {
        orient: orig_orient,
        ..moved_part.clone()
    };
    let orig_candidates = candidate_placements(&orig_probe, def);
    let idx = orig_candidates
        .iter()
        .position(|&p| p == settled)
        .unwrap_or(0);
    candidate_placements(moved_part, def)[idx]
}

fn isometry_orient(transform: Isometry) -> Orient {
    match transform {
        Isometry::Translate(_) => Orient::IDENTITY,
        Isometry::Reorient { by, .. } | Isometry::Transform { by, .. } => by,
    }
}

fn clamp_i64_pt(x64: i64, y64: i64) -> (Pt, bool) {
    let limit = i64::from(SHEET_LIMIT_NM);
    let in_bounds = (-limit..=limit).contains(&x64) && (-limit..=limit).contains(&y64);
    (
        Pt {
            x: x64.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            y: y64.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        },
        in_bounds,
    )
}

fn transform_pt_clamped(transform: Isometry, p: Pt) -> (Pt, bool) {
    if let Ok(pt) = transform.apply(p) {
        return (pt, true);
    }
    let (x64, y64) = match transform {
        Isometry::Translate(delta) => (
            i64::from(p.x) + i64::from(delta.x),
            i64::from(p.y) + i64::from(delta.y),
        ),
        Isometry::Reorient { pivot, by } => {
            let (rx, ry) = crate::tool::paste::apply_orient_i64(
                by,
                i64::from(p.x) - i64::from(pivot.x),
                i64::from(p.y) - i64::from(pivot.y),
            );
            (i64::from(pivot.x) + rx, i64::from(pivot.y) + ry)
        }
        Isometry::Transform { delta, pivot, by } => {
            let (rx, ry) = crate::tool::paste::apply_orient_i64(
                by,
                i64::from(p.x) - i64::from(pivot.x),
                i64::from(p.y) - i64::from(pivot.y),
            );
            (
                i64::from(pivot.x) + rx + i64::from(delta.x),
                i64::from(pivot.y) + ry + i64::from(delta.y),
            )
        }
    };
    clamp_i64_pt(x64, y64)
}

fn offset_pt_clamped(at: Pt, orient: Orient, local: Pt) -> (Pt, bool) {
    let (rx, ry) =
        crate::tool::paste::apply_orient_i64(orient, i64::from(local.x), i64::from(local.y));
    clamp_i64_pt(i64::from(at.x) + rx, i64::from(at.y) + ry)
}

fn point_near_rect(world: Pt, rect: Rect, tol_nm: i64) -> bool {
    let wx = i64::from(world.x);
    let wy = i64::from(world.y);
    wx >= i64::from(rect.min.x) - tol_nm
        && wx <= i64::from(rect.max.x) + tol_nm
        && wy >= i64::from(rect.min.y) - tol_nm
        && wy <= i64::from(rect.max.y) + tol_nm
}

fn point_segment_within_sq(p: Pt, a: (i32, i32), b: (i32, i32), tol_sq: i128) -> bool {
    let vx = i128::from(b.0) - i128::from(a.0);
    let vy = i128::from(b.1) - i128::from(a.1);
    let wx = i128::from(p.x) - i128::from(a.0);
    let wy = i128::from(p.y) - i128::from(a.1);
    let len_sq = vx * vx + vy * vy;
    if len_sq == 0 {
        return wx * wx + wy * wy <= tol_sq;
    }
    let dot = wx * vx + wy * vy;
    if dot <= 0 {
        return wx * wx + wy * wy <= tol_sq;
    }
    if dot >= len_sq {
        let ex = i128::from(p.x) - i128::from(b.0);
        let ey = i128::from(p.y) - i128::from(b.1);
        return ex * ex + ey * ey <= tol_sq;
    }
    let cross = wx * vy - wy * vx;
    cross * cross <= tol_sq * len_sq
}

fn point_in_closed_subpath(p: Pt, segs: &[ArtSegment]) -> bool {
    let px = i64::from(p.x);
    let py = i64::from(p.y);
    let mut inside = false;
    for seg in segs {
        let x1 = i64::from(seg.a.0);
        let y1 = i64::from(seg.a.1);
        let x2 = i64::from(seg.b.0);
        let y2 = i64::from(seg.b.1);
        if (y1 > py) != (y2 > py) {
            let cross = (x2 - x1) * (py - y1);
            let dy = y2 - y1;
            let hit = if dy > 0 {
                (px - x1) * dy < cross
            } else {
                (px - x1) * dy > cross
            };
            if hit {
                inside = !inside;
            }
        }
    }
    inside
}

/// Computes horizontal screen `(left_x, baseline_y)` for one pin number, nudged inward along its
/// lead so it stays clear of the lead and connected wire.
fn pin_number_origin(
    part: &Part,
    def: &SymbolDef,
    local_pin: Pt,
    m: LineMetrics,
    camera: &Camera,
) -> (f64, f64) {
    let zoom = camera.zoom();
    let pin_local = part.orient.apply(local_pin);
    if def.class == omnia_symbols::SymbolClass::Instrument {
        let offset = part.orient.apply(Pt { x: 0, y: 1_270_000 });
        let p = camera.world_to_screen(part.at + pin_local + offset);
        return (p.x - m.width * 0.5, p.y + (m.ascent - m.descent) * 0.5);
    }
    let mid_local = part.orient.apply(Pt {
        x: def.bounds.min.x.midpoint(def.bounds.max.x),
        y: def.bounds.min.y.midpoint(def.bounds.max.y),
    });
    let inward_x = i64::from(mid_local.x) - i64::from(pin_local.x);
    let inward_y = i64::from(mid_local.y) - i64::from(pin_local.y);
    let pin_screen = camera.world_to_screen(part.at + pin_local);
    let offset = 4.0 * zoom;
    let vgap = 3.0 * zoom;

    if inward_x.abs() >= inward_y.abs() {
        let baseline_y = pin_screen.y - vgap;
        let left_x = if inward_x < 0 {
            pin_screen.x - offset - m.width
        } else {
            pin_screen.x + offset
        };
        (left_x, baseline_y)
    } else {
        let left_x = pin_screen.x + offset;
        let baseline_y = if inward_y > 0 {
            pin_screen.y + vgap + m.ascent
        } else {
            pin_screen.y - vgap
        };
        (left_x, baseline_y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::{MAX_ZOOM, MIN_ZOOM};
    use gpui::{Bounds, size};
    use omnia_doc::{
        Command, EmbeddedParamSpec, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding, FiniteF64,
        Label, Orient, ParamKind, ParamValue, Params, Part, PinRole, PlaceDef, PrimitiveKind,
    };

    fn viewport() -> Bounds<Pixels> {
        Bounds::new(point(px(0.0), px(0.0)), size(px(1280.0), px(800.0)))
    }

    #[test]
    fn d6_optocoupler_label_clears_enclosure_in_every_orientation() {
        let library = SymbolLibrary::builtin();
        let symbol = library.by_name("Optocoupler-Omnia-NPN").unwrap();
        let def = library.get(symbol);
        let art = parse_symbol_art(def, &mut Vec::new(), &mut Vec::new()).0;
        for orient in Orient::ALL {
            let part = Part {
                symbol,
                orient,
                at: Pt::ZERO,
                designator: "U1".into(),
                value: "".into(),
            };
            let (x0, x1, y0, y1) = oriented_rect_nm(&part, art);
            let body = Rect {
                min: Pt { x: x0, y: y0 },
                max: Pt { x: x1, y: y1 },
            };
            for &placement in candidate_placements(&part, def) {
                let label = placement_world_rect(
                    &part,
                    def,
                    art,
                    placement,
                    (21.0 * PX_TO_NM_100) as i32,
                    (18.0 * PX_TO_NM_100) as i32,
                );
                assert!(!rects_overlap(body, label), "{orient:?} {placement:?}");
            }
        }
    }

    #[test]
    fn k9_k11_bucket_thresholds_and_d5_drop_order() {
        assert_eq!(FontBucket::from_logical(6.49), None);
        assert_eq!(FontBucket::from_logical(0.0), None);
        assert_eq!(FontBucket::from_logical(-5.0), None);
        assert_eq!(FontBucket::from_logical(f64::NAN), None);
        assert_eq!(FontBucket::from_logical(6.5).unwrap().pixels(), px(6.5));
        assert_eq!(FontBucket::from_logical(6.74).unwrap().pixels(), px(6.5));
        assert_eq!(FontBucket::from_logical(6.75).unwrap().pixels(), px(7.0));
        assert_eq!(FontBucket::from_logical(17.0).unwrap().pixels(), px(17.0));
        assert_eq!(FontBucket::from_logical(13.0).unwrap().pixels(), px(13.0));
        // Upper cap bounds the atlas at K4's 3200% zoom.
        assert_eq!(
            FontBucket::from_logical(PART_LABEL_PX * MAX_ZOOM)
                .unwrap()
                .pixels(),
            px(MAX_FONT_PX as f32)
        );

        // D5/K9 drop order: net labels (< 50%), then designators/values (< 38.24%), then pin
        // numbers together with junction dots (< 31.25% = 2.5 px junction threshold).
        let cam_100 = Camera::new(Pt::ZERO, 1.0, viewport());
        assert_eq!(pin_number_bucket(&cam_100).unwrap().pixels(), px(13.0));

        let cam_50 = Camera::new(Pt::ZERO, 0.5, viewport());
        assert_eq!(
            FontBucket::from_logical(NET_LABEL_PX * 0.5)
                .unwrap()
                .pixels(),
            px(6.5)
        );
        assert_eq!(pin_number_bucket(&cam_50).unwrap().pixels(), px(6.5));

        // 0.45x: 13 px net labels hide (< 6.5 px), 17 px part labels and pin numbers remain.
        let cam_45 = Camera::new(Pt::ZERO, 0.45, viewport());
        assert_eq!(FontBucket::from_logical(NET_LABEL_PX * 0.45), None);
        assert!(FontBucket::from_logical(PART_LABEL_PX * 0.45).is_some());
        assert_eq!(pin_number_bucket(&cam_45).unwrap().pixels(), px(6.0));

        // 0.35x: all ordinary text hides (< 6.5 px), while pin numbers remain visible above K9's
        // 2.5 px pin/junction threshold (D5 drop order).
        let cam_35 = Camera::new(Pt::ZERO, 0.35, viewport());
        assert_eq!(FontBucket::from_logical(PART_LABEL_PX * 0.35), None);
        assert_eq!(FontBucket::from_logical(NET_LABEL_PX * 0.35), None);
        assert_eq!(pin_number_bucket(&cam_35).unwrap().pixels(), px(4.5));

        // Exact 31.25% boundary: junction diameter = 2.5 px -> pin numbers visible.
        let cam_boundary = Camera::new(Pt::ZERO, 0.3125, viewport());
        assert_eq!(pin_number_bucket(&cam_boundary).unwrap().pixels(), px(4.0));

        // 0.30x (< 31.25%): junction diameter = 2.4 px < 2.5 px -> pin numbers hidden too.
        let cam_30 = Camera::new(Pt::ZERO, 0.30, viewport());
        assert_eq!(FontBucket::from_logical(PART_LABEL_PX * 0.30), None);
        assert_eq!(pin_number_bucket(&cam_30), None);

        let cam_min = Camera::new(Pt::ZERO, MIN_ZOOM, viewport());
        assert_eq!(pin_number_bucket(&cam_min), None);
    }

    #[test]
    fn k9_visible_label_cap_culls_offscreen_first_and_breaks_ties_by_geometry_then_id() {
        let library = SymbolLibrary::builtin();
        let resistor = library.get(library.by_name("Resistor-IEEE-Standard").unwrap());
        let mut doc = Doc::new();
        // 400 on-screen parts -> 400 designators (17 px) + 400 values (17 px) + 800 pins (13 px),
        // plus 200 on-screen net labels (13 px) = 1,800 visible candidates.
        for i in 0..400 {
            let at = Pt {
                x: (i % 20 - 10) * 6 * GRID_NM,
                y: (i / 20 - 10) * 6 * GRID_NM,
            };
            doc.apply(Command::PlacePart {
                part: Part {
                    symbol: resistor.id,
                    at,
                    orient: Orient::IDENTITY,
                    designator: format!("R{i}").into(),
                    value: format!("{i}k").into(),
                },
                local_pins: resistor.pins.iter().map(|p| p.at).collect(),
                local_bounds: resistor.bounds,
                def: omnia_doc::PlaceDef::Unmodelled,
                params: omnia_doc::Params::new(),
            })
            .unwrap();
        }
        // Add an off-screen part placed far above the viewport (even better y priority!) whose
        // label is outside the viewport; it must be culled BEFORE the 700-label cap.
        let offscreen_change = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: resistor.id,
                    at: Pt {
                        x: 0,
                        y: -150 * GRID_NM,
                    },
                    orient: Orient::IDENTITY,
                    designator: "ROFF".into(),
                    value: "999k".into(),
                },
                local_pins: resistor.pins.iter().map(|p| p.at).collect(),
                local_bounds: resistor.bounds,
                def: omnia_doc::PlaceDef::Unmodelled,
                params: omnia_doc::Params::new(),
            })
            .unwrap();
        let ItemId::Part(offscreen_id) = offscreen_change.added[0] else {
            unreachable!()
        };
        for i in 0..200 {
            doc.apply(Command::AddLabel(Label {
                at: Pt {
                    x: (i % 20 - 10) * 6 * GRID_NM,
                    y: (i / 20 - 5) * 6 * GRID_NM,
                },
                text: format!("N{i}").into(),
            }))
            .unwrap();
        }

        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(4000.0), px(4000.0)));
        let camera = Camera::new(Pt::ZERO, 1.0, bounds);
        let mut items = Vec::new();
        doc.query(camera.visible(), &mut items);
        // Deliberately inject the off-screen part into the query slice to prove collect_candidates
        // itself rejects off-screen labels before applying the 700 cap.
        items.push(ItemId::Part(offscreen_id));
        items.sort_unstable_by_key(|id| match *id {
            ItemId::Part(id) => (0, id.0),
            ItemId::Wire(id) => (1, id.0),
            ItemId::Label(id) => (2, id.0),
        });
        let parts_end = items.partition_point(|id| matches!(id, ItemId::Part(_)));
        let wires_end = items.partition_point(|id| !matches!(id, ItemId::Label(_)));

        let ink = crate::sheet::gpui_color(omnia_theme::GRAPHITE.stage_ink);
        let ink_secondary = crate::sheet::gpui_color(omnia_theme::GRAPHITE.stage_ink_secondary);
        let buckets = Buckets {
            part: FontBucket::from_logical(PART_LABEL_PX),
            net: FontBucket::from_logical(NET_LABEL_PX),
            pin: pin_number_bucket(&camera),
        };
        let frame = TextFrame {
            doc: &doc,
            parts: &items[..parts_end],
            labels: &items[wires_end..],
            hidden: &[],
            hidden_part_labels: &[],
            reserved_follow_labels: 0,
            layers: LayerVisibility::ALL,
            camera: &camera,
            viewport: bounds,
            scale_factor: 1.0,
            ink,
            ink_secondary,
            theme: &omnia_theme::GRAPHITE,
        };
        let mut cache = TextCache::new();
        cache.sync(&doc);
        let initial_cap = cache.candidates.capacity();
        cache.collect_candidates(&frame, buckets, None, &());
        assert_eq!(cache.candidates.len(), MAX_VISIBLE_LABELS);
        assert_eq!(
            cache.candidates.capacity(),
            initial_cap,
            "candidate buffer must never reallocate"
        );
        // Off-screen label never enters the 700 quota.
        assert!(
            cache.candidates.iter().all(|c| c.id != offscreen_id.0),
            "off-screen label must be culled before the 700-label cap"
        );
        // Every kept label is 17 px; every 13 px label was hidden first.
        assert!(
            cache
                .candidates
                .iter()
                .all(|c| c.bucket == FontBucket::from_logical(PART_LABEL_PX).unwrap())
        );
        // Equal-size ties break by world geometry (y, x) BEFORE kind: the top 350 parts keep BOTH
        // their Designator and Value (350 + 350 = 700), rather than keeping bottom-row designators
        // over top-row values.
        let desigs = cache
            .candidates
            .iter()
            .filter(|c| c.kind == LabelKind::Designator)
            .count();
        let values = cache
            .candidates
            .iter()
            .filter(|c| c.kind == LabelKind::Value)
            .count();
        assert_eq!(desigs, 350);
        assert_eq!(values, 350);

        // Reversed input slice produces the exact same kept set (determinism).
        let mut reversed_parts = items[..parts_end].to_vec();
        reversed_parts.reverse();
        let frame_rev = TextFrame {
            parts: &reversed_parts,
            ..frame
        };
        let mut cache2 = TextCache::new();
        cache2.sync(&doc);
        cache2.collect_candidates(&frame_rev, buckets, None, &());
        let keys = |c: &TextCache| -> Vec<_> {
            c.candidates
                .iter()
                .map(|x| (x.kind, x.id, x.extra, x.bucket))
                .collect()
        };
        assert_eq!(keys(&cache), keys(&cache2));
    }

    #[test]
    fn multiline_net_labels_flatten_distinctly_without_truncating() {
        let a = escape_single_line("BUS\nA");
        let b = escape_single_line("BUS\nB");
        let c = escape_single_line("BUS\r\nA");
        let d = escape_single_line("BUS A");
        let lit_n = escape_single_line("BUS\\nA");
        let lit_r = escape_single_line("BUS\\r\\nA");
        let lit_bs = escape_single_line("BUS\\A");

        for s in [&a, &b, &c, &d, &lit_n, &lit_r, &lit_bs] {
            assert!(!s.contains('\n') && !s.contains('\r'));
        }
        assert_ne!(a, b, "BUS\\nA and BUS\\nB must stay visually distinct");
        assert_ne!(
            a, lit_n,
            "actual newline and literal \\n must stay visually distinct"
        );
        assert_ne!(
            c, lit_r,
            "actual CRLF and literal \\r\\n must stay visually distinct"
        );
        assert_ne!(a, c);
        assert_ne!(a, d);
        assert_eq!(a.as_str(), "BUS\\nA");
        assert_eq!(b.as_str(), "BUS\\nB");
        assert_eq!(c.as_str(), "BUS\\r\\nA");
        assert_eq!(lit_n.as_str(), "BUS\\\\nA");
        assert_eq!(lit_r.as_str(), "BUS\\\\r\\\\nA");
        assert_eq!(lit_bs.as_str(), "BUS\\\\A");

        assert!(matches_escaped(a.as_str(), "BUS\nA"));
        assert!(!matches_escaped(a.as_str(), "BUS\\nA"));
        assert!(!matches_escaped(a.as_str(), "BUS\nB"));
        assert!(matches_escaped(lit_n.as_str(), "BUS\\nA"));
        assert!(!matches_escaped(lit_n.as_str(), "BUS\nA"));
        assert!(matches_escaped(c.as_str(), "BUS\r\nA"));
        assert!(matches_escaped("VCC", "VCC"));
        assert!(!matches_escaped("VCC", "VCC\n2"));
        assert!(!matches_escaped("VCC", "VCC\\2"));
    }

    #[test]
    fn edge_crossing_long_net_label_and_text_edit_stay_visible() {
        let library = SymbolLibrary::builtin();
        let resistor = library.get(library.by_name("Resistor-IEEE-Standard").unwrap());
        let mut doc = Doc::new();
        let bounds = viewport();
        let camera_initial = Camera::new(Pt::ZERO, 1.0, bounds);
        let view0 = camera_initial.visible();

        // 1. Place a net label `"I"` inside the initial viewport so it gets shaped & cached,
        //    then pan the camera right so its anchor is just off the left edge (-10 logical px):
        //    `"I"` is now off-screen (still cached!), then edit `"I"` -> `"WW"` without moving the
        //    camera and verify `sync()` invalidates the stale `"I"` width and edge-band shaping
        //    admits `"WW"` immediately.
        let label_anchor = Pt {
            x: view0.min.x + 2 * GRID_NM,
            y: 0,
        };
        let add = doc
            .apply(Command::AddLabel(Label {
                at: label_anchor,
                text: "I".into(),
            }))
            .unwrap();
        let ItemId::Label(label_id) = add.added[0] else {
            unreachable!()
        };

        // 2. Place a vertical resistor (RightCenter label overhanging rightward, `or > ol`) far
        //    enough off the left edge of the panned viewport that its indexed bounds miss both
        //    `camera.visible()` AND any unmirrored `ol + extra_nm` padding, while its long
        //    right-hand designator still extends into the viewport.
        let mut camera = Camera::new(Pt::ZERO, 1.0, bounds);
        // Pan right by 2*20 + 12 = 52 logical px so `label_anchor` sits at screen x = -12 px
        // (`left_x = -10 px`: `"I"` is ~4–8 px wide -> offscreen; `"WW"` is ~20 px wide -> visible).
        camera.pan_by(point(-52.0, 0.0));
        let view = camera.visible();
        let edge_part_x = view.min.x - 5 * GRID_NM;
        let part_add = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: resistor.id,
                    at: Pt {
                        x: edge_part_x,
                        y: 4 * GRID_NM,
                    },
                    orient: Orient::ROT_90,
                    designator: "REDGE_LONG_LABEL".into(),
                    value: "100kOhm".into(),
                },
                local_pins: resistor.pins.iter().map(|p| p.at).collect(),
                local_bounds: resistor.bounds,
                def: omnia_doc::PlaceDef::Unmodelled,
                params: omnia_doc::Params::new(),
            })
            .unwrap();
        let ItemId::Part(edge_part_id) = part_add.added[0] else {
            unreachable!()
        };

        let mut app = gpui::TestApp::new();
        let mut window = app.open_window_with_options(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, _| gpui::Empty,
        );
        let mut cache = TextCache::new();
        let ink = crate::sheet::gpui_color(omnia_theme::GRAPHITE.stage_ink);
        let ink2 = crate::sheet::gpui_color(omnia_theme::GRAPHITE.stage_ink_secondary);
        let buckets = Buckets {
            part: FontBucket::from_logical(PART_LABEL_PX),
            net: FontBucket::from_logical(NET_LABEL_PX),
            pin: pin_number_bucket(&camera),
        };

        window.update(|_, window, _| {
            // Frame 1 at initial camera: `"I"` is inside viewport and gets shaped & cached.
            cache.sync(&doc);
            let area0 = cache.expanded_query_area(&camera_initial, buckets).unwrap();
            doc.query(area0, &mut cache.query_buf);
            let frame0 = TextFrame {
                doc: &doc,
                parts: &[],
                labels: &[],
                hidden: &[],
                hidden_part_labels: &[],
                reserved_follow_labels: 0,
                layers: LayerVisibility::ALL,
                camera: &camera_initial,
                viewport: bounds,
                scale_factor: 1.0,
                ink,
                ink_secondary: ink2,
                theme: &omnia_theme::GRAPHITE,
            };
            cache.collect_from_query_buf(&frame0, buckets, window, &());
            cache.shape_missing(&frame0, window, &());
            assert!(
                cache.label_lines[label_id.0 as usize].line.is_some(),
                "initial frame must cache shaped line for `I`"
            );

            // Verify asymmetric rightward overhang expands the query's LEFT edge (`min.x`) so the
            // off-left vertical resistor is missing from `camera.visible()` but found by
            // `expanded_query_area`.
            assert!(
                cache.max_part_overhang_nm.1 > cache.max_part_overhang_nm.0,
                "RightCenter vertical part must have rightward overhang > leftward overhang: {:?}",
                cache.max_part_overhang_nm
            );
            let mut plain_query = Vec::new();
            doc.query(view, &mut plain_query);
            assert!(
                !plain_query.contains(&ItemId::Part(edge_part_id)),
                "edge part body must be outside plain camera.visible()"
            );

            // Frame 2 at panned camera: `"I"` is discovered by expanded query (still cached) and
            // culled as off-screen; off-left part's rightward-overhanging labels ARE visible!
            let area = cache.expanded_query_area(&camera, buckets).unwrap();
            let left_expansion = view.min.x - area.min.x;
            let right_expansion = area.max.x - view.max.x;
            assert!(
                left_expansion >= cache.max_part_overhang_nm.1
                    && left_expansion > right_expansion,
                "rightward part overhang must expand min.x (left={left_expansion}, right={right_expansion}, overhang={:?})",
                cache.max_part_overhang_nm
            );
            doc.query(area, &mut cache.query_buf);
            assert!(
                cache.query_buf.contains(&ItemId::Label(label_id)),
                "expanded query must still discover off-left `I`"
            );
            assert!(
                cache.query_buf.contains(&ItemId::Part(edge_part_id)),
                "expanded query must expand min.x by rightward part overhang to discover off-left part"
            );
            let frame = TextFrame {
                doc: &doc,
                parts: &[],
                labels: &[],
                hidden: &[],
                hidden_part_labels: &[],
                reserved_follow_labels: 0,
                layers: LayerVisibility::ALL,
                camera: &camera,
                viewport: bounds,
                scale_factor: 1.0,
                ink,
                ink_secondary: ink2,
                theme: &omnia_theme::GRAPHITE,
            };
            cache.collect_from_query_buf(&frame, buckets, window, &());
            assert!(
                cache.candidates.iter().all(|c| c.kind != LabelKind::NetLabel),
                "short cached off-left label `I` must be culled off-screen"
            );
            assert!(
                cache
                    .candidates
                    .iter()
                    .any(|c| c.kind == LabelKind::Designator && c.id == edge_part_id.0),
                "off-left part's rightward-overhanging designator must stay visible"
            );

            // Frame 3: edit `"I"` -> `"WW"` without moving the camera. `sync()` must invalidate
            // the stale cached `"I"` line, and edge-band shaping inside `collect_from_query_buf`
            // must shape `"WW"` before culling (proving `shape_count` increases before
            // `shape_missing`) and admit it into `candidates`.
            doc.apply(Command::SetText {
                item: ItemId::Label(label_id),
                field: omnia_doc::TextField::Label,
                text: "WW".into(),
            })
            .unwrap();
            cache.sync(&doc);
            assert!(
                cache.label_lines[label_id.0 as usize].line.is_none(),
                "sync must clear stale shaped line on text edit"
            );
            let shapes_before = cache.shape_count;
            let area2 = cache.expanded_query_area(&camera, buckets).unwrap();
            doc.query(area2, &mut cache.query_buf);
            let frame2 = TextFrame {
                doc: &doc,
                parts: &[],
                labels: &[],
                hidden: &[],
                hidden_part_labels: &[],
                reserved_follow_labels: 0,
                layers: LayerVisibility::ALL,
                camera: &camera,
                viewport: bounds,
                scale_factor: 1.0,
                ink,
                ink_secondary: ink2,
                theme: &omnia_theme::GRAPHITE,
            };
            cache.collect_from_query_buf(&frame2, buckets, window, &());
            assert!(
                cache.shape_count > shapes_before,
                "edge-band label `WW` must be shaped during collect before viewport culling"
            );
            assert!(
                cache
                    .candidates
                    .iter()
                    .any(|c| c.kind == LabelKind::NetLabel && c.id == label_id.0),
                "widened off-left net label `WW` must immediately enter candidates"
            );
        });
    }

    #[test]
    fn d6_shapes_once_scales_across_buckets_and_reshapes_only_on_text_edit() {
        let library = SymbolLibrary::builtin();
        let resistor = library.get(library.by_name("Resistor-IEEE-Standard").unwrap());
        let mut doc = Doc::new();
        let change = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: resistor.id,
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: "R1".into(),
                    value: "10k".into(),
                },
                local_pins: resistor.pins.iter().map(|p| p.at).collect(),
                local_bounds: resistor.bounds,
                def: omnia_doc::PlaceDef::Unmodelled,
                params: omnia_doc::Params::new(),
            })
            .unwrap();
        let ItemId::Part(part_id) = change.added[0] else {
            unreachable!()
        };
        let label_change = doc
            .apply(Command::AddLabel(Label {
                at: Pt { x: GRID_NM, y: 0 },
                text: "BUS\nA".into(),
            }))
            .unwrap();
        let ItemId::Label(label_id) = label_change.added[0] else {
            unreachable!()
        };

        let mut app = gpui::TestApp::new();
        let bounds = viewport();
        let mut window = app.open_window_with_options(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, _| gpui::Empty,
        );
        let mut cache = TextCache::new();
        let ink = crate::sheet::gpui_color(omnia_theme::GRAPHITE.stage_ink);
        let ink2 = crate::sheet::gpui_color(omnia_theme::GRAPHITE.stage_ink_secondary);

        let run_step =
            |cache: &mut TextCache, doc: &Doc, cam: &Camera, sf: f32, window: &Window| {
                let parts = [ItemId::Part(part_id)];
                let labels = [ItemId::Label(label_id)];
                let frame = TextFrame {
                    doc,
                    parts: &parts,
                    labels: &labels,
                    hidden: &[],
                    hidden_part_labels: &[],
                    reserved_follow_labels: 0,
                    layers: LayerVisibility::ALL,
                    camera: cam,
                    viewport: bounds,
                    scale_factor: sf,
                    ink,
                    ink_secondary: ink2,
                    theme: &omnia_theme::GRAPHITE,
                };
                let buckets = Buckets {
                    part: FontBucket::from_logical(PART_LABEL_PX * cam.zoom()),
                    net: FontBucket::from_logical(NET_LABEL_PX * cam.zoom()),
                    pin: pin_number_bucket(cam),
                };
                cache.sync(doc);
                cache.collect_candidates(&frame, buckets, Some(window), &());
                cache.shape_missing(&frame, window, &());
            };

        window.update(|_, window, _| {
            // Frame 1 at 100%: 1 designator + 1 value + 2 pin numbers + 1 multiline net = 5 shapes,
            // each stored at its 100%-zoom base size (17 px for parts, 13 px for net/pins).
            let mut cam = Camera::new(Pt::ZERO, 1.0, bounds);
            run_step(&mut cache, &doc, &cam, 1.0, window);
            assert_eq!(cache.shape_count, 5);
            assert_eq!(
                cache.part_lines[part_id.0 as usize]
                    .designator
                    .line
                    .as_ref()
                    .unwrap()
                    .font_size,
                px(PART_LABEL_PX as f32)
            );
            assert_eq!(
                cache.label_lines[label_id.0 as usize]
                    .line
                    .as_ref()
                    .unwrap()
                    .font_size,
                px(NET_LABEL_PX as f32)
            );
            assert_eq!(
                cache.label_lines[label_id.0 as usize]
                    .line
                    .as_ref()
                    .unwrap()
                    .text
                    .as_str(),
                "BUS\\nA"
            );

            // Pan at same zoom (including multiline net label): 0 reshapes.
            cam.pan_by(point(13.5, -7.25));
            run_step(&mut cache, &doc, &cam, 1.0, window);
            assert_eq!(cache.shape_count, 5);

            // Slight zoom within the same 0.5 px bucket: 0 reshapes.
            let cam_same = Camera::new(Pt::ZERO, 1.01, bounds);
            run_step(&mut cache, &doc, &cam_same, 1.0, window);
            assert_eq!(cache.shape_count, 5);

            // Zoom across K11 buckets (1.2x -> 20.5 px / 15.5 px, 0.5x -> 8.5 px / 6.5 px):
            // 0 reshapes, and metrics scale linearly to the active bucket.
            let cam_new = Camera::new(Pt::ZERO, 1.2, bounds);
            run_step(&mut cache, &doc, &cam_new, 1.0, window);
            assert_eq!(cache.shape_count, 5);

            let bucket_100 = FontBucket::from_logical(PART_LABEL_PX).unwrap();
            let bucket_120 = FontBucket::from_logical(PART_LABEL_PX * 1.2).unwrap();
            let bucket_50 = FontBucket::from_logical(PART_LABEL_PX * 0.5).unwrap();
            let slot = &cache.part_lines[part_id.0 as usize].designator;
            let m_100 = line_metrics(Some(slot), "R1", bucket_100);
            let m_120 = line_metrics(Some(slot), "R1", bucket_120);
            let m_50 = line_metrics(Some(slot), "R1", bucket_50);
            assert_eq!(m_120.font_size, f64::from(bucket_120.pixels()));
            assert_eq!(m_50.font_size, f64::from(bucket_50.pixels()));
            assert!((m_120.width - m_100.width * (m_120.font_size / PART_LABEL_PX)).abs() < 1e-6);
            assert!((m_50.width - m_100.width * (m_50.font_size / PART_LABEL_PX)).abs() < 1e-6);
            assert!((m_120.ascent - m_100.ascent * (m_120.font_size / PART_LABEL_PX)).abs() < 1e-6);

            let cam_half = Camera::new(Pt::ZERO, 0.5, bounds);
            run_step(&mut cache, &doc, &cam_half, 1.0, window);
            assert_eq!(cache.shape_count, 5);

            // Text edit reshapes only the edited field (still at its base size).
            doc.apply(Command::SetText {
                item: ItemId::Part(part_id),
                field: omnia_doc::TextField::Value,
                text: "47k".into(),
            })
            .unwrap();
            run_step(&mut cache, &doc, &cam_new, 1.0, window);
            assert_eq!(cache.shape_count, 6);
            assert_eq!(
                cache.part_lines[part_id.0 as usize]
                    .value
                    .line
                    .as_ref()
                    .unwrap()
                    .font_size,
                px(PART_LABEL_PX as f32)
            );

            // Scale-factor change (T7.4) never reshapes logical-space lines; glyph rasterisation
            // and origin snapping use the live scale factor on paint.
            run_step(&mut cache, &doc, &cam_new, 1.5, window);
            assert_eq!(cache.shape_count, 6);

            // Revision sync clears emptied field without shrinking slot capacity.
            let part_cap = cache.part_lines.capacity();
            let label_cap = cache.label_lines.capacity();
            doc.apply(Command::SetText {
                item: ItemId::Part(part_id),
                field: omnia_doc::TextField::Value,
                text: "".into(),
            })
            .unwrap();
            cache.sync(&doc);
            assert!(cache.part_lines[part_id.0 as usize].value.line.is_none());
            assert!(
                cache.part_lines[part_id.0 as usize]
                    .designator
                    .line
                    .is_some()
            );

            // Revision sync releases deleted part & label lines while preserving slot capacity.
            doc.apply(Command::Delete {
                items: vec![ItemId::Part(part_id), ItemId::Label(label_id)],
                with_wires: false,
            })
            .unwrap();
            cache.sync(&doc);
            assert!(
                cache.part_lines[part_id.0 as usize]
                    .designator
                    .line
                    .is_none()
            );
            assert!(cache.part_lines[part_id.0 as usize].placed_world.is_none());
            assert!(cache.label_lines[label_id.0 as usize].line.is_none());
            assert_eq!(cache.part_lines.capacity(), part_cap);
            assert_eq!(cache.label_lines.capacity(), label_cap);
        });
    }

    #[test]
    fn d6_base_size_scaling_matches_direct_bucket_shaping() {
        let mut app = gpui::TestApp::new();
        let bounds = viewport();
        let mut window = app.open_window_with_options(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, _| gpui::Empty,
        );
        let cache = TextCache::new();
        let ink = crate::sheet::gpui_color(omnia_theme::GRAPHITE.stage_ink);

        window.update(|_, window, _| {
            for sample in ["R102", "10.0k", "VOUT_CLK"] {
                let text = SharedString::new_static(sample);
                let base_line = shape_display_line(
                    &text,
                    px(PART_LABEL_PX as f32),
                    &cache.semibold,
                    ink,
                    window,
                    &(),
                );
                let base_glyph_ids: Vec<_> = base_line
                    .runs
                    .iter()
                    .flat_map(|r| r.glyphs.iter().map(|g| (r.font_id, g.id)))
                    .collect();

                for target_px in [8.5, 17.0, 34.0, 68.0, MAX_FONT_PX] {
                    let bucket = FontBucket::from_logical(target_px).unwrap();
                    let direct = shape_display_line(
                        &text,
                        bucket.pixels(),
                        &cache.semibold,
                        ink,
                        window,
                        &(),
                    );
                    let direct_glyph_ids: Vec<_> = direct
                        .runs
                        .iter()
                        .flat_map(|r| r.glyphs.iter().map(|g| (r.font_id, g.id)))
                        .collect();
                    assert_eq!(
                        base_glyph_ids, direct_glyph_ids,
                        "glyph ids for {sample} at {target_px} px must match base shape"
                    );

                    let scaled = metrics_from_shaped(&base_line, bucket);
                    // Both cosmic_text (Hinting::Disabled) and DirectWrite (NATURAL) scale glyph
                    // advances linearly; allow a small tolerance for platform line-metric rounding.
                    let width_tol = (target_px * 0.005).max(0.05);
                    let metric_tol = (target_px * 0.02).max(0.25);
                    assert!(
                        (scaled.width - f64::from(direct.width)).abs() <= width_tol,
                        "scaled width {} vs direct {} for {sample} at {target_px} px",
                        scaled.width,
                        f64::from(direct.width)
                    );
                    assert!(
                        (scaled.ascent - f64::from(direct.ascent)).abs() <= metric_tol,
                        "scaled ascent {} vs direct {} for {sample} at {target_px} px",
                        scaled.ascent,
                        f64::from(direct.ascent)
                    );
                    assert!(
                        (scaled.descent - f64::from(direct.descent).max(0.0)).abs() <= metric_tol,
                        "scaled descent {} vs direct {} for {sample} at {target_px} px",
                        scaled.descent,
                        f64::from(direct.descent).max(0.0)
                    );
                }
            }
        });
    }

    #[test]
    fn ub10_prepared_text_cache_is_send_and_matches_sync_deterministically() {
        fn assert_send<T: Send>() {}
        assert_send::<PreparedTextCache>();

        let mut doc = Doc::new();
        let library = SymbolLibrary::builtin();
        let sym = library.by_name("Resistor-IEEE-Standard").unwrap();
        let def = library.get(sym);
        let pins: Vec<Pt> = def.pins.iter().map(|p| p.at).collect();
        for i in 0..8 {
            doc.apply(omnia_doc::Command::PlacePart {
                part: Part {
                    symbol: sym,
                    at: Pt {
                        x: i * 4 * GRID_NM,
                        y: (i % 2) * 3 * GRID_NM,
                    },
                    orient: omnia_doc::Orient::IDENTITY,
                    designator: format!("R{}", i + 1).into(),
                    value: "10k".into(),
                },
                local_pins: pins.clone(),
                local_bounds: def.bounds,
                def: omnia_doc::PlaceDef::Unmodelled,
                params: omnia_doc::Params::new(),
            })
            .unwrap();
        }
        doc.apply(omnia_doc::Command::AddLabel(omnia_doc::Label {
            at: Pt {
                x: 2 * GRID_NM,
                y: -3 * GRID_NM,
            },
            text: "VCC".into(),
        }))
        .unwrap();

        let prepared = PreparedTextCache::prepare(&doc);
        let mut synced = TextCache::new();
        synced.sync(&doc);

        assert_eq!(prepared.0.doc_revision, Some(doc.revision()));
        assert_eq!(prepared.0.doc_lineage, Some(doc.lineage()));
        assert!(prepared.0.is_synced_for(&doc));
        assert_eq!(prepared.0.doc_revision, synced.doc_revision);
        assert_eq!(prepared.0.doc_lineage, synced.doc_lineage);
        assert_eq!(prepared.0.max_net_chars, synced.max_net_chars);
        assert_eq!(prepared.0.max_part_overhang_nm, synced.max_part_overhang_nm);
        assert_eq!(prepared.0.part_lines.len(), synced.part_lines.len());
        for (a, b) in prepared.0.part_lines.iter().zip(synced.part_lines.iter()) {
            assert_eq!(a.designator.display, b.designator.display);
            assert_eq!(a.value.display, b.value.display);
            assert_eq!(a.placement, b.placement);
            assert_eq!(a.placed_world, b.placed_world);
        }
        assert_eq!(prepared.0.label_lines.len(), synced.label_lines.len());
        for (a, b) in prepared.0.label_lines.iter().zip(synced.label_lines.iter()) {
            assert_eq!(a.display, b.display);
        }

        // A different Doc with the same revision must NOT match lineage.
        let mut other = Doc::new();
        for _ in 0..doc.revision() {
            other
                .apply(omnia_doc::Command::AddLabel(omnia_doc::Label {
                    at: Pt::ZERO,
                    text: "OTHER".into(),
                }))
                .unwrap();
        }
        assert_eq!(other.revision(), doc.revision());
        assert_ne!(other.lineage(), doc.lineage());
        assert!(!prepared.0.is_synced_for(&other));
        let mut prepared_cache = prepared.0;
        let runs_before = prepared_cache.placement_runs();
        prepared_cache.sync(&other);
        assert_eq!(prepared_cache.placement_runs(), runs_before + 1);
        assert!(prepared_cache.is_synced_for(&other));
    }

    #[test]
    fn vertical_dc_source_labels_stay_clear_of_circle_and_pins_across_zooms() {
        let library = SymbolLibrary::builtin();
        let dc_sym = library.by_name("Source-COM-DC").unwrap();
        let def = library.get(dc_sym);
        let mut doc = Doc::new();
        let change = doc
            .apply(library.place_command(
                dc_sym,
                Pt::ZERO,
                omnia_doc::Orient::ROT_90,
                "X1".into(),
                "5".into(),
            ))
            .unwrap();
        let ItemId::Part(part_id) = change.added[0] else {
            panic!("expected placed part");
        };
        // Connect wires to both terminals of the vertical source.
        let pins = doc.pins(part_id).unwrap().to_vec();
        doc.apply(omnia_doc::Command::AddWires(vec![
            omnia_doc::Wire {
                a: pins[0],
                b: Pt {
                    x: pins[0].x + 4 * GRID_NM,
                    y: pins[0].y,
                },
            },
            omnia_doc::Wire {
                a: pins[1],
                b: Pt {
                    x: pins[1].x + 4 * GRID_NM,
                    y: pins[1].y,
                },
            },
        ]))
        .unwrap();

        let mut cache = TextCache::new();
        cache.sync(&doc);
        let art = cache.art_bounds[dc_sym.index()];
        let part = doc.part(part_id).unwrap();
        let (art_min_x, art_max_x, _, _) = oriented_rect_nm(part, art);

        let viewport = Bounds::new(point(px(0.0), px(0.0)), gpui::size(px(1200.0), px(800.0)));
        for zoom in [1.0, 2.0, 4.0, 8.0] {
            let camera = Camera::new(Pt::ZERO, zoom, viewport);
            let circle_left_px = camera.world_to_screen(Pt { x: art_min_x, y: 0 }).x;
            let circle_right_px = camera.world_to_screen(Pt { x: art_max_x, y: 0 }).x;
            for field in [TextField::Designator, TextField::Value] {
                let (bounds, _) = cache
                    .part_label_screen_bounds(&doc, part_id, field, &camera, 1.0)
                    .expect("source label must be visible");
                let left = f64::from(bounds.left());
                let right = f64::from(bounds.right());
                assert!(
                    left > circle_right_px + 2.0 || right < circle_left_px - 2.0,
                    "{field:?} overlaps DC source circle at zoom {zoom}: label=[{left:.1}, {right:.1}], circle=[{circle_left_px:.1}, {circle_right_px:.1}]"
                );
                // Also strictly clear of both top and bottom pin coordinates.
                for &pin in &pins {
                    let pin_px = camera.world_to_screen(pin);
                    let overlaps_pin = pin_px.x >= left
                        && pin_px.x <= right
                        && pin_px.y >= f64::from(bounds.top())
                        && pin_px.y <= f64::from(bounds.bottom());
                    assert!(
                        !overlaps_pin,
                        "{field:?} must not overlap pin at zoom {zoom}"
                    );
                }
            }
        }
        let _ = def;
    }

    /// Builds a doc of resistors at `positions` (designators `R1..`), returning part ids.
    fn resistors_at(positions: &[Pt]) -> (Doc, Vec<PartId>) {
        let library = SymbolLibrary::builtin();
        let sym = library.by_name("Resistor-IEEE-Standard").unwrap();
        let mut doc = Doc::new();
        let mut ids = Vec::new();
        for (i, &at) in positions.iter().enumerate() {
            let change = doc
                .apply(library.place_command(
                    sym,
                    at,
                    Orient::IDENTITY,
                    format!("R{}", i + 1).into(),
                    "10k".into(),
                ))
                .unwrap();
            let ItemId::Part(id) = change.added[0] else {
                unreachable!()
            };
            ids.push(id);
        }
        (doc, ids)
    }

    fn set_offset(doc: &mut Doc, part: PartId, field: TextField, offset: Pt) {
        doc.apply(Command::SetPartLabelOffset {
            part,
            field,
            offset: Some(offset),
        })
        .unwrap();
    }

    fn screen_pt(x: f64, y: f64) -> gpui::Point<f64> {
        gpui::Point { x, y }
    }

    /// B10/K14: a part label is hit only inside its own text box: the 4 px tolerance no longer
    /// inflates it, and the priority radius is the only tolerance in play.
    #[test]
    fn part_label_hit_requires_pointer_inside_the_box_without_tolerance() {
        let (mut doc, ids) = resistors_at(&[Pt::ZERO]);
        set_offset(
            &mut doc,
            ids[0],
            TextField::Designator,
            Pt {
                x: 0,
                y: -8 * GRID_NM,
            },
        );
        let mut cache = TextCache::new();
        let camera = Camera::new(Pt::ZERO, 1.0, viewport());
        let tol = crate::selection::hit_tolerance_nm(&camera);
        let (bounds, _) = cache
            .part_label_screen_bounds(&doc, ids[0], TextField::Designator, &camera, 1.0)
            .unwrap();
        let (l, r, t, b) = (
            f64::from(bounds.left()),
            f64::from(bounds.right()),
            f64::from(bounds.top()),
            f64::from(bounds.bottom()),
        );
        let cy = (t + b) / 2.0;
        for inside in [
            screen_pt((l + r) / 2.0, cy),
            screen_pt(l + 0.5, t + 0.5),
            screen_pt(r - 0.5, b - 0.5),
        ] {
            let hit = cache
                .hit_test_part_label(
                    &doc,
                    &camera,
                    inside,
                    1.0,
                    tol,
                    (false, LayerVisibility::ALL),
                )
                .expect("inside the box");
            assert_eq!((hit.part, hit.field), (ids[0], TextField::Designator));
        }
        // Within the old 4 px tolerance, but outside the box: no hit.
        for outside in [
            screen_pt(l - 2.0, cy),
            screen_pt(r + 2.0, cy),
            screen_pt((l + r) / 2.0, t - 2.0),
            screen_pt((l + r) / 2.0, b + 2.0),
        ] {
            assert_eq!(
                cache.hit_test_part_label(
                    &doc,
                    &camera,
                    outside,
                    1.0,
                    tol,
                    (false, LayerVisibility::ALL)
                ),
                None,
                "{outside:?} is outside the label box"
            );
        }
    }

    /// B10: a pin or wire under the pointer keeps priority over a label drawn across it.
    #[test]
    fn part_label_hit_yields_to_pins_and_wires() {
        let (mut doc, ids) = resistors_at(&[Pt::ZERO]);
        let pin = doc.pins(ids[0]).unwrap()[0];
        // Put the designator box across the first pin, extending right and down from it.
        set_offset(
            &mut doc,
            ids[0],
            TextField::Designator,
            Pt {
                x: pin.x - GRID_NM / 20,
                y: pin.y - GRID_NM / 20,
            },
        );
        let mut cache = TextCache::new();
        let camera = Camera::new(Pt::ZERO, 1.0, viewport());
        let tol = crate::selection::hit_tolerance_nm(&camera);
        let at_pin = camera.world_to_screen(pin);
        let (bounds, _) = cache
            .part_label_screen_bounds(&doc, ids[0], TextField::Designator, &camera, 1.0)
            .unwrap();
        assert!(
            f64::from(bounds.left()) <= at_pin.x && at_pin.x <= f64::from(bounds.right()),
            "fixture: the label box must cover the pin"
        );
        assert_eq!(
            cache.hit_test_part_label(
                &doc,
                &camera,
                at_pin,
                1.0,
                tol,
                (false, LayerVisibility::ALL)
            ),
            None,
            "a pin under the pointer wins"
        );
        // Far enough from the pin (beyond the 4 px radius) but still in the box: the label wins.
        let away = screen_pt(at_pin.x + 9.0, at_pin.y + 8.0);
        assert!(
            f64::from(bounds.right()) >= away.x && f64::from(bounds.bottom()) >= away.y,
            "fixture: probe must be inside the box"
        );
        let hit = cache
            .hit_test_part_label(&doc, &camera, away, 1.0, tol, (false, LayerVisibility::ALL))
            .expect("inside the box and clear of the pin");
        assert_eq!((hit.part, hit.field), (ids[0], TextField::Designator));

        // A wire through the box also wins where the pointer is on it.
        doc.apply(Command::AddWires(vec![omnia_doc::Wire {
            a: Pt {
                x: pin.x + 4 * GRID_NM,
                y: pin.y + 3 * GRID_NM,
            },
            b: Pt {
                x: pin.x - 4 * GRID_NM,
                y: pin.y + 3 * GRID_NM,
            },
        }]))
        .unwrap();
        set_offset(
            &mut doc,
            ids[0],
            TextField::Designator,
            Pt {
                x: pin.x,
                y: pin.y + 3 * GRID_NM - GRID_NM / 20,
            },
        );
        let (bounds, _) = cache
            .part_label_screen_bounds(&doc, ids[0], TextField::Designator, &camera, 1.0)
            .unwrap();
        let on_wire = screen_pt(
            f64::from(bounds.left()) + 3.0,
            camera
                .world_to_screen(Pt {
                    x: pin.x,
                    y: pin.y + 3 * GRID_NM,
                })
                .y,
        );
        assert_eq!(
            cache.hit_test_part_label(
                &doc,
                &camera,
                on_wire,
                1.0,
                tol,
                (false, LayerVisibility::ALL)
            ),
            None,
            "a wire under the pointer wins"
        );
    }

    /// AGENTS determinism: overlapping labels resolve by pointer distance to the box centre, then
    /// lowest part id, regardless of insertion order.
    #[test]
    fn part_label_hit_ties_break_by_geometry_then_lowest_id() {
        let spots = [
            Pt::ZERO,
            Pt {
                x: 12 * GRID_NM,
                y: 0,
            },
        ];
        let (mut doc, ids) = resistors_at(&spots);
        // Identical designator boxes for both parts: world origin (0, -8 grid).
        set_offset(
            &mut doc,
            ids[0],
            TextField::Designator,
            Pt {
                x: 0,
                y: -8 * GRID_NM,
            },
        );
        set_offset(
            &mut doc,
            ids[1],
            TextField::Designator,
            Pt {
                x: -12 * GRID_NM,
                y: -8 * GRID_NM,
            },
        );
        let mut cache = TextCache::new();
        let camera = Camera::new(Pt::ZERO, 1.0, viewport());
        let tol = crate::selection::hit_tolerance_nm(&camera);
        let (bounds, _) = cache
            .part_label_screen_bounds(&doc, ids[0], TextField::Designator, &camera, 1.0)
            .unwrap();
        let centre = screen_pt(f64::from(bounds.center().x), f64::from(bounds.center().y));
        let hit = cache
            .hit_test_part_label(
                &doc,
                &camera,
                centre,
                1.0,
                tol,
                (false, LayerVisibility::ALL),
            )
            .unwrap();
        assert_eq!(hit.part, ids[0], "identical boxes: lowest id wins");

        // Shift the second box 6 px right: pointer near its centre but still inside the first.
        let shift = (6.0 / camera.scale()).round() as i32;
        set_offset(
            &mut doc,
            ids[1],
            TextField::Designator,
            Pt {
                x: -12 * GRID_NM + shift,
                y: -8 * GRID_NM,
            },
        );
        let (b1, _) = cache
            .part_label_screen_bounds(&doc, ids[1], TextField::Designator, &camera, 1.0)
            .unwrap();
        let probe = screen_pt(f64::from(b1.center().x), f64::from(b1.center().y));
        assert!(probe.x <= f64::from(bounds.right()), "fixture: inside both");
        let hit = cache
            .hit_test_part_label(
                &doc,
                &camera,
                probe,
                1.0,
                tol,
                (false, LayerVisibility::ALL),
            )
            .unwrap();
        assert_eq!(hit.part, ids[1], "closer box centre beats lower id");
    }

    /// B10: warm Select-tool hover hit-tests query only the area around the pointer, so cost does
    /// not grow with the visible part count, and allocate nothing from our code.
    #[test]
    fn part_label_hover_queries_near_the_pointer_and_allocates_nothing_once_warm() {
        let mut positions = Vec::new();
        for row in 0..30 {
            for col in 0..30 {
                positions.push(Pt {
                    x: col * 6 * GRID_NM,
                    y: row * 6 * GRID_NM,
                });
            }
        }
        let (mut doc, ids) = resistors_at(&positions);
        // One manual label so the overhang is non-trivial.
        set_offset(
            &mut doc,
            ids[0],
            TextField::Value,
            Pt {
                x: 6 * GRID_NM,
                y: -6 * GRID_NM,
            },
        );
        let mut cache = TextCache::new();
        let camera = Camera::new(
            Pt {
                x: 90 * GRID_NM,
                y: 90 * GRID_NM,
            },
            0.5,
            viewport(),
        );
        let tol = crate::selection::hit_tolerance_nm(&camera);
        let mut visible = Vec::new();
        doc.query(camera.visible(), &mut visible);
        let in_view = visible
            .iter()
            .filter(|item| matches!(item, ItemId::Part(_)))
            .count();
        assert!(in_view > 300, "fixture: {in_view} parts visible");
        // Warm every buffer and the placement.
        for i in 0..40 {
            let _ = cache.hit_test_part_label(
                &doc,
                &camera,
                screen_pt(100.0 + f64::from(i) * 17.0, 300.0 + f64::from(i % 5) * 13.0),
                1.0,
                tol,
                (false, LayerVisibility::ALL),
            );
        }
        let prev = crate::sheet::replace_alloc_counter(Some(0));
        let mut max_queried = 0;
        for i in 0..200 {
            let _ = cache.hit_test_part_label(
                &doc,
                &camera,
                screen_pt(
                    60.0 + f64::from(i) * 5.3 % 1100.0,
                    80.0 + f64::from(i) * 3.7 % 650.0,
                ),
                1.0,
                tol,
                (false, LayerVisibility::ALL),
            );
            max_queried = max_queried.max(cache.query_buf.len());
        }
        let allocs = crate::sheet::replace_alloc_counter(prev).unwrap_or(0);
        assert_eq!(allocs, 0, "warm hover hit tests must not allocate (B10)");
        assert!(
            max_queried < 30 && max_queried * 10 < in_view,
            "hover queried {max_queried} items with {in_view} parts in view"
        );
    }

    /// `PD6`: an embedded part whose primary real parameter declares a unit paints the unit on
    /// its value label while the stored `Part::value` stays the raw entered text.
    #[test]
    fn pd6_value_label_shows_the_declared_primary_unit() {
        let library = SymbolLibrary::builtin();
        let symbol = library.by_name("Source-COM-DC").unwrap();
        let sym = library.get(symbol);
        let def = EmbeddedPartDef {
            source_id: "test:vsource-dc".into(),
            content_hash: None,
            name: "DC voltage source".into(),
            category: "Sources".into(),
            description: "".into(),
            designator_prefix: "V".into(),
            symbol,
            local_pins: sym.pins.iter().map(|pin| pin.at).collect(),
            local_bounds: sym.bounds,
            pins: sym
                .pins
                .iter()
                .map(|pin| EmbeddedPin {
                    number: pin.number.into(),
                    name: pin.number.into(),
                    role: PinRole::Power,
                })
                .collect(),
            params: vec![EmbeddedParamSpec {
                name: "dc".into(),
                label: "DC voltage".into(),
                kind: ParamKind::Real {
                    unit: Some("V".into()),
                    min: None,
                    max: None,
                },
                default: ParamValue::Real {
                    raw: "10".into(),
                    value: FiniteF64::new(10.0).unwrap(),
                },
                optional: false,
            }],
            primary_param: Some("dc".into()),
            sim: EmbeddedSimBinding::Primitive {
                kind: PrimitiveKind::VSource,
                terminals: vec![0, 1],
            },
        };
        let local_pins = def.local_pins.clone();
        let local_bounds = def.local_bounds;
        let mut doc = Doc::new();
        doc.apply(Command::PlacePart {
            part: Part {
                symbol,
                at: Pt::ZERO,
                orient: Orient::IDENTITY,
                designator: "V1".into(),
                value: "10".into(),
            },
            local_pins,
            local_bounds,
            def: PlaceDef::Embed(std::sync::Arc::new(def)),
            params: Params::new(),
        })
        .unwrap();

        let mut cache = TextCache::new();
        cache.sync(&doc);
        let slot = &cache.part_lines[0];
        assert_eq!(slot.value_text.as_str(), "10V");
        assert_eq!(slot.value.display.as_str(), "10V");
        assert_eq!(doc.part(PartId(0)).unwrap().value.as_ref(), "10");

        // Review of PR 372: editing the value and undo/redo refresh the cached label text.
        let set = |doc: &mut Doc, raw: &str, value: f64| {
            doc.apply(Command::SetParam {
                part: PartId(0),
                name: "dc".into(),
                value: Some(ParamValue::Real {
                    raw: raw.into(),
                    value: FiniteF64::new(value).unwrap(),
                }),
            })
            .unwrap();
        };
        let label = |cache: &mut TextCache, doc: &Doc| {
            cache.sync(doc);
            let slot = &cache.part_lines[0];
            assert_eq!(slot.value_text.as_str(), slot.value.display.as_str());
            slot.value_text.to_string()
        };
        set(&mut doc, "5", 5.0);
        assert_eq!(label(&mut cache, &doc), "5V");
        set(&mut doc, "7V", 7.0);
        assert_eq!(label(&mut cache, &doc), "7V");
        // Same length as a stale "5V" plus unit would be: the cache must still compare text.
        set(&mut doc, "8", 8.0);
        assert_eq!(label(&mut cache, &doc), "8V");
        assert!(doc.undo().is_some());
        assert_eq!(label(&mut cache, &doc), "7V");
        assert!(doc.undo().is_some());
        assert_eq!(label(&mut cache, &doc), "5V");
        assert!(doc.redo().is_some());
        assert_eq!(label(&mut cache, &doc), "7V");
        assert_eq!(doc.part(PartId(0)).unwrap().value.as_ref(), "7V");
    }

    /// T8.1 / K14: visible component strokes and closed bodies take priority over overlapping
    /// part labels by default, while off-stroke label text and the explicit `prefer_label`
    /// override (`Ctrl`/`Cmd`) keep independent label selection/dragging accessible.
    #[test]
    fn t8_1_hit_order_prefers_visible_body_over_overlapping_label_and_honors_explicit_override() {
        let library = SymbolLibrary::builtin();
        let res_sym = library.by_name("Resistor-IEEE-Standard").unwrap();
        let dc_sym = library.by_name("Source-COM-DC").unwrap();

        let mut doc = Doc::new();
        let r_chg = doc
            .apply(library.place_command(
                res_sym,
                Pt::ZERO,
                Orient::IDENTITY,
                "R_BODY_1".into(),
                "10k".into(),
            ))
            .unwrap();
        let ItemId::Part(r_id) = r_chg.added[0] else {
            panic!("resistor");
        };
        let s_chg = doc
            .apply(library.place_command(
                dc_sym,
                Pt {
                    x: 20 * GRID_NM,
                    y: 0,
                },
                Orient::ROT_90,
                "X1".into(),
                "5".into(),
            ))
            .unwrap();
        let ItemId::Part(s_id) = s_chg.added[0] else {
            panic!("source");
        };

        let mut cache = TextCache::new();
        let camera = Camera::new(Pt::ZERO, 1.0, viewport());
        let tol = crate::selection::hit_tolerance_nm(&camera);

        // 1. Default placement clears the visible symbol geometry for both resistor and rotated
        // circular source, so normal hover/drag still hits the label directly.
        for (id, field) in [(r_id, TextField::Designator), (s_id, TextField::Designator)] {
            let (b, _) = cache
                .part_label_screen_bounds(&doc, id, field, &camera, 1.0)
                .unwrap();
            let c = screen_pt(f64::from(b.center().x), f64::from(b.center().y));
            let hit = cache
                .hit_test_part_label(&doc, &camera, c, 1.0, tol, (false, LayerVisibility::ALL))
                .expect("default label clear of visible body must still hit directly");
            assert_eq!((hit.part, hit.field), (id, field));
        }

        // 2. Move `R_BODY_1` across the resistor body center `(0, 0)` so the left side overlaps the
        // zigzag strokes and the right side extends past the right pin/body bounds into clear space.
        set_offset(
            &mut doc,
            r_id,
            TextField::Designator,
            Pt {
                x: -GRID_NM / 2,
                y: -GRID_NM / 4,
            },
        );
        // Move `X1` inside the circular DC source body away from its pin/arc outline to verify
        // closed-subpath interior containment too.
        set_offset(
            &mut doc,
            s_id,
            TextField::Designator,
            Pt {
                x: -GRID_NM / 3,
                y: -GRID_NM / 3,
            },
        );

        // On the resistor body center: overlaps label AND visible zigzag stroke.
        let on_resistor_body = camera.world_to_screen(Pt::ZERO);
        let (r_bounds, _) = cache
            .part_label_screen_bounds(&doc, r_id, TextField::Designator, &camera, 1.0)
            .unwrap();
        assert!(
            r_bounds.contains(&point(
                px(on_resistor_body.x as f32),
                px(on_resistor_body.y as f32)
            )),
            "fixture: designator must overlap resistor center"
        );
        assert_eq!(
            cache.hit_test_part_label(
                &doc,
                &camera,
                on_resistor_body,
                1.0,
                tol,
                (false, LayerVisibility::ALL)
            ),
            None,
            "overlapping visible resistor stroke must prefer part body by default"
        );
        assert_eq!(
            cache
                .hit_test_part_label(
                    &doc,
                    &camera,
                    on_resistor_body,
                    1.0,
                    tol,
                    (true, LayerVisibility::ALL)
                )
                .map(|h| (h.part, h.field)),
            Some((r_id, TextField::Designator)),
            "explicit prefer_label override must target overlapping resistor label"
        );

        // Inside the DC source circle interior (at part center):
        let on_circle_interior = camera.world_to_screen(Pt {
            x: 20 * GRID_NM,
            y: 0,
        });
        assert_eq!(
            cache.hit_test_part_label(
                &doc,
                &camera,
                on_circle_interior,
                1.0,
                tol,
                (false, LayerVisibility::ALL)
            ),
            None,
            "inside closed source circle must prefer part body by default"
        );
        assert_eq!(
            cache
                .hit_test_part_label(
                    &doc,
                    &camera,
                    on_circle_interior,
                    1.0,
                    tol,
                    (true, LayerVisibility::ALL)
                )
                .map(|h| (h.part, h.field)),
            Some((s_id, TextField::Designator)),
            "explicit prefer_label override must target label inside closed source circle"
        );

        // Zoomed out past MIN_TEXT_PX (6.5 px): neither default nor override hits hidden labels.
        let zoomed_out = Camera::new(Pt::ZERO, 0.25, viewport());
        assert_eq!(
            cache.hit_test_part_label(
                &doc,
                &zoomed_out,
                zoomed_out.world_to_screen(Pt::ZERO),
                1.0,
                crate::selection::hit_tolerance_nm(&zoomed_out),
                (true, LayerVisibility::ALL),
            ),
            None
        );

        // Warm zero-allocation check (B10) for both modes.
        let prev = crate::sheet::replace_alloc_counter(Some(0));
        for prefer in [false, true] {
            let _ = cache.hit_test_part_label(
                &doc,
                &camera,
                on_resistor_body,
                1.0,
                tol,
                (prefer, LayerVisibility::ALL),
            );
            let _ = cache.hit_test_part_label(
                &doc,
                &camera,
                on_circle_interior,
                1.0,
                tol,
                (prefer, LayerVisibility::ALL),
            );
        }
        assert_eq!(
            crate::sheet::replace_alloc_counter(prev).unwrap_or(0),
            0,
            "warm K14 body vs label checks must not allocate (B10)"
        );
    }

    type DrawnKey = (LabelKind, u32, u16);

    /// T8.2: collects, shapes and resolves every label `SheetView` would draw for `doc` under
    /// `layers`, returning each one's logical `(left, baseline)` origin in draw order.
    fn t8_2_drawn(
        cache: &mut TextCache,
        doc: &Doc,
        layers: LayerVisibility,
        camera: &Camera,
        window: &Window,
    ) -> Vec<(DrawnKey, (f64, f64))> {
        let parts: Vec<_> = doc.parts().map(|(id, _)| ItemId::Part(id)).collect();
        let labels: Vec<_> = doc.labels().map(|(id, _)| ItemId::Label(id)).collect();
        let ink = crate::sheet::gpui_color(omnia_theme::GRAPHITE.stage_ink);
        let ink2 = crate::sheet::gpui_color(omnia_theme::GRAPHITE.stage_ink_secondary);
        let frame = TextFrame {
            doc,
            parts: &parts,
            labels: &labels,
            hidden: &[],
            hidden_part_labels: &[],
            reserved_follow_labels: 0,
            layers,
            camera,
            viewport: viewport(),
            scale_factor: 1.0,
            ink,
            ink_secondary: ink2,
            theme: &omnia_theme::GRAPHITE,
        };
        let buckets = Buckets {
            part: FontBucket::from_logical(PART_LABEL_PX * camera.zoom()),
            net: FontBucket::from_logical(NET_LABEL_PX * camera.zoom()),
            pin: pin_number_bucket(camera),
        };
        cache.sync(doc);
        cache.collect_candidates(&frame, buckets, Some(window), &());
        cache.shape_missing(&frame, window, &());
        let ctx = EmitCtx {
            doc,
            camera,
            viewport: viewport(),
            scale_factor: 1.0,
            ink,
            ink_secondary: ink2,
            theme: &omnia_theme::GRAPHITE,
        };
        cache
            .candidates
            .iter()
            .filter_map(|&c| {
                let (_, _, _, x, y) = cache.resolve_candidate(c, &ctx)?;
                Some(((c.kind, c.id, c.extra), (x, y)))
            })
            .collect()
    }

    fn t8_2_doc() -> (Doc, Vec<PartId>, LabelId) {
        let g = GRID_NM;
        let (mut doc, ids) = resistors_at(&[Pt::ZERO, Pt { x: 14 * g, y: 0 }]);
        // R2's designator sits at a custom K15 offset; its value keeps the default block.
        set_offset(
            &mut doc,
            ids[1],
            TextField::Designator,
            Pt { x: 0, y: -7 * g },
        );
        let ItemId::Label(label) = doc
            .apply(Command::AddLabel(Label {
                at: Pt { x: 4 * g, y: 6 * g },
                text: "VCC".into(),
            }))
            .unwrap()
            .added[0]
        else {
            unreachable!()
        };
        (doc, ids, label)
    }

    /// T8.2 / D5: each hidden label kind is neither drawn nor hit, every other label keeps its
    /// exact origin (layout runs on the full label set, a hidden sibling still sizes the part's
    /// block), and K9/D5 zoom thresholds still apply to what remains.
    #[test]
    fn t8_2_hidden_label_kinds_are_not_drawn_and_visible_labels_keep_positions() {
        let (doc, ids, label) = t8_2_doc();
        let mut app = gpui::TestApp::new();
        let mut window = app.open_window_with_options(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(viewport())),
                ..Default::default()
            },
            |_, _| gpui::Empty,
        );
        let camera = Camera::new(
            Pt {
                x: 7 * GRID_NM,
                y: 0,
            },
            1.0,
            viewport(),
        );
        window.update(|_, window, _| {
            let all = t8_2_drawn(
                &mut TextCache::new(),
                &doc,
                LayerVisibility::ALL,
                &camera,
                window,
            );
            for kind in [
                LabelKind::Designator,
                LabelKind::Value,
                LabelKind::NetLabel,
                LabelKind::PinNumber,
            ] {
                assert!(
                    all.iter().any(|(k, _)| k.0 == kind),
                    "fixture draws {kind:?} with every layer on"
                );
            }
            let cases = [
                (
                    LabelKind::Designator,
                    LayerVisibility {
                        designators: false,
                        ..LayerVisibility::ALL
                    },
                ),
                (
                    LabelKind::Value,
                    LayerVisibility {
                        values: false,
                        ..LayerVisibility::ALL
                    },
                ),
                (
                    LabelKind::NetLabel,
                    LayerVisibility {
                        net_names: false,
                        ..LayerVisibility::ALL
                    },
                ),
                (
                    LabelKind::PinNumber,
                    LayerVisibility {
                        pin_numbers: false,
                        ..LayerVisibility::ALL
                    },
                ),
            ];
            for (hidden_kind, layers) in cases {
                // A fresh cache: the hidden sibling has never been shaped by an earlier frame.
                let drawn = t8_2_drawn(&mut TextCache::new(), &doc, layers, &camera, window);
                assert!(
                    drawn.iter().all(|(k, _)| k.0 != hidden_kind),
                    "{hidden_kind:?} hidden must not be drawn"
                );
                let expected: Vec<_> = all
                    .iter()
                    .filter(|(k, _)| k.0 != hidden_kind)
                    .copied()
                    .collect();
                assert_eq!(
                    drawn, expected,
                    "hiding {hidden_kind:?} must leave every other label where it was"
                );
            }
            let none = t8_2_drawn(
                &mut TextCache::new(),
                &doc,
                LayerVisibility {
                    designators: false,
                    values: false,
                    net_names: false,
                    pin_numbers: false,
                    grid: true,
                },
                &camera,
                window,
            );
            assert!(none.is_empty(), "every label kind hidden draws no text");

            // K9/D5 still apply: at 45% net labels are below MIN_TEXT_PX even with net names on,
            // while values and pin numbers remain; hidden designators stay hidden.
            let far = Camera::new(
                Pt {
                    x: 7 * GRID_NM,
                    y: 0,
                },
                0.45,
                viewport(),
            );
            let drawn = t8_2_drawn(
                &mut TextCache::new(),
                &doc,
                LayerVisibility {
                    designators: false,
                    ..LayerVisibility::ALL
                },
                &far,
                window,
            );
            assert!(drawn.iter().any(|(k, _)| k.0 == LabelKind::Value));
            assert!(drawn.iter().any(|(k, _)| k.0 == LabelKind::PinNumber));
            assert!(
                drawn
                    .iter()
                    .all(|(k, _)| k.0 != LabelKind::NetLabel && k.0 != LabelKind::Designator)
            );
        });

        // Hit: hidden part text is never hit; the other field, the part, its pins and the
        // wires still are. A hidden net label is never picked.
        let mut cache = TextCache::new();
        let tol = crate::selection::hit_tolerance_nm(&camera);
        for (field, layers) in [
            (
                TextField::Designator,
                LayerVisibility {
                    designators: false,
                    ..LayerVisibility::ALL
                },
            ),
            (
                TextField::Value,
                LayerVisibility {
                    values: false,
                    ..LayerVisibility::ALL
                },
            ),
        ] {
            for &part in &ids {
                let (bounds, _) = cache
                    .part_label_screen_bounds(&doc, part, field, &camera, 1.0)
                    .unwrap();
                let centre = bounds.center();
                let at = screen_pt(f64::from(centre.x), f64::from(centre.y));
                let shown = cache
                    .hit_test_part_label(&doc, &camera, at, 1.0, tol, (true, LayerVisibility::ALL))
                    .expect("visible label is hit");
                assert_eq!((shown.part, shown.field), (part, field));
                for prefer in [false, true] {
                    let hit =
                        cache.hit_test_part_label(&doc, &camera, at, 1.0, tol, (prefer, layers));
                    assert!(
                        hit.is_none_or(|h| h.field != field),
                        "hidden {field:?} of {part:?} must not be hit"
                    );
                }
                let other = if field == TextField::Designator {
                    TextField::Value
                } else {
                    TextField::Designator
                };
                let (bounds, _) = cache
                    .part_label_screen_bounds(&doc, part, other, &camera, 1.0)
                    .unwrap();
                let centre = bounds.center();
                let at = screen_pt(f64::from(centre.x), f64::from(centre.y));
                let hit = cache
                    .hit_test_part_label(&doc, &camera, at, 1.0, tol, (true, layers))
                    .expect("the visible sibling still hits");
                assert_eq!((hit.part, hit.field), (part, other));
            }
        }
        let mut scratch = Vec::new();
        let library = SymbolLibrary::builtin();
        for &part in &ids {
            let p = doc.part(part).unwrap();
            let pins: Vec<Pt> = library
                .get(p.symbol)
                .pins
                .iter()
                .map(|pin| p.at + p.orient.apply(pin.at))
                .collect();
            for at in std::iter::once(p.at).chain(pins) {
                assert_eq!(
                    crate::selection::hit_test_visible(&doc, at, tol, true, &mut scratch)
                        .map(|h| h.item),
                    Some(ItemId::Part(part)),
                    "the part and its pins still hit with every label hidden"
                );
            }
        }
        let anchor = doc.label(label).unwrap().at;
        assert_eq!(
            crate::selection::hit_test_visible(&doc, anchor, tol, false, &mut scratch)
                .map(|h| h.item),
            Some(ItemId::Label(label))
        );
        assert_eq!(
            crate::selection::hit_test_visible(&doc, anchor, tol, true, &mut scratch),
            None,
            "a hidden net label is never picked"
        );
    }

    /// T8.2 / K9: hidden labels are removed before the 700-label cap, so they take no place
    /// under it and the cap's size-then-geometry order applies to what remains.
    #[test]
    fn t8_2_hidden_labels_take_no_place_under_the_k9_cap() {
        let library = SymbolLibrary::builtin();
        let resistor = library.by_name("Resistor-IEEE-Standard").unwrap();
        let mut doc = Doc::new();
        // 400 parts: 400 designators + 400 values (17 px) + 800 pin numbers (13 px); 200 net
        // labels (13 px). Every part label outranks every 13 px label under the cap.
        for i in 0..400 {
            let at = Pt {
                x: (i % 20 - 10) * 6 * GRID_NM,
                y: (i / 20 - 10) * 6 * GRID_NM,
            };
            doc.apply(library.place_command(
                resistor,
                at,
                Orient::IDENTITY,
                format!("R{i}").into(),
                format!("{i}k").into(),
            ))
            .unwrap();
        }
        for i in 0..200 {
            doc.apply(Command::AddLabel(Label {
                at: Pt {
                    x: (i % 20 - 10) * 6 * GRID_NM,
                    y: (i / 20 - 5) * 6 * GRID_NM + 3 * GRID_NM,
                },
                text: format!("N{i}").into(),
            }))
            .unwrap();
        }
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(4000.0), px(4000.0)));
        let camera = Camera::new(Pt::ZERO, 1.0, bounds);
        let mut items = Vec::new();
        doc.query(camera.visible(), &mut items);
        items.sort_unstable_by_key(|&id| crate::selection::item_sort_key(id));
        let parts_end = items.partition_point(|id| matches!(id, ItemId::Part(_)));
        let wires_end = items.partition_point(|id| !matches!(id, ItemId::Label(_)));
        let ink = crate::sheet::gpui_color(omnia_theme::GRAPHITE.stage_ink);
        let buckets = Buckets {
            part: FontBucket::from_logical(PART_LABEL_PX),
            net: FontBucket::from_logical(NET_LABEL_PX),
            pin: pin_number_bucket(&camera),
        };
        let kept = |layers: LayerVisibility| {
            let frame = TextFrame {
                doc: &doc,
                parts: &items[..parts_end],
                labels: &items[wires_end..],
                hidden: &[],
                hidden_part_labels: &[],
                reserved_follow_labels: 0,
                layers,
                camera: &camera,
                viewport: bounds,
                scale_factor: 1.0,
                ink,
                ink_secondary: ink,
                theme: &omnia_theme::GRAPHITE,
            };
            let mut cache = TextCache::new();
            cache.sync(&doc);
            cache.collect_candidates(&frame, buckets, None, &());
            let count = |kind| cache.candidates.iter().filter(|c| c.kind == kind).count();
            (
                cache.candidates.len(),
                count(LabelKind::Designator),
                count(LabelKind::Value),
                count(LabelKind::NetLabel),
                count(LabelKind::PinNumber),
            )
        };
        // Every layer on: the 800 part labels fill all 700 places.
        assert_eq!(kept(LayerVisibility::ALL), (700, 350, 350, 0, 0));
        // Designators hidden: they take no place; 400 values then 300 13 px labels fill it.
        let (len, d, v, n, p) = kept(LayerVisibility {
            designators: false,
            ..LayerVisibility::ALL
        });
        assert_eq!((len, d, v), (700, 0, 400));
        assert_eq!(n + p, 300);
        // Designators and values hidden: 1,000 13 px labels compete for the 700 places.
        let (len, d, v, n, p) = kept(LayerVisibility {
            designators: false,
            values: false,
            ..LayerVisibility::ALL
        });
        assert_eq!((len, d, v), (700, 0, 0));
        assert!(n > 0 && p > 0 && n + p == 700);
        // Only net names shown: all 200 fit under the cap.
        assert_eq!(
            kept(LayerVisibility {
                designators: false,
                values: false,
                pin_numbers: false,
                ..LayerVisibility::ALL
            }),
            (200, 0, 0, 200, 0)
        );
    }

    /// T8.2 / B10: warm part-label hit tests with layers hidden allocate nothing.
    #[test]
    fn t8_2_hidden_layer_hit_tests_allocate_nothing_once_warm() {
        let (doc, ids, _) = t8_2_doc();
        let mut cache = TextCache::new();
        let camera = Camera::new(
            Pt {
                x: 7 * GRID_NM,
                y: 0,
            },
            1.0,
            viewport(),
        );
        let tol = crate::selection::hit_tolerance_nm(&camera);
        let (bounds, _) = cache
            .part_label_screen_bounds(&doc, ids[0], TextField::Designator, &camera, 1.0)
            .unwrap();
        let centre = bounds.center();
        let at = screen_pt(f64::from(centre.x), f64::from(centre.y));
        let variants = [
            LayerVisibility {
                designators: false,
                ..LayerVisibility::ALL
            },
            LayerVisibility {
                values: false,
                ..LayerVisibility::ALL
            },
            LayerVisibility {
                designators: false,
                values: false,
                net_names: false,
                pin_numbers: false,
                grid: false,
            },
        ];
        let mut scratch = Vec::new();
        for layers in variants {
            let _ = cache.hit_test_part_label(&doc, &camera, at, 1.0, tol, (false, layers));
            let _ = crate::selection::hit_test_visible(&doc, Pt::ZERO, tol, true, &mut scratch);
        }
        let prev = crate::sheet::replace_alloc_counter(Some(0));
        for _ in 0..50 {
            for layers in variants {
                let _ = cache.hit_test_part_label(&doc, &camera, at, 1.0, tol, (false, layers));
                let _ = cache.hit_test_part_label(&doc, &camera, at, 1.0, tol, (true, layers));
                let _ = crate::selection::hit_test_visible(&doc, Pt::ZERO, tol, true, &mut scratch);
            }
        }
        assert_eq!(
            crate::sheet::replace_alloc_counter(prev).unwrap_or(0),
            0,
            "warm hidden-layer hit tests must not allocate (B10)"
        );
    }

    /// `B10` + `M2`: warm `hit_test_global_label` makes zero heap allocations, hits flag bodies
    /// at readable zooms, and returns `None` when flags are invisible (`< 50%` zoom or
    /// `layers.net_names == false`).
    #[test]
    fn b10_global_label_hit_test_zero_allocs_and_respects_zoom_and_visibility() {
        let mut doc = Doc::new();
        let orientations = [
            Orient::IDENTITY,
            Orient::ROT_90,
            Orient::ROT_180,
            Orient::ROT_270,
        ];
        for (si, shape) in omnia_doc::GlobalLabelShape::ALL.into_iter().enumerate() {
            for (oi, orient) in orientations.into_iter().enumerate() {
                doc.apply(Command::AddGlobalLabel {
                    at: Pt {
                        x: (oi as i32) * 12 * GRID_NM,
                        y: (si as i32) * 6 * GRID_NM,
                    },
                    text: "SDA_BUS".into(),
                    shape,
                    orient,
                })
                .unwrap();
            }
        }
        let mut cache = TextCache::new();
        cache.sync(&doc);
        let cam_100 = Camera::new(Pt::ZERO, 1.0, viewport());
        let first_layout = cache
            .global_label_layout(&doc, LabelId(0), &cam_100)
            .expect("layout visible at 100%");
        let body_center = first_layout.center();

        // Visible at 100% zoom with net_names on.
        assert_eq!(
            cache.hit_test_global_label(&doc, &cam_100, body_center, LayerVisibility::ALL),
            Some(LabelId(0))
        );
        // Invisible when net_names layer is hidden.
        assert_eq!(
            cache.hit_test_global_label(
                &doc,
                &cam_100,
                body_center,
                LayerVisibility {
                    net_names: false,
                    ..LayerVisibility::ALL
                },
            ),
            None
        );
        // Invisible below 50% zoom (`FontBucket::from_logical` is `None`, M2).
        let cam_40 = Camera::new(Pt::ZERO, 0.4, viewport());
        assert!(
            cache
                .global_label_layout(&doc, LabelId(0), &cam_40)
                .is_none()
        );
        let anchor_40 = cam_40.world_to_screen(Pt::ZERO);
        assert_eq!(
            cache.hit_test_global_label(&doc, &cam_40, anchor_40, LayerVisibility::ALL),
            None
        );

        // Warm buffer reuse: 200 hit tests across hit and miss positions make 0 allocations.
        let prev = crate::sheet::replace_alloc_counter(Some(0));
        for i in 0..200 {
            let pt = screen_pt(
                body_center.x + f64::from(i % 7) - 3.0,
                body_center.y + f64::from(i % 5) - 2.0,
            );
            let _ = cache.hit_test_global_label(&doc, &cam_100, pt, LayerVisibility::ALL);
        }
        assert_eq!(
            crate::sheet::replace_alloc_counter(prev).unwrap_or(0),
            0,
            "warm global-label hit_test_global_label must not allocate (B10)"
        );

        // M2 / R3: when the K9 700-label cap drops a global label, hit-testing skips dropped
        // labels while still hitting labels kept in `self.candidates`.
        let mut crowded = Doc::new();
        let total = (MAX_VISIBLE_LABELS + 40) as i32;
        for i in 0..total {
            crowded
                .apply(Command::AddGlobalLabel {
                    at: Pt {
                        x: (i % 20) * 6 * GRID_NM,
                        y: (i / 20) * 3 * GRID_NM,
                    },
                    text: format!("G{i}").into(),
                    shape: omnia_doc::GlobalLabelShape::Input,
                    orient: Orient::IDENTITY,
                })
                .unwrap();
        }
        let mut cap_cache = TextCache::new();
        cap_cache.sync(&crowded);
        let cap_cam = Camera::new(Pt::ZERO, 1.0, viewport());
        cap_cache.candidates.clear();
        let bucket = FontBucket::from_logical(NET_LABEL_PX).expect("100% bucket");
        for (id, label) in crowded.labels() {
            cap_cache.candidates.push(Candidate {
                kind: LabelKind::NetLabel,
                bucket,
                world: label.at,
                id: id.0,
                extra: 0,
                symbol: SymbolId(0),
            });
        }
        cap_cache.finish_candidates(0);
        assert!(cap_cache.label_cap_truncated);
        assert_eq!(cap_cache.candidates.len(), MAX_VISIBLE_LABELS);

        let kept_id = LabelId(cap_cache.candidates[0].id);
        let dropped_id = crowded
            .labels()
            .map(|(id, _)| id)
            .find(|id| !cap_cache.candidates.iter().any(|c| c.id == id.0))
            .expect("at least one global label dropped by cap");
        let kept_pt = cap_cache
            .global_label_layout(&crowded, kept_id, &cap_cam)
            .unwrap()
            .center();
        let dropped_pt = cap_cache
            .global_label_layout(&crowded, dropped_id, &cap_cam)
            .unwrap()
            .center();
        assert_eq!(
            cap_cache.hit_test_global_label(&crowded, &cap_cam, kept_pt, LayerVisibility::ALL),
            Some(kept_id)
        );
        assert_eq!(
            cap_cache.hit_test_global_label(&crowded, &cap_cam, dropped_pt, LayerVisibility::ALL),
            None
        );
    }

    #[test]
    fn scaled_global_label_layout_visibility_and_hit_testing() {
        let mut doc = Doc::new();
        let small = omnia_doc::GlobalLabelScale::from_percent(50).unwrap();
        let large = omnia_doc::GlobalLabelScale::from_percent(200).unwrap();

        let add = |doc: &mut Doc, y: i32, text: &str, scale: omnia_doc::GlobalLabelScale| {
            let change = doc
                .apply(omnia_doc::Command::AddGlobalLabel {
                    at: Pt { x: 0, y },
                    text: text.into(),
                    shape: omnia_doc::GlobalLabelShape::Bidirectional,
                    orient: Orient::IDENTITY,
                })
                .unwrap();
            let ItemId::Label(id) = change.added[0] else {
                panic!("expected label");
            };
            if !scale.is_default() {
                doc.apply(omnia_doc::Command::SetLabelKind {
                    label: id,
                    kind: omnia_doc::LabelKind::Global {
                        shape: omnia_doc::GlobalLabelShape::Bidirectional,
                        orient: Orient::IDENTITY,
                        scale,
                    },
                })
                .unwrap();
            }
            id
        };

        let small_id = add(&mut doc, -4 * GRID_NM, "SMALL_50", small);
        let default_id = add(
            &mut doc,
            0,
            "DEFAULT_100",
            omnia_doc::GlobalLabelScale::DEFAULT,
        );
        let large_id = add(&mut doc, 4 * GRID_NM, "LARGE_200", large);

        let vp = Bounds::new(point(px(0.0), px(0.0)), size(px(1000.0), px(800.0)));
        let cam_100 = Camera::new(Pt::ZERO, 1.0, vp);
        let mut cache = TextCache::new();
        cache.sync(&doc);

        let small_layout = cache.global_label_layout(&doc, small_id, &cam_100).unwrap();
        let default_layout = cache
            .global_label_layout(&doc, default_id, &cam_100)
            .unwrap();
        let large_layout = cache.global_label_layout(&doc, large_id, &cam_100).unwrap();
        assert!((small_layout.flag_h - default_layout.flag_h * 0.5).abs() < 1e-6);
        assert!((large_layout.flag_h - default_layout.flag_h * 2.0).abs() < 1e-6);

        // Hit-testing succeeds on the enlarged 200% flag body beyond the default 100% width.
        let large_far = gpui::Point {
            x: large_layout.outer.2 - 4.0,
            y: large_layout.center().y,
        };
        assert_eq!(
            cache.hit_test_global_label(&doc, &cam_100, large_far, LayerVisibility::ALL),
            Some(large_id)
        );

        // At 40% zoom: 50% (2.6 px) and 100% (5.2 px) hide below K9 MIN_TEXT_PX (6.5 px),
        // while 200% (10.4 px) stays visible and hit-testable.
        let cam_40 = Camera::new(Pt::ZERO, 0.4, vp);
        assert!(cache.global_label_layout(&doc, small_id, &cam_40).is_none());
        assert!(
            cache
                .global_label_layout(&doc, default_id, &cam_40)
                .is_none()
        );
        let large_40 = cache
            .global_label_layout(&doc, large_id, &cam_40)
            .expect("200% global label remains visible at 40% zoom");
        assert_eq!(
            cache.hit_test_global_label(&doc, &cam_40, large_40.center(), LayerVisibility::ALL),
            Some(large_id)
        );
    }

    /// Wide 200% global label extending into the viewport from off-screen left at 40% zoom must
    /// be pre-shaped and kept (not culled on a cold cache) through the real windowed path.
    #[gpui::test]
    fn cold_cache_wide_scaled_global_label_extending_into_viewport_is_not_culled(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{Context, IntoElement, Render};

        let mut doc = Doc::new();
        let wide_text = "W".repeat(50);
        let vp = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0)));
        let cam_40 = Camera::new(Pt::ZERO, 0.4, vp);
        // Place one anchor 250 logical px left of the viewport so its shaped 200% flag extends
        // into the viewport (under both Inter Medium and GPUI's TestTextSystem), and a second
        // far off-screen so conservative culling skips it without shaping.
        let near_anchor = cam_40.screen_to_world(point(-250.0, 300.0));
        let far_anchor = cam_40.screen_to_world(point(-2000.0, 300.0));
        let add_scaled = |doc: &mut Doc, at: Pt| {
            let change = doc
                .apply(omnia_doc::Command::AddGlobalLabel {
                    at,
                    text: wide_text.as_str().into(),
                    shape: omnia_doc::GlobalLabelShape::Passive,
                    orient: Orient::IDENTITY,
                })
                .unwrap();
            let ItemId::Label(id) = change.added[0] else {
                panic!("expected label");
            };
            doc.apply(omnia_doc::Command::SetLabelKind {
                label: id,
                kind: omnia_doc::LabelKind::Global {
                    shape: omnia_doc::GlobalLabelShape::Passive,
                    orient: Orient::IDENTITY,
                    scale: omnia_doc::GlobalLabelScale::from_percent(200).unwrap(),
                },
            })
            .unwrap();
            id
        };
        let near_id = add_scaled(&mut doc, near_anchor);
        let far_id = add_scaled(&mut doc, far_anchor);

        let doc = std::rc::Rc::new(doc);
        let ran = std::rc::Rc::new(std::cell::Cell::new(false));
        let ran_paint = ran.clone();

        let (_, cx) = cx.add_window_view(|_, _| {
            struct Host {
                doc: std::rc::Rc<Doc>,
                cam_40: Camera,
                vp: Bounds<Pixels>,
                near_anchor: Pt,
                near_id: LabelId,
                far_id: LabelId,
                ran: std::rc::Rc<std::cell::Cell<bool>>,
            }
            impl Render for Host {
                fn render(
                    &mut self,
                    window: &mut Window,
                    _: &mut Context<Self>,
                ) -> impl IntoElement {
                    let mut cache = TextCache::new();
                    cache.sync(&self.doc);
                    let labels = [ItemId::Label(self.near_id), ItemId::Label(self.far_id)];
                    let ink = crate::sheet::gpui_color(omnia_theme::GRAPHITE.stage_ink);
                    let ink2 = crate::sheet::gpui_color(omnia_theme::GRAPHITE.stage_ink_secondary);
                    let frame = TextFrame {
                        doc: &self.doc,
                        parts: &[],
                        labels: &labels,
                        hidden: &[],
                        hidden_part_labels: &[],
                        reserved_follow_labels: 0,
                        layers: LayerVisibility::ALL,
                        camera: &self.cam_40,
                        viewport: self.vp,
                        scale_factor: 1.0,
                        ink,
                        ink_secondary: ink2,
                        theme: &omnia_theme::GRAPHITE,
                    };
                    let buckets = Buckets {
                        part: FontBucket::from_logical(PART_LABEL_PX * self.cam_40.zoom()),
                        net: FontBucket::from_logical(NET_LABEL_PX * self.cam_40.zoom()),
                        pin: pin_number_bucket(&self.cam_40),
                    };
                    assert!(
                        buckets.net.is_none(),
                        "local net labels hide at 40% zoom (5.2 px < 6.5 px)"
                    );
                    let query_area = cache
                        .expanded_query_area(&self.cam_40, buckets)
                        .expect("200% global label expands query area at 40% zoom");
                    assert!(
                        query_area.min.x <= self.near_anchor.x,
                        "query min.x {} must include off-left anchor {}",
                        query_area.min.x,
                        self.near_anchor.x
                    );
                    assert!(cache.label_lines[self.near_id.0 as usize].line.is_none());
                    assert!(cache.label_lines[self.far_id.0 as usize].line.is_none());
                    cache.collect_candidates(&frame, buckets, Some(window), &());
                    assert!(
                        cache.label_lines[self.near_id.0 as usize].line.is_some(),
                        "windowed cold-cache collection must pre-shape the straddling wide global label"
                    );
                    assert!(
                        cache.label_lines[self.far_id.0 as usize].line.is_none(),
                        "far off-screen global label must be culled before shaping"
                    );
                    assert!(
                        cache
                            .candidates
                            .iter()
                            .any(|c| c.kind == LabelKind::NetLabel && c.id == self.near_id.0),
                        "wide 200% global label extending into viewport must survive cold-cache culling"
                    );
                    assert!(
                        !cache
                            .candidates
                            .iter()
                            .any(|c| c.kind == LabelKind::NetLabel && c.id == self.far_id.0),
                        "far off-screen global label must not enter candidates"
                    );
                    self.ran.set(true);
                    gpui::div()
                }
            }
            Host {
                doc,
                cam_40,
                vp,
                near_anchor,
                near_id,
                far_id,
                ran: ran_paint,
            }
        });
        cx.run_until_parked();
        assert!(ran.get(), "windowed paint callback must execute");
    }

    #[test]
    fn query_part_labels_in_rect_handles_modes_directions_layers_and_power_rails() {
        let library = omnia_symbols::SymbolLibrary::builtin();
        let res_sym = library.by_name("Resistor-IEEE-Standard").unwrap();
        let rail_sym = library.by_name("Power-Omnia-RailPos").unwrap();
        let mut doc = Doc::new();
        let placed_r = doc
            .apply(library.place_command(
                res_sym,
                Pt::ZERO,
                Orient::IDENTITY,
                "R1".into(),
                "10k".into(),
            ))
            .unwrap();
        let ItemId::Part(r1) = placed_r.added[0] else {
            panic!("expected resistor");
        };
        let placed_rail = doc
            .apply(library.place_command(
                rail_sym,
                Pt {
                    x: 12 * GRID_NM,
                    y: 0,
                },
                Orient::IDENTITY,
                "PWR1".into(),
                "+5V".into(),
            ))
            .unwrap();
        let ItemId::Part(rail) = placed_rail.added[0] else {
            panic!("expected power rail");
        };

        let mut cache = TextCache::new();
        let camera = Camera::new(Pt::ZERO, 1.0, viewport());
        let (desig_bounds, _) = cache
            .part_label_screen_bounds(&doc, r1, TextField::Designator, &camera, 1.0)
            .expect("R1 designator bounds");
        let (val_bounds, _) = cache
            .part_label_screen_bounds(&doc, r1, TextField::Value, &camera, 1.0)
            .expect("R1 value bounds");
        let (rail_val_bounds, _) = cache
            .part_label_screen_bounds(&doc, rail, TextField::Value, &camera, 1.0)
            .expect("rail value bounds");

        // Intersecting box covering just the left half of R1's designator matches R1 designator
        // in Intersecting mode regardless of corner order, and matches nothing in Enclosed mode.
        let half_p0 = camera.screen_to_world(screen_pt(
            f64::from(desig_bounds.left()) - 2.0,
            f64::from(desig_bounds.top()) - 2.0,
        ));
        let half_p1 = camera.screen_to_world(screen_pt(
            f64::from(desig_bounds.center().x),
            f64::from(desig_bounds.bottom()) + 2.0,
        ));
        let mut out = Vec::new();
        for (a, b) in [
            (half_p0, half_p1),
            (half_p1, half_p0),
            (
                Pt {
                    x: half_p0.x,
                    y: half_p1.y,
                },
                Pt {
                    x: half_p1.x,
                    y: half_p0.y,
                },
            ),
            (
                Pt {
                    x: half_p1.x,
                    y: half_p0.y,
                },
                Pt {
                    x: half_p0.x,
                    y: half_p1.y,
                },
            ),
        ] {
            cache.query_part_labels_in_rect(
                &PartLabelQuery {
                    doc: &doc,
                    camera: &camera,
                    world_rect: Rect { min: a, max: b },
                    mode: omnia_doc::prefs::SelectMode::Intersecting,
                    scale_factor: 1.0,
                    layers: LayerVisibility::ALL,
                },
                &mut out,
            );
            assert_eq!(out, vec![(r1, TextField::Designator)]);
        }
        cache.query_part_labels_in_rect(
            &PartLabelQuery {
                doc: &doc,
                camera: &camera,
                world_rect: Rect {
                    min: half_p0,
                    max: half_p1,
                },
                mode: omnia_doc::prefs::SelectMode::Enclosed,
                scale_factor: 1.0,
                layers: LayerVisibility::ALL,
            },
            &mut out,
        );
        assert!(out.is_empty(), "half-covered label must not match Enclosed");

        // Box enclosing both R1 designator and value returns both in canonical order, and respects
        // D5 layer visibility.
        let both_min = camera.screen_to_world(screen_pt(
            f64::from(desig_bounds.left().min(val_bounds.left())) - 2.0,
            f64::from(desig_bounds.top().min(val_bounds.top())) - 2.0,
        ));
        let both_max = camera.screen_to_world(screen_pt(
            f64::from(desig_bounds.right().max(val_bounds.right())) + 2.0,
            f64::from(desig_bounds.bottom().max(val_bounds.bottom())) + 2.0,
        ));
        cache.query_part_labels_in_rect(
            &PartLabelQuery {
                doc: &doc,
                camera: &camera,
                world_rect: Rect {
                    min: both_min,
                    max: both_max,
                },
                mode: omnia_doc::prefs::SelectMode::Enclosed,
                scale_factor: 1.0,
                layers: LayerVisibility::ALL,
            },
            &mut out,
        );
        assert_eq!(
            out,
            vec![(r1, TextField::Designator), (r1, TextField::Value)]
        );
        cache.query_part_labels_in_rect(
            &PartLabelQuery {
                doc: &doc,
                camera: &camera,
                world_rect: Rect {
                    min: both_min,
                    max: both_max,
                },
                mode: omnia_doc::prefs::SelectMode::Enclosed,
                scale_factor: 1.0,
                layers: LayerVisibility {
                    designators: false,
                    ..LayerVisibility::ALL
                },
            },
            &mut out,
        );
        assert_eq!(out, vec![(r1, TextField::Value)]);

        // Power-rail value pills are fixed and never returned by rubber-band queries.
        let rail_min = camera.screen_to_world(screen_pt(
            f64::from(rail_val_bounds.left()) - 2.0,
            f64::from(rail_val_bounds.top()) - 2.0,
        ));
        let rail_max = camera.screen_to_world(screen_pt(
            f64::from(rail_val_bounds.right()) + 2.0,
            f64::from(rail_val_bounds.bottom()) + 2.0,
        ));
        cache.query_part_labels_in_rect(
            &PartLabelQuery {
                doc: &doc,
                camera: &camera,
                world_rect: Rect {
                    min: rail_min,
                    max: rail_max,
                },
                mode: omnia_doc::prefs::SelectMode::Intersecting,
                scale_factor: 1.0,
                layers: LayerVisibility::ALL,
            },
            &mut out,
        );
        assert!(
            !out.contains(&(rail, TextField::Value)),
            "power-rail value pill must not be selectable via rubber band"
        );
    }
}
