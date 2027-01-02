//! Deterministic themed SVG rendering for `omnia_render_svg` (A2.4, INV6, K5-K8).
//!
//! Reads a `&Doc` and `&SymbolLibrary` read-only (`AINV3`) and emits a deterministic SVG
//! document using only `omnia-theme` colour tokens (`GRAPHITE` / `GRAY`) formatted from
//! [`Rgba`] (`INV6`). Elements are ordered canonically by geometry and then item id (`AD8`,
//! `AINV5`), independent of arena slot reuse, hash-map iteration, or insertion order.

use std::{borrow::Cow, collections::BTreeMap};

use omnia_doc::{Doc, GRID_NM, ItemId, LabelId, Part, PartId, Pt, Rect, SHEET_LIMIT_NM, WireId};
use omnia_symbols::{SymbolDef, SymbolLibrary};
use omnia_theme::{GRAPHITE, GRAY, Rgba, Theme};

use crate::{
    AgentError, ErrorKind,
    schema::{Bounds, RenderSvgArgs, RenderSvgResult, ThemeName},
};

/// K3: 1 logical px at 100% zoom in nanometres (`2_540_000 / 20`).
const PX_TO_NM: f64 = GRID_NM as f64 / 20.0;
/// K2/K3: grid pitch at 100% zoom in logical px (`20.0`).
const GRID_PITCH_PX: f64 = 20.0;
/// K5: wire and symbol stroke width in world nanometres (`2.0` px at 100% zoom).
const STROKE_NM: f64 = 254_000.0;
/// K5: wire stroke width in SVG px.
const WIRE_STROKE_PX: f64 = STROKE_NM / PX_TO_NM;
/// K6: junction dot radius in SVG px (`8.0` px diameter / 2).
const JUNCTION_RADIUS_PX: f64 = (1_016_000.0 / PX_TO_NM) * 0.5;
/// K6: grid dot radius in SVG px (`1.2` px diameter / 2).
const GRID_DOT_RADIUS_PX: f64 = 0.6;
/// K8: part designator and value font size in SVG px.
const PART_LABEL_PX: f64 = 17.0;
/// K8 / `text.rs`: stacked line step for 17 px designator + value in SVG px.
const PART_LINE_STEP_PX: f64 = 22.0;
/// K8: net label and pin number font size in SVG px.
const SECONDARY_LABEL_PX: f64 = 13.0;

/// Default empty-sheet viewBox half-width and half-height in SVG px (`320 x 240`).
const EMPTY_HALF_W_PX: f64 = 160.0;
const EMPTY_HALF_H_PX: f64 = 120.0;
/// Margin added around content bounds when `area` is omitted (`2` grid steps).
const AUTO_MARGIN_PX: f64 = 40.0;
/// Minimum viewBox span along any axis so degenerate explicit areas remain valid SVGs.
const MIN_SPAN_PX: f64 = 40.0;
/// Margin around an explicit `area` when querying `Doc` so edge-crossing labels/wires stay visible.
const AREA_QUERY_MARGIN_NM: i32 = 20 * GRID_NM;

/// Renders `doc` (or `args.area` when provided) to a deterministic SVG using `args.theme`.
pub fn render_svg(
    doc: &Doc,
    symbols: &SymbolLibrary,
    args: &RenderSvgArgs,
) -> Result<RenderSvgResult, AgentError> {
    let theme = resolve_theme(args.theme);
    let palette = Palette::from_theme(theme);

    let mut scene = collect_scene(doc, symbols, args.area)?;
    let placements = place_part_labels(doc, symbols, &scene.parts);

    let view_box = match scene.view_box.take() {
        Some(vb) => vb,
        None => compute_auto_view_box(
            symbols,
            &scene.parts,
            &placements,
            &scene.wires,
            &scene.labels,
        ),
    };

    let mut svg = String::with_capacity(4096);
    write_header(&mut svg, view_box, args.theme.as_str(), &palette);
    write_wires(&mut svg, &scene.wires, &palette);
    write_parts(&mut svg, symbols, &scene.parts, &palette);
    write_junctions(&mut svg, &scene.junctions, &palette);
    write_labels(
        &mut svg,
        symbols,
        &scene.parts,
        &placements,
        &scene.labels,
        &palette,
    );
    svg.push_str("</svg>");

    Ok(RenderSvgResult { svg })
}

const fn resolve_theme(theme: ThemeName) -> &'static Theme {
    match theme {
        ThemeName::Graphite => &GRAPHITE,
        ThemeName::Gray => &GRAY,
    }
}

#[derive(Clone, Copy)]
struct ViewBox {
    min_x: f64,
    min_y: f64,
    width: f64,
    height: f64,
}

struct Palette {
    paper_hex: String,
    paper_opacity: Option<String>,
    flag_fill_hex: String,
    grid_hex: String,
    grid_opacity: Option<String>,
    rule_hex: String,
    rule_opacity: Option<String>,
    ink_hex: String,
    ink_opacity: Option<String>,
    ink_secondary_hex: String,
    ink_secondary_opacity: Option<String>,
}

impl Palette {
    fn from_theme(theme: &Theme) -> Self {
        let (paper_hex, paper_opacity) = format_rgba(theme.stage_paper);
        let (flag_fill_hex, _) = format_rgba(theme.stage_instrument_body);
        let (grid_hex, grid_opacity) = format_rgba(theme.stage_grid);
        let (rule_hex, rule_opacity) = format_rgba(theme.rule);
        let (ink_hex, ink_opacity) = format_rgba(theme.stage_ink);
        let (ink_secondary_hex, ink_secondary_opacity) = format_rgba(theme.stage_ink_secondary);
        Self {
            paper_hex,
            paper_opacity,
            flag_fill_hex,
            grid_hex,
            grid_opacity,
            rule_hex,
            rule_opacity,
            ink_hex,
            ink_opacity,
            ink_secondary_hex,
            ink_secondary_opacity,
        }
    }
}

fn channel_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn format_rgba(c: Rgba) -> (String, Option<String>) {
    let hex = format!(
        "#{:02x}{:02x}{:02x}",
        channel_u8(c.r),
        channel_u8(c.g),
        channel_u8(c.b)
    );
    let alpha_u8 = channel_u8(c.a);
    let opacity = (alpha_u8 < 255).then(|| format_num(f64::from(c.a.clamp(0.0, 1.0))));
    (hex, opacity)
}

#[derive(Clone)]
struct PartEntry<'a> {
    id: PartId,
    part: &'a Part,
    /// `PD6` display text: `part.value` plus its declared unit when the raw text omits it.
    value: Cow<'a, str>,
}

#[derive(Clone, Copy)]
struct WireEntry {
    id: WireId,
    a: Pt,
    b: Pt,
}

#[derive(Clone, Copy)]
struct LabelEntry<'a> {
    id: LabelId,
    at: Pt,
    text: &'a str,
    kind: omnia_doc::LabelKind,
}

struct Scene<'a> {
    view_box: Option<ViewBox>,
    parts: Vec<PartEntry<'a>>,
    wires: Vec<WireEntry>,
    labels: Vec<LabelEntry<'a>>,
    junctions: Vec<Pt>,
}

fn collect_scene<'a>(
    doc: &'a Doc,
    symbols: &SymbolLibrary,
    area: Option<Bounds>,
) -> Result<Scene<'a>, AgentError> {
    let mut parts = Vec::new();
    let mut wires = Vec::new();
    let mut labels = Vec::new();
    let mut junctions = Vec::new();

    let view_box = if let Some(bounds) = area {
        let rect = bounds.rect();
        let vb = explicit_view_box(rect);
        let query_rect = expand_rect_k1(rect, AREA_QUERY_MARGIN_NM);
        let mut ids = Vec::new();
        doc.query(query_rect, &mut ids);
        ids.sort_unstable_by_key(|id| match *id {
            ItemId::Part(p) => (0u8, p.0),
            ItemId::Wire(w) => (1, w.0),
            ItemId::Label(l) => (2, l.0),
        });
        ids.dedup();
        for item in ids {
            match item {
                ItemId::Part(id) => {
                    if let Some(part) = doc.part(id) {
                        ensure_symbol(symbols, part.symbol)?;
                        let value = doc
                            .part_value_display(id)
                            .unwrap_or_else(|| Cow::Borrowed(part.value.as_ref()));
                        parts.push(PartEntry { id, part, value });
                    }
                }
                ItemId::Wire(id) => {
                    if let Some(wire) = doc.wire(id) {
                        wires.push(normalized_wire(id, wire.a, wire.b));
                    }
                }
                ItemId::Label(id) => {
                    if let Some(label) = doc.label(id) {
                        labels.push(LabelEntry {
                            id,
                            at: label.at,
                            text: &label.text,
                            kind: doc.label_kind(id).unwrap_or(omnia_doc::LabelKind::Local),
                        });
                    }
                }
            }
        }
        let junction_rect = expand_rect_k1(rect, GRID_NM);
        doc.junctions(junction_rect, &mut junctions);
        Some(vb)
    } else {
        for (id, part) in doc.parts() {
            ensure_symbol(symbols, part.symbol)?;
            let value = doc
                .part_value_display(id)
                .unwrap_or_else(|| Cow::Borrowed(part.value.as_ref()));
            parts.push(PartEntry { id, part, value });
        }
        for (id, wire) in doc.wires() {
            wires.push(normalized_wire(id, wire.a, wire.b));
        }
        for (id, label, kind) in doc.labels_with_kind() {
            labels.push(LabelEntry {
                id,
                at: label.at,
                text: &label.text,
                kind,
            });
        }
        let full_sheet = Rect {
            min: Pt {
                x: -SHEET_LIMIT_NM,
                y: -SHEET_LIMIT_NM,
            },
            max: Pt {
                x: SHEET_LIMIT_NM,
                y: SHEET_LIMIT_NM,
            },
        };
        doc.junctions(full_sheet, &mut junctions);
        None
    };

    // Sort canonically by geometry first, then fields, then item id so reverse-insertion order
    // produces byte-identical SVG output (AD8, AINV5).
    parts.sort_by(|lhs, rhs| {
        (
            lhs.part.at.y,
            lhs.part.at.x,
            lhs.part.orient.to_raw(),
            lhs.part.symbol.raw(),
            &*lhs.part.designator,
            &*lhs.part.value,
            lhs.id.0,
        )
            .cmp(&(
                rhs.part.at.y,
                rhs.part.at.x,
                rhs.part.orient.to_raw(),
                rhs.part.symbol.raw(),
                &*rhs.part.designator,
                &*rhs.part.value,
                rhs.id.0,
            ))
    });
    wires.sort_by_key(|w| (w.a.y, w.a.x, w.b.y, w.b.x, w.id.0));
    labels.sort_by(|lhs, rhs| {
        (lhs.at.y, lhs.at.x, lhs.text, lhs.id.0).cmp(&(rhs.at.y, rhs.at.x, rhs.text, rhs.id.0))
    });
    junctions.sort_unstable_by_key(|p| (p.y, p.x));
    junctions.dedup();

    Ok(Scene {
        view_box,
        parts,
        wires,
        labels,
        junctions,
    })
}

fn ensure_symbol(
    symbols: &SymbolLibrary,
    id: omnia_doc::SymbolId,
) -> Result<&SymbolDef, AgentError> {
    symbols.try_get(id).ok_or_else(|| {
        AgentError::with_message(
            ErrorKind::Internal,
            format!(
                "part uses symbol {} which the library does not have",
                id.raw()
            ),
        )
    })
}

fn normalized_wire(id: WireId, a: Pt, b: Pt) -> WireEntry {
    if (a.y, a.x) <= (b.y, b.x) {
        WireEntry { id, a, b }
    } else {
        WireEntry { id, a: b, b: a }
    }
}

fn explicit_view_box(rect: Rect) -> ViewBox {
    let mut min_x = nm_to_px(rect.min.x);
    let mut min_y = nm_to_px(rect.min.y);
    let mut max_x = nm_to_px(rect.max.x);
    let mut max_y = nm_to_px(rect.max.y);
    if max_x - min_x < 1e-6 {
        let mid = (min_x + max_x) * 0.5;
        min_x = mid - MIN_SPAN_PX * 0.5;
        max_x = mid + MIN_SPAN_PX * 0.5;
    }
    if max_y - min_y < 1e-6 {
        let mid = (min_y + max_y) * 0.5;
        min_y = mid - MIN_SPAN_PX * 0.5;
        max_y = mid + MIN_SPAN_PX * 0.5;
    }
    ViewBox {
        min_x,
        min_y,
        width: max_x - min_x,
        height: max_y - min_y,
    }
}

fn compute_auto_view_box(
    symbols: &SymbolLibrary,
    parts: &[PartEntry<'_>],
    placements: &[Option<PlacedPartLabel>],
    wires: &[WireEntry],
    labels: &[LabelEntry<'_>],
) -> ViewBox {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut any = false;

    let mut include_rect_px = |x0: f64, y0: f64, x1: f64, y1: f64| {
        min_x = min_x.min(x0.min(x1));
        min_y = min_y.min(y0.min(y1));
        max_x = max_x.max(x0.max(x1));
        max_y = max_y.max(y0.max(y1));
        any = true;
    };

    for (entry, placed) in parts.iter().zip(placements.iter()) {
        let def = symbols.get(entry.part.symbol);
        let (bx0, bx1, by0, by1) = oriented_part_bounds_nm(entry.part, def);
        include_rect_px(
            nm_to_px(entry.part.at.x.saturating_add(bx0)),
            nm_to_px(entry.part.at.y.saturating_add(by0)),
            nm_to_px(entry.part.at.x.saturating_add(bx1)),
            nm_to_px(entry.part.at.y.saturating_add(by1)),
        );
        if let Some(lbl) = placed {
            include_rect_px(
                nm_to_px(lbl.world.min.x),
                nm_to_px(lbl.world.min.y),
                nm_to_px(lbl.world.max.x),
                nm_to_px(lbl.world.max.y),
            );
        }
    }

    for w in wires {
        include_rect_px(
            nm_to_px(w.a.x),
            nm_to_px(w.a.y),
            nm_to_px(w.b.x),
            nm_to_px(w.b.y),
        );
    }

    for l in labels {
        match l.kind {
            omnia_doc::LabelKind::Local => {
                let ax = nm_to_px(l.at.x);
                let ay = nm_to_px(l.at.y);
                let est_w = est_text_width_px(l.text, SECONDARY_LABEL_PX);
                include_rect_px(
                    ax,
                    ay - SECONDARY_LABEL_PX,
                    ax + 2.0 + est_w,
                    ay + SECONDARY_LABEL_PX * 0.3,
                );
            }
            omnia_doc::LabelKind::Global {
                shape,
                orient,
                scale,
            } => {
                let geom = global_label_svg_geom(l, shape, orient, scale);
                let stroke_pad = (0.75 * scale.factor()).max(1.0);
                // Expand by half the scaled stroke so the outer border stays inside viewBox.
                include_rect_px(
                    geom.bounds.0 - stroke_pad,
                    geom.bounds.1 - stroke_pad,
                    geom.bounds.2 + stroke_pad,
                    geom.bounds.3 + stroke_pad,
                );
            }
        }
    }

    if !any {
        return ViewBox {
            min_x: -EMPTY_HALF_W_PX,
            min_y: -EMPTY_HALF_H_PX,
            width: EMPTY_HALF_W_PX * 2.0,
            height: EMPTY_HALF_H_PX * 2.0,
        };
    }

    min_x -= AUTO_MARGIN_PX;
    min_y -= AUTO_MARGIN_PX;
    max_x += AUTO_MARGIN_PX;
    max_y += AUTO_MARGIN_PX;
    ViewBox {
        min_x,
        min_y,
        width: (max_x - min_x).max(MIN_SPAN_PX),
        height: (max_y - min_y).max(MIN_SPAN_PX),
    }
}

// ---- label placement (matches `omnia-canvas/src/sheet/text.rs`) ----------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LabelPlacement {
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
struct PlacedPartLabel {
    placement: LabelPlacement,
    world: Rect,
    block_w_px: f64,
    has_both: bool,
}

fn place_part_labels(
    doc: &Doc,
    symbols: &SymbolLibrary,
    parts: &[PartEntry<'_>],
) -> Vec<Option<PlacedPartLabel>> {
    let mut doc_bounds = None::<Rect>;
    let mut b_min_x = i32::MAX;
    let mut b_min_y = i32::MAX;
    let mut b_max_x = i32::MIN;
    let mut b_max_y = i32::MIN;
    let mut any = false;
    for (_, part) in doc.parts() {
        if let Some(def) = symbols.try_get(part.symbol) {
            let body = part_visual_body(part, def);
            b_min_x = b_min_x.min(body.min.x);
            b_min_y = b_min_y.min(body.min.y);
            b_max_x = b_max_x.max(body.max.x);
            b_max_y = b_max_y.max(body.max.y);
            any = true;
        }
    }
    for (_, wire) in doc.wires() {
        b_min_x = b_min_x.min(wire.a.x).min(wire.b.x);
        b_min_y = b_min_y.min(wire.a.y).min(wire.b.y);
        b_max_x = b_max_x.max(wire.a.x).max(wire.b.x);
        b_max_y = b_max_y.max(wire.a.y).max(wire.b.y);
        any = true;
    }
    for (_, label) in doc.labels() {
        b_min_x = b_min_x.min(label.at.x);
        b_min_y = b_min_y.min(label.at.y);
        b_max_x = b_max_x.max(label.at.x);
        b_max_y = b_max_y.max(label.at.y);
        any = true;
    }
    if any {
        doc_bounds = Some(Rect {
            min: Pt {
                x: b_min_x,
                y: b_min_y,
            },
            max: Pt {
                x: b_max_x,
                y: b_max_y,
            },
        });
    }

    let pad_nm = (4.0 * PX_TO_NM).round() as i32;
    let mut placed_by_id: BTreeMap<u32, Rect> = BTreeMap::new();
    let mut query_buf = Vec::new();
    let mut out = Vec::with_capacity(parts.len());

    for entry in parts {
        let part = entry.part;
        if part.designator.is_empty() && entry.value.is_empty() {
            out.push(None);
            continue;
        }
        let def = symbols.get(part.symbol);
        let has_both = !part.designator.is_empty() && !entry.value.is_empty();
        let desig_w = est_text_width_px(&part.designator, PART_LABEL_PX);
        let value_w = est_text_width_px(&entry.value, PART_LABEL_PX);
        let block_w_px = desig_w.max(value_w).max(PART_LABEL_PX * 0.62);
        let block_w_nm = (block_w_px * PX_TO_NM).round() as i32;
        let block_h_nm = (if has_both { 40.0 } else { 18.0 } * PX_TO_NM).round() as i32;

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
            let rect = placement_world_rect(part, def, placement, block_w_nm, block_h_nm);
            let query_rect = expand_rect_k1(rect, pad_nm);
            doc.query(query_rect, &mut query_buf);

            let mut score = 0u32;
            for &item in &query_buf {
                match item {
                    ItemId::Part(other_id) if other_id != entry.id => {
                        if let Some(other) = doc.part(other_id)
                            && let Some(other_def) = symbols.try_get(other.symbol)
                        {
                            let body = part_visual_body(other, other_def);
                            if rects_overlap(query_rect, body) {
                                score = score.saturating_add(100);
                            }
                        }
                        if let Some(&placed) = placed_by_id.get(&other_id.0)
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
                            let lw =
                                (flattened_char_len(&label.text).max(1) as f64 * 8.0 * PX_TO_NM)
                                    .round() as i32;
                            let lh = (14.0 * PX_TO_NM).round() as i32;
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

        placed_by_id.insert(entry.id.0, best.3);
        out.push(Some(PlacedPartLabel {
            placement: best.2,
            world: best.3,
            block_w_px,
            has_both,
        }));
    }

    out
}

fn oriented_part_bounds_nm(part: &Part, def: &SymbolDef) -> (i32, i32, i32, i32) {
    let c0 = part.orient.apply(def.bounds.min);
    let c1 = part.orient.apply(def.bounds.max);
    (
        c0.x.min(c1.x),
        c0.x.max(c1.x),
        c0.y.min(c1.y),
        c0.y.max(c1.y),
    )
}

fn part_visual_body(part: &Part, def: &SymbolDef) -> Rect {
    let (mut min_x, mut max_x, mut min_y, mut max_y) = oriented_part_bounds_nm(part, def);
    if def.pins.len() == 2 {
        let is_vertical = part.orient.apply(Pt { x: 1, y: 0 }).x == 0;
        if is_vertical {
            let cx = min_x.midpoint(max_x);
            let half = (max_x - min_x) / 4;
            min_x = cx - half;
            max_x = cx + half;
        } else {
            let cy = min_y.midpoint(max_y);
            let half = (max_y - min_y) / 4;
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

fn expand_rect_k1(r: Rect, pad: i32) -> Rect {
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

fn block_origin_in_units(
    box_rect: (f64, f64, f64, f64),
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
    let side_gap = 0.25 * box_w + gap;
    let vert_gap = 0.25 * box_h + gap;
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

fn placement_world_rect(
    part: &Part,
    def: &SymbolDef,
    placement: LabelPlacement,
    block_w_nm: i32,
    block_h_nm: i32,
) -> Rect {
    let (min_x, max_x, min_y, max_y) = oriented_part_bounds_nm(part, def);
    let gap_nm = 4.0 * PX_TO_NM;
    let (lx, ty) = block_origin_in_units(
        (
            f64::from(part.at.x) + f64::from(min_x),
            f64::from(part.at.x) + f64::from(max_x),
            f64::from(part.at.y) + f64::from(min_y),
            f64::from(part.at.y) + f64::from(max_y),
        ),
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

fn part_label_origin_px(
    part: &Part,
    def: &SymbolDef,
    placed: PlacedPartLabel,
    is_value: bool,
) -> (f64, f64) {
    let (min_x, max_x, min_y, max_y) = oriented_part_bounds_nm(part, def);
    let ascent = PART_LABEL_PX * 0.85;
    let descent = PART_LABEL_PX * 0.25;
    let line_h = ascent + descent;
    let stack_h = if placed.has_both {
        PART_LINE_STEP_PX + line_h
    } else {
        line_h
    };
    let row_offset = if is_value && placed.has_both {
        PART_LINE_STEP_PX
    } else {
        0.0
    };
    let (left_x, block_top_y) = block_origin_in_units(
        (
            nm_to_px(part.at.x) + nm_to_px(min_x),
            nm_to_px(part.at.x) + nm_to_px(max_x),
            nm_to_px(part.at.y) + nm_to_px(min_y),
            nm_to_px(part.at.y) + nm_to_px(max_y),
        ),
        placed.placement,
        (placed.block_w_px, stack_h),
        4.0,
    );
    (left_x, block_top_y + row_offset + ascent)
}

/// Matches `push_xml_escaped`'s rendered character count: `\`, `\n`, and `\r` expand to 2 chars,
/// while XML-illegal characters map 1-to-1 to `U+FFFD`.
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

fn est_text_width_px(text: &str, font_px: f64) -> f64 {
    flattened_char_len(text) as f64 * font_px * 0.62
}

/// Conservative width estimate for framed global labels accounting for wide glyphs (`W`, `M`,
/// uppercase runs) so long scaled labels do not overflow their polygon or viewBox.
fn est_global_label_text_width_px(text: &str, font_px: f64) -> f64 {
    text.chars()
        .map(|ch| {
            let factor = match ch {
                '\n' | '\r' | '\\' => 1.24,
                'W' | 'M' | 'm' | '@' | '%' | '#' | '&' => 1.0,
                'w' => 0.85,
                'i' | 'l' | 'I' | '1' | '.' | ',' | ':' | ';' | '|' | '!' | '\'' => 0.36,
                'A'..='Z' => 0.74,
                c if !c.is_ascii() => 1.1,
                _ => 0.62,
            };
            factor * font_px
        })
        .sum()
}

// ---- SVG emitters --------------------------------------------------------------------------

fn write_header(out: &mut String, vb: ViewBox, theme_name: &str, palette: &Palette) {
    use std::fmt::Write as _;

    let vx = format_num(vb.min_x);
    let vy = format_num(vb.min_y);
    let vw = format_num(vb.width);
    let vh = format_num(vb.height);

    let _ = write!(
        out,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{vw}" height="{vh}" viewBox="{vx} {vy} {vw} {vh}" data-theme="{theme_name}">"#
    );

    let pitch = format_num(GRID_PITCH_PX);
    let half_pitch = format_num(GRID_PITCH_PX * 0.5);
    let neg_half = format_num(-GRID_PITCH_PX * 0.5);
    let dot_r = format_num(GRID_DOT_RADIUS_PX);
    let _ = write!(
        out,
        r#"<defs><pattern id="omnia-grid" x="{neg_half}" y="{neg_half}" width="{pitch}" height="{pitch}" patternUnits="userSpaceOnUse"><circle cx="{half_pitch}" cy="{half_pitch}" r="{dot_r}" fill="{}""#,
        palette.grid_hex
    );
    if let Some(op) = &palette.grid_opacity {
        let _ = write!(out, r#" fill-opacity="{op}""#);
    }
    out.push_str("/></pattern></defs>");

    let _ = write!(
        out,
        r#"<rect x="{vx}" y="{vy}" width="{vw}" height="{vh}" fill="{}""#,
        palette.paper_hex
    );
    if let Some(op) = &palette.paper_opacity {
        let _ = write!(out, r#" fill-opacity="{op}""#);
    }
    out.push_str("/>");

    let _ = write!(
        out,
        r#"<rect x="{vx}" y="{vy}" width="{vw}" height="{vh}" fill="url(#omnia-grid)"/>"#
    );

    let _ = write!(
        out,
        r#"<rect x="{vx}" y="{vy}" width="{vw}" height="{vh}" fill="none" stroke="{}" stroke-width="1""#,
        palette.rule_hex
    );
    if let Some(op) = &palette.rule_opacity {
        let _ = write!(out, r#" stroke-opacity="{op}""#);
    }
    out.push_str("/>");
}

fn write_wires(out: &mut String, wires: &[WireEntry], palette: &Palette) {
    use std::fmt::Write as _;

    if wires.is_empty() {
        return;
    }
    let sw = format_num(WIRE_STROKE_PX);
    let _ = write!(
        out,
        r#"<g id="wires" fill="none" stroke="{}" stroke-width="{sw}" stroke-linecap="square""#,
        palette.ink_hex
    );
    if let Some(op) = &palette.ink_opacity {
        let _ = write!(out, r#" stroke-opacity="{op}""#);
    }
    out.push('>');
    for w in wires {
        let _ = write!(
            out,
            r#"<line x1="{}" y1="{}" x2="{}" y2="{}"/>"#,
            format_num(nm_to_px(w.a.x)),
            format_num(nm_to_px(w.a.y)),
            format_num(nm_to_px(w.b.x)),
            format_num(nm_to_px(w.b.y)),
        );
    }
    out.push_str("</g>");
}

fn write_parts(
    out: &mut String,
    symbols: &SymbolLibrary,
    parts: &[PartEntry<'_>],
    palette: &Palette,
) {
    use std::fmt::Write as _;

    if parts.is_empty() {
        return;
    }
    out.push_str(r#"<g id="parts">"#);
    let mut art_buf = Vec::new();
    for entry in parts {
        let part = entry.part;
        let def = symbols.get(part.symbol);
        let world_side = f64::from(def.bounds.max.x - def.bounds.min.x);
        let vb = f64::from(def.art.view_box_size);
        let stroke_units = (STROKE_NM / world_side) * vb;

        art_buf.clear();
        def.art.write_svg(stroke_units as f32, &mut art_buf);

        let side_px = world_side / PX_TO_NM;
        let scale = side_px / vb;
        let u = part.orient.apply(Pt { x: 1, y: 0 });
        let v = part.orient.apply(Pt { x: 0, y: 1 });
        let a = f64::from(u.x) * scale;
        let b = f64::from(u.y) * scale;
        let c = f64::from(v.x) * scale;
        let d = f64::from(v.y) * scale;
        let mid = Pt {
            x: def.bounds.min.x.midpoint(def.bounds.max.x),
            y: def.bounds.min.y.midpoint(def.bounds.max.y),
        };
        let center = part.at + part.orient.apply(mid);
        let cx = nm_to_px(center.x);
        let cy = nm_to_px(center.y);
        let half_vb = vb * 0.5;
        let e = cx - (a * half_vb + c * half_vb);
        let f = cy - (b * half_vb + d * half_vb);

        let _ = write!(
            out,
            r#"<g transform="matrix({} {} {} {} {} {})">"#,
            format_matrix_num(a),
            format_matrix_num(b),
            format_matrix_num(c),
            format_matrix_num(d),
            format_num(e),
            format_num(f),
        );
        recolor_symbol_svg(
            &art_buf,
            &palette.ink_hex,
            palette.ink_opacity.as_deref(),
            out,
        );
        out.push_str("</g>");
    }
    out.push_str("</g>");
}

/// Extracts `<path .../>` fragments from `SymbolArt::write_svg` output and replaces non-`none`
/// `fill` and `stroke` values with `ink_hex` / `ink_opacity`.
///
/// Assumes `SymbolArt::write_svg` emits a single outer `<svg ...>` wrapper and double-quoted
/// `fill`/`stroke` attributes.
fn recolor_symbol_svg(
    svg_bytes: &[u8],
    ink_hex: &str,
    ink_opacity: Option<&str>,
    out: &mut String,
) {
    let text = std::str::from_utf8(svg_bytes).expect("SymbolArt::write_svg emits valid UTF-8");
    let Some(open_end) = text.find('>') else {
        return;
    };
    let inner = &text[open_end + 1..];
    let inner = inner.strip_suffix("</svg>").unwrap_or(inner);

    let mut rest = inner;
    while !rest.is_empty() {
        let fill_pos = rest.find(" fill=\"");
        let stroke_pos = rest.find(" stroke=\"");
        let next = match (fill_pos, stroke_pos) {
            (Some(f), Some(s)) => {
                if f <= s {
                    Some((f, " fill=\"", "fill-opacity"))
                } else {
                    Some((s, " stroke=\"", "stroke-opacity"))
                }
            }
            (Some(f), None) => Some((f, " fill=\"", "fill-opacity")),
            (None, Some(s)) => Some((s, " stroke=\"", "stroke-opacity")),
            (None, None) => None,
        };
        let Some((pos, attr, opacity_attr)) = next else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..pos]);
        out.push_str(attr);
        let after_quote = &rest[pos + attr.len()..];
        let Some(end_quote) = after_quote.find('"') else {
            out.push_str(after_quote);
            break;
        };
        let val = &after_quote[..end_quote];
        if val == "none" || val == "transparent" {
            out.push_str(val);
            out.push('"');
        } else {
            out.push_str(ink_hex);
            out.push('"');
            if let Some(op) = ink_opacity {
                out.push(' ');
                out.push_str(opacity_attr);
                out.push_str("=\"");
                out.push_str(op);
                out.push('"');
            }
        }
        rest = &after_quote[end_quote + 1..];
    }
}

fn write_junctions(out: &mut String, junctions: &[Pt], palette: &Palette) {
    use std::fmt::Write as _;

    if junctions.is_empty() {
        return;
    }
    let r = format_num(JUNCTION_RADIUS_PX);
    let _ = write!(out, r#"<g id="junctions" fill="{}""#, palette.ink_hex);
    if let Some(op) = &palette.ink_opacity {
        let _ = write!(out, r#" fill-opacity="{op}""#);
    }
    out.push('>');
    for &p in junctions {
        let _ = write!(
            out,
            r#"<circle cx="{}" cy="{}" r="{r}"/>"#,
            format_num(nm_to_px(p.x)),
            format_num(nm_to_px(p.y)),
        );
    }
    out.push_str("</g>");
}

fn write_labels(
    out: &mut String,
    symbols: &SymbolLibrary,
    parts: &[PartEntry<'_>],
    placements: &[Option<PlacedPartLabel>],
    labels: &[LabelEntry<'_>],
    palette: &Palette,
) {
    use std::fmt::Write as _;

    let has_part_text = parts
        .iter()
        .any(|p| !p.part.designator.is_empty() || !p.value.is_empty());
    let has_pin_numbers = parts
        .iter()
        .any(|p| symbols.get(p.part.symbol).pins.len() > 1);
    let has_net_labels = labels.iter().any(|l| !l.text.is_empty());

    if !has_part_text && !has_pin_numbers && !has_net_labels {
        return;
    }

    out.push_str(r#"<g id="labels" font-family="Inter, system-ui, sans-serif">"#);

    let part_font = format_num(PART_LABEL_PX);
    let sec_font = format_num(SECONDARY_LABEL_PX);

    for (entry, placed_opt) in parts.iter().zip(placements.iter()) {
        let part = entry.part;
        let def = symbols.get(part.symbol);
        if let Some(placed) = *placed_opt {
            if !part.designator.is_empty() {
                let (lx, by) = part_label_origin_px(part, def, placed, false);
                let _ = write!(
                    out,
                    r#"<text x="{}" y="{}" font-size="{part_font}" font-weight="600" fill="{}""#,
                    format_num(lx),
                    format_num(by),
                    palette.ink_hex
                );
                if let Some(op) = &palette.ink_opacity {
                    let _ = write!(out, r#" fill-opacity="{op}""#);
                }
                out.push('>');
                push_xml_escaped(out, &part.designator);
                out.push_str("</text>");
            }
            if !entry.value.is_empty() {
                let (lx, by) = part_label_origin_px(part, def, placed, true);
                let _ = write!(
                    out,
                    r#"<text x="{}" y="{}" font-size="{part_font}" font-weight="600" fill="{}""#,
                    format_num(lx),
                    format_num(by),
                    palette.ink_hex
                );
                if let Some(op) = &palette.ink_opacity {
                    let _ = write!(out, r#" fill-opacity="{op}""#);
                }
                out.push('>');
                push_xml_escaped(out, &entry.value);
                out.push_str("</text>");
            }
        }

        // K8: single-pin symbols omit pin numbers; multi-pin symbols show every pin number.
        if def.pins.len() > 1 {
            let mid_local = part.orient.apply(Pt {
                x: def.bounds.min.x.midpoint(def.bounds.max.x),
                y: def.bounds.min.y.midpoint(def.bounds.max.y),
            });
            for pin in def.pins {
                if pin.number.is_empty() {
                    continue;
                }
                let pin_local = part.orient.apply(pin.at);
                let inward_x = i64::from(mid_local.x) - i64::from(pin_local.x);
                let inward_y = i64::from(mid_local.y) - i64::from(pin_local.y);
                let world_pin = part.at + pin_local;
                let px = nm_to_px(world_pin.x);
                let py = nm_to_px(world_pin.y);
                let offset = 4.0;
                let vgap = 3.0;
                let (x, y, anchor) = if inward_x.abs() >= inward_y.abs() {
                    let baseline_y = py - vgap;
                    if inward_x < 0 {
                        (px - offset, baseline_y, "end")
                    } else {
                        (px + offset, baseline_y, "start")
                    }
                } else {
                    let baseline_y = if inward_y > 0 {
                        py + vgap + SECONDARY_LABEL_PX * 0.85
                    } else {
                        py - vgap
                    };
                    (px + offset, baseline_y, "start")
                };
                let _ = write!(
                    out,
                    r#"<text x="{}" y="{}" font-size="{sec_font}" font-weight="500" text-anchor="{anchor}" fill="{}""#,
                    format_num(x),
                    format_num(y),
                    palette.ink_secondary_hex
                );
                if let Some(op) = &palette.ink_secondary_opacity {
                    let _ = write!(out, r#" fill-opacity="{op}""#);
                }
                out.push('>');
                push_xml_escaped(out, pin.number);
                out.push_str("</text>");
            }
        }
    }

    for label in labels {
        if label.text.is_empty() {
            continue;
        }
        match label.kind {
            omnia_doc::LabelKind::Local => {
                let x = nm_to_px(label.at.x) + 2.0;
                let y = nm_to_px(label.at.y);
                let _ = write!(
                    out,
                    r#"<text x="{}" y="{}" font-size="{sec_font}" font-weight="500" fill="{}""#,
                    format_num(x),
                    format_num(y),
                    palette.ink_secondary_hex
                );
                if let Some(op) = &palette.ink_secondary_opacity {
                    let _ = write!(out, r#" fill-opacity="{op}""#);
                }
                out.push('>');
                push_xml_escaped(out, label.text);
                out.push_str("</text>");
            }
            omnia_doc::LabelKind::Global {
                shape,
                orient,
                scale,
            } => {
                write_global_label_svg(out, label, shape, orient, scale, palette);
            }
        }
    }

    out.push_str("</g>");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SvgCapStyle {
    Flat,
    Point,
    Notch,
}

struct GlobalLabelSvgGeom {
    points: Vec<(f64, f64)>,
    text_center: (f64, f64),
    #[cfg(test)]
    body_rect: (f64, f64, f64, f64),
    bounds: (f64, f64, f64, f64),
}

/// Computes the exact SVG polygon, horizontal text center, body rectangle, and outer bounding box
/// for a global label flag, matching `omnia-canvas/src/sheet/global_label.rs` across all 5 shapes
/// and all 4 cardinal orientations (`Right`, `Left`, `Down`, `Up`).
fn global_label_svg_geom(
    label: &LabelEntry<'_>,
    shape: omnia_doc::GlobalLabelShape,
    orient: omnia_doc::Orient,
    scale: omnia_doc::GlobalLabelScale,
) -> GlobalLabelSvgGeom {
    let f = scale.factor();
    let ax = nm_to_px(label.at.x);
    let ay = nm_to_px(label.at.y);
    let h = 20.0_f64 * f;
    let half_h = h * 0.5;
    let pad = 6.0_f64 * f;
    let font_px = SECONDARY_LABEL_PX * f;
    let text_w = est_global_label_text_width_px(label.text, font_px).max(16.0 * f);
    let body_w = (text_w + 2.0 * pad).max(h);

    let (anchor_cap, far_cap) = match shape {
        omnia_doc::GlobalLabelShape::Input => (SvgCapStyle::Point, SvgCapStyle::Flat),
        omnia_doc::GlobalLabelShape::Output => (SvgCapStyle::Flat, SvgCapStyle::Point),
        omnia_doc::GlobalLabelShape::Bidirectional => (SvgCapStyle::Point, SvgCapStyle::Point),
        omnia_doc::GlobalLabelShape::TriState => (SvgCapStyle::Point, SvgCapStyle::Notch),
        omnia_doc::GlobalLabelShape::Passive => (SvgCapStyle::Flat, SvgCapStyle::Flat),
    };
    let anchor_d = if anchor_cap == SvgCapStyle::Flat {
        0.0
    } else {
        half_h
    };
    let far_d = if far_cap == SvgCapStyle::Flat {
        0.0
    } else {
        half_h
    };

    let u = orient.apply(Pt { x: 1, y: 0 });
    let mut points: Vec<(f64, f64)> = Vec::with_capacity(12);
    let (body_rect, text_center) = if u.x != 0 {
        // Horizontal flag: build for `Right` (+X), then mirror around `ax` if `Left` (-X).
        let body_l = ax + anchor_d;
        let body_r = body_l + body_w;
        let top = ay - half_h;
        let bot = ay + half_h;

        match anchor_cap {
            SvgCapStyle::Point => {
                points.push((ax, ay));
                points.push((body_l, top));
            }
            SvgCapStyle::Flat | SvgCapStyle::Notch => {
                points.push((body_l, top));
            }
        }
        match far_cap {
            SvgCapStyle::Point => {
                points.push((body_r, top));
                points.push((body_r + far_d, ay));
                points.push((body_r, bot));
            }
            SvgCapStyle::Notch => {
                points.push((body_r + far_d, top));
                points.push((body_r, ay));
                points.push((body_r + far_d, bot));
            }
            SvgCapStyle::Flat => {
                points.push((body_r, top));
                points.push((body_r, bot));
            }
        }
        points.push((body_l, bot));

        if u.x < 0 {
            for p in &mut points {
                p.0 = 2.0 * ax - p.0;
            }
            let min_bx = 2.0 * ax - body_r;
            let max_bx = 2.0 * ax - body_l;
            ((min_bx, top, max_bx, bot), ((min_bx + max_bx) * 0.5, ay))
        } else {
            ((body_l, top, body_r, bot), ((body_l + body_r) * 0.5, ay))
        }
    } else {
        // Vertical flag (`Down` / `Up`): keep horizontal text box with caps on top/bottom edges,
        // matching `omnia-canvas/src/sheet/global_label.rs`. Build for `Down` (+Y), then mirror
        // around `ay` if `Up` (-Y).
        let body_l = ax - body_w * 0.5;
        let body_r = ax + body_w * 0.5;
        let body_t = ay + anchor_d;
        let body_b = body_t + h;

        points.push((body_l, body_t));
        if anchor_cap == SvgCapStyle::Point {
            if body_l < ax - half_h {
                points.push((ax - half_h, body_t));
            }
            points.push((ax, ay));
            if ax + half_h < body_r {
                points.push((ax + half_h, body_t));
            }
        }
        points.push((body_r, body_t));
        points.push((body_r, body_b));
        match far_cap {
            SvgCapStyle::Point => {
                if ax + half_h < body_r {
                    points.push((ax + half_h, body_b));
                }
                points.push((ax, body_b + far_d));
                if body_l < ax - half_h {
                    points.push((ax - half_h, body_b));
                }
            }
            SvgCapStyle::Notch => {
                if ax + half_h < body_r {
                    points.push((ax + half_h, body_b));
                }
                points.push((ax + half_h, body_b + far_d));
                points.push((ax, body_b));
                points.push((ax - half_h, body_b + far_d));
                if body_l < ax - half_h {
                    points.push((ax - half_h, body_b));
                }
            }
            SvgCapStyle::Flat => {}
        }
        points.push((body_l, body_b));

        if u.y < 0 {
            for p in &mut points {
                p.1 = 2.0 * ay - p.1;
            }
            let min_by = 2.0 * ay - body_b;
            let max_by = 2.0 * ay - body_t;
            (
                (body_l, min_by, body_r, max_by),
                (ax, (min_by + max_by) * 0.5),
            )
        } else {
            (
                (body_l, body_t, body_r, body_b),
                (ax, (body_t + body_b) * 0.5),
            )
        }
    };

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for &(px, py) in &points {
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
    }

    #[cfg(not(test))]
    let _ = body_rect;
    GlobalLabelSvgGeom {
        points,
        text_center,
        #[cfg(test)]
        body_rect,
        bounds: (min_x, min_y, max_x, max_y),
    }
}

fn write_global_label_svg(
    out: &mut String,
    label: &LabelEntry<'_>,
    shape: omnia_doc::GlobalLabelShape,
    orient: omnia_doc::Orient,
    scale: omnia_doc::GlobalLabelScale,
    palette: &Palette,
) {
    use std::fmt::Write as _;
    let geom = global_label_svg_geom(label, shape, orient, scale);
    let f = scale.factor();
    let stroke_w = format_num((1.5 * f).max(1.0));
    let font_px = format_num(SECONDARY_LABEL_PX * f);

    out.push_str(r#"<polygon points=""#);
    for (i, &(wx, wy)) in geom.points.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let _ = write!(out, "{},{}", format_num(wx), format_num(wy));
    }
    let _ = write!(
        out,
        r#"" fill="{}" stroke="{}" stroke-width="{stroke_w}" stroke-linejoin="round"/>"#,
        palette.flag_fill_hex, palette.ink_hex
    );

    let (tx, ty) = geom.text_center;
    let _ = write!(
        out,
        r#"<text x="{}" y="{}" font-size="{font_px}" font-weight="500" text-anchor="middle" dominant-baseline="central" fill="{}">"#,
        format_num(tx),
        format_num(ty),
        palette.ink_hex
    );
    push_xml_escaped(out, label.text);
    out.push_str("</text>");
}

/// Returns `true` for scalar values forbidden in XML 1.0 §2.2 documents (even as
/// character references): C0 controls other than `\t`, `\n`, `\r`, plus the UTF-8
/// noncharacters `U+FFFE` and `U+FFFF`.
#[inline]
fn is_xml_1_0_illegal(ch: char) -> bool {
    let cp = ch as u32;
    (cp < 0x20 && cp != 0x09 && cp != 0x0A && cp != 0x0D) || cp == 0xFFFE || cp == 0xFFFF
}

fn push_xml_escaped(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ if is_xml_1_0_illegal(ch) => out.push('\u{FFFD}'),
            _ => out.push(ch),
        }
    }
}

#[inline]
fn nm_to_px(nm: i32) -> f64 {
    f64::from(nm) / PX_TO_NM
}

fn format_num(v: f64) -> String {
    format_scaled(v, 1_000.0, 3)
}

fn format_matrix_num(v: f64) -> String {
    format_scaled(v, 1_000_000.0, 6)
}

fn format_scaled(v: f64, scale: f64, decimals: usize) -> String {
    let rounded = (v * scale).round() / scale;
    let clean = if rounded == 0.0 { 0.0 } else { rounded };
    let mut s = format!("{clean:.decimals$}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        s.clear();
        s.push('0');
    }
    s
}

#[cfg(test)]
mod tests {
    use omnia_doc::{Doc, GRID_NM, Label, Orient, Part, Pt, Rect, SymbolId, Wire};
    use omnia_symbols::SymbolLibrary;
    use proptest::{collection::vec, prelude::*};

    use super::*;
    use crate::{
        AgentService, ErrorCode, Form, OpName, Operation, Output, Request, Response,
        schema::{DocId, EditOp, OrientName, Point, RenderSvgArgs, ThemeName},
    };

    const G: i32 = GRID_NM;

    fn new_doc(svc: &mut AgentService, session: crate::SessionId) -> DocId {
        let req = Request::new(Operation::New(Default::default()), None).expect("valid request");
        svc.handle(session, &req).doc_id().expect("doc_id")
    }

    fn call(svc: &mut AgentService, session: crate::SessionId, op: Operation) -> Response {
        let req = Request::new(op, None).expect("valid request");
        let env_resp = svc.handle_in(session, &req, Form::Envelope);
        let args_req = Request::from_arguments(req.op().name(), req.to_arguments().as_bytes())
            .expect("arguments round-trip");
        let args_resp = svc.handle_in(session, &args_req, Form::Arguments);
        assert_eq!(env_resp.to_json(), args_resp.to_json());
        let decoded = Response::from_slice(req.op().name(), env_resp.to_json().as_bytes())
            .expect("response validates against published schema");
        assert_eq!(decoded, env_resp);
        env_resp
    }

    #[test]
    fn a2_4_empty_sheet_and_degenerate_area_are_deterministic() {
        let mut svc = AgentService::headless();
        let session = svc.open_session();
        let doc_id = new_doc(&mut svc, session);

        for theme in [ThemeName::Graphite, ThemeName::Gray] {
            let r1 = call(
                &mut svc,
                session,
                Operation::RenderSvg(RenderSvgArgs {
                    doc_id,
                    area: None,
                    theme,
                }),
            );
            let r2 = call(
                &mut svc,
                session,
                Operation::RenderSvg(RenderSvgArgs {
                    doc_id,
                    area: None,
                    theme,
                }),
            );
            assert_eq!(r1.to_json(), r2.to_json());
            let Ok(Output::RenderSvg(out)) = r1.outcome() else {
                panic!("expected RenderSvg output");
            };
            assert!(
                out.svg
                    .starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\"")
            );
            assert!(out.svg.contains(r#"viewBox="-160 -120 320 240""#));
            assert!(out.svg.ends_with("</svg>"));

            // Degenerate zero-area bounds expand symmetrically to a valid positive viewBox.
            let point_area = Bounds::new(Rect {
                min: Pt { x: G, y: 2 * G },
                max: Pt { x: G, y: 2 * G },
            })
            .unwrap();
            let r3 = call(
                &mut svc,
                session,
                Operation::RenderSvg(RenderSvgArgs {
                    doc_id,
                    area: Some(point_area),
                    theme,
                }),
            );
            let Ok(Output::RenderSvg(out3)) = r3.outcome() else {
                panic!("expected RenderSvg output");
            };
            assert!(out3.svg.contains(r#"viewBox="0 20 40 40""#));
        }
    }

    #[test]
    fn a2_4_parts_wires_junctions_labels_and_xml_escaping() {
        let mut svc = AgentService::headless();
        let session = svc.open_session();
        let doc_id = new_doc(&mut svc, session);

        let ops = vec![
            EditOp::PlacePart {
                symbol: "Resistor-IEEE-Standard".into(),
                at: Point(Pt { x: 0, y: 0 }),
                orient: OrientName(Orient::IDENTITY),
                designator: "R1<script>".into(),
                value: "10k&\"'\\".into(),
            },
            EditOp::PlacePart {
                symbol: "Ground-COM-General".into(),
                at: Point(Pt { x: 4 * G, y: 2 * G }),
                orient: OrientName(Orient::IDENTITY),
                designator: "GND1".into(),
                value: "".into(),
            },
            EditOp::AddWires {
                wires: vec![
                    [Point(Pt { x: 2 * G, y: 0 }), Point(Pt { x: 4 * G, y: 0 })],
                    [Point(Pt { x: 4 * G, y: 0 }), Point(Pt { x: 6 * G, y: 0 })],
                    [
                        Point(Pt { x: 4 * G, y: 0 }),
                        Point(Pt { x: 4 * G, y: 2 * G }),
                    ],
                ],
            },
            EditOp::AddLabel {
                at: Point(Pt { x: 4 * G, y: 0 }),
                text: "NET<A&B>\n\"1\"".into(),
            },
        ];
        let apply_req = Request::new(
            Operation::Apply(crate::schema::ApplyArgs {
                doc_id,
                expected_revision: 0,
                operations: ops,
                preview_id: None,
                circuit: None,
            }),
            None,
        )
        .unwrap();
        let apply_resp = svc.handle(session, &apply_req);
        assert!(apply_resp.outcome().is_ok());

        let resp = call(
            &mut svc,
            session,
            Operation::RenderSvg(RenderSvgArgs {
                doc_id,
                area: None,
                theme: ThemeName::Graphite,
            }),
        );
        let Ok(Output::RenderSvg(out)) = resp.outcome() else {
            panic!("expected RenderSvg");
        };
        let svg = &out.svg;
        // Parts rendered via SymbolArt::write_svg paths inside transformed groups.
        assert!(svg.contains(r#"<g id="parts">"#));
        assert!(svg.contains("<path "));
        // Wires and junction dot at (4*G, 0) -> (80, 0) px.
        assert!(svg.contains(r#"<g id="wires""#));
        assert!(svg.contains(r#"<g id="junctions""#));
        assert!(svg.contains(r#"<circle cx="80" cy="0" r="4"/>"#));
        // Multi-pin resistor renders pin numbers 1 and 2; single-pin ground omits pin number.
        assert!(svg.contains(">1</text>"));
        assert!(svg.contains(">2</text>"));
        assert_eq!(svg.matches(">1</text>").count(), 1);
        // Arbitrary XML characters in designator, value, and net label are safely escaped.
        assert!(!svg.contains("<script>"));
        assert!(svg.contains("R1&lt;script&gt;"));
        assert!(svg.contains("10k&amp;&quot;&#39;\\\\"));
        assert!(svg.contains("NET&lt;A&amp;B&gt;\\n&quot;1&quot;"));
    }

    /// `PD6`: the agent's SVG shows a value label with its declared primary unit (`10kΩ`,
    /// `5V`), shows a unit the user already wrote once (`12V`), and leaves the stored
    /// `Part::value` raw.
    #[test]
    fn pd6_render_svg_value_labels_show_the_declared_unit() {
        let symbols = SymbolLibrary::builtin();
        let catalog = omnia_parts::Catalog::builtin();
        let mut doc = Doc::new();
        let mut placed = Vec::new();
        for (source, at, designator, value) in [
            ("omnia:resistor", Pt { x: 0, y: 0 }, "R1", "10k"),
            ("omnia:vsource-dc", Pt { x: 20 * G, y: 0 }, "V1", "5"),
            ("omnia:vsource-dc", Pt { x: 40 * G, y: 0 }, "V2", "12V"),
        ] {
            let cmd = catalog
                .place_command_with_value(
                    source,
                    at,
                    Orient::IDENTITY,
                    designator.into(),
                    Some(value),
                )
                .unwrap();
            let change = doc.apply(cmd).unwrap();
            let [omnia_doc::ItemId::Part(id)] = change.added.as_slice() else {
                panic!("expected one part");
            };
            placed.push(*id);
        }
        let args = RenderSvgArgs {
            doc_id: DocId(1),
            area: None,
            theme: ThemeName::Graphite,
        };
        let svg = render_svg(&doc, &symbols, &args).unwrap().svg;
        assert!(svg.contains(">10kΩ</text>"), "{svg}");
        assert!(svg.contains(">5V</text>"), "{svg}");
        assert!(svg.contains(">12V</text>"), "{svg}");
        assert!(!svg.contains(">12VV</text>"), "{svg}");
        assert_eq!(doc.part(placed[0]).unwrap().value.as_ref(), "10k");
        assert_eq!(doc.part(placed[1]).unwrap().value.as_ref(), "5");
    }

    #[test]
    fn a2_4_service_errors_unknown_doc_bad_area_bad_theme_and_idempotency_key() {
        let mut svc = AgentService::headless();
        let session = svc.open_session();
        let doc_id = new_doc(&mut svc, session);

        // Unknown doc_id.
        let missing = call(
            &mut svc,
            session,
            Operation::RenderSvg(RenderSvgArgs {
                doc_id: DocId(999),
                area: None,
                theme: ThemeName::Graphite,
            }),
        );
        let Err(err) = missing.outcome() else {
            panic!("expected document_not_found");
        };
        assert_eq!(err.code(), ErrorCode::DocumentNotFound);

        // Bad area: min > max.
        let bad_bounds_env = format!(
            r#"{{"op":"render_svg","params":{{"doc_id":"{doc_id}","area":{{"min":[100,100],"max":[0,0]}},"theme":"graphite"}}}}"#
        );
        let err = Request::from_slice(bad_bounds_env.as_bytes()).unwrap_err();
        assert_eq!(err.code(), ErrorCode::SchemaViolation);

        // Bad area: outside K1.
        let oob_env = format!(
            r#"{{"op":"render_svg","params":{{"doc_id":"{doc_id}","area":{{"min":[-1000000001,0],"max":[0,0]}},"theme":"graphite"}}}}"#
        );
        let err = Request::from_slice(oob_env.as_bytes()).unwrap_err();
        assert_eq!(err.code(), ErrorCode::SchemaViolation);

        // Bad theme (unknown string or missing theme).
        let bad_theme =
            format!(r#"{{"op":"render_svg","params":{{"doc_id":"{doc_id}","theme":"neon"}}}}"#);
        let err = Request::from_slice(bad_theme.as_bytes()).unwrap_err();
        assert_eq!(err.code(), ErrorCode::SchemaViolation);

        let missing_theme = format!(r#"{{"op":"render_svg","params":{{"doc_id":"{doc_id}"}}}}"#);
        let err = Request::from_slice(missing_theme.as_bytes()).unwrap_err();
        assert_eq!(err.code(), ErrorCode::SchemaViolation);

        // Rejected idempotency_key in both envelope and MCP arguments forms.
        let keyed_env = format!(
            r#"{{"op":"render_svg","params":{{"doc_id":"{doc_id}","theme":"graphite"}},"idempotency_key":"k1"}}"#
        );
        let err = Request::from_slice(keyed_env.as_bytes()).unwrap_err();
        assert_eq!(err.code(), ErrorCode::SchemaViolation);
        let keyed_args =
            format!(r#"{{"doc_id":"{doc_id}","theme":"graphite","idempotency_key":"k1"}}"#);
        let err = Request::from_arguments(OpName::RenderSvg, keyed_args.as_bytes()).unwrap_err();
        assert_eq!(err.code(), ErrorCode::SchemaViolation);
    }

    #[test]
    fn a2_4_unknown_symbol_returns_internal_error() {
        let library = SymbolLibrary::builtin();
        let bad_part = Part {
            symbol: SymbolId(999),
            at: Pt::ZERO,
            orient: Orient::IDENTITY,
            designator: "X1".into(),
            value: "".into(),
        };
        let bounds = Rect::new(Pt { x: -G, y: -G }, Pt { x: G, y: G }).unwrap();
        let doc = Doc::from_items(
            [(bad_part, vec![Pt::ZERO], bounds)],
            std::iter::empty(),
            std::iter::empty(),
        )
        .unwrap();
        let err = render_svg(
            &doc,
            &library,
            &RenderSvgArgs {
                doc_id: DocId(1),
                area: None,
                theme: ThemeName::Graphite,
            },
        )
        .unwrap_err();
        assert_eq!(err.code(), ErrorCode::Internal);
    }

    proptest! {
        #[test]
        fn a2_4_reverse_insertion_and_repeated_runs_are_byte_identical(
            coords in vec((-10i32..=10, -10i32..=10, 0usize..8, 0usize..8), 1..8),
            wire_coords in vec((-10i32..=10, -10i32..=10, 1i32..=5, any::<bool>()), 0..6),
            label_coords in vec((-10i32..=10, -10i32..=10, "[A-Z0-9_<>&]{1,6}"), 0..4),
            theme_idx in 0usize..2,
            use_area in any::<bool>(),
        ) {
            let library = SymbolLibrary::builtin();
            let sym_ids: Vec<SymbolId> = library.iter().take(8).map(|d| d.id).collect();

            let mut parts = Vec::new();
            for (idx, &(gx, gy, sym_i, orient_i)) in coords.iter().enumerate() {
                let def = library.get(sym_ids[sym_i % sym_ids.len()]);
                let at = Pt { x: gx * G, y: gy * G };
                let orient = Orient::ALL[orient_i % Orient::ALL.len()];
                let pins: Vec<Pt> = def.pins.iter().map(|p| at + orient.apply(p.at)).collect();
                let part = Part {
                    symbol: def.id,
                    at,
                    orient,
                    designator: format!("U{idx}").into(),
                    value: format!("V{idx}").into(),
                };
                parts.push((part, pins, def.bounds));
            }
            let wires: Vec<Wire> = wire_coords
                .iter()
                .map(|&(gx, gy, len, horiz)| {
                    let a = Pt { x: gx * G, y: gy * G };
                    let b = if horiz {
                        Pt { x: (gx + len) * G, y: gy * G }
                    } else {
                        Pt { x: gx * G, y: (gy + len) * G }
                    };
                    Wire { a, b }
                })
                .collect();
            let labels: Vec<Label> = label_coords
                .iter()
                .map(|(gx, gy, text)| Label {
                    at: Pt { x: gx * G, y: gy * G },
                    text: text.clone().into(),
                })
                .collect();

            let doc_fwd = Doc::from_items(parts.clone(), wires.clone(), labels.clone()).unwrap();
            let doc_rev = Doc::from_items(
                parts.into_iter().rev(),
                wires.into_iter().rev(),
                labels.into_iter().rev(),
            )
            .unwrap();

            let theme = if theme_idx == 0 { ThemeName::Graphite } else { ThemeName::Gray };
            let area = use_area.then(|| {
                Bounds::new(Rect {
                    min: Pt { x: -12 * G, y: -12 * G },
                    max: Pt { x: 12 * G, y: 12 * G },
                })
                .unwrap()
            });
            let args = RenderSvgArgs { doc_id: DocId(1), area, theme };

            let out_fwd_1 = render_svg(&doc_fwd, &library, &args).unwrap();
            let out_fwd_2 = render_svg(&doc_fwd, &library, &args).unwrap();
            let out_rev = render_svg(&doc_rev, &library, &args).unwrap();
            prop_assert_eq!(&out_fwd_1.svg, &out_fwd_2.svg);
            prop_assert_eq!(&out_fwd_1.svg, &out_rev.svg);
        }
    }

    fn is_valid_xml_amp(rest: &str) -> bool {
        ["&amp;", "&lt;", "&gt;", "&quot;", "&apos;", "&#39;"]
            .iter()
            .any(|ent| rest.starts_with(ent))
    }

    fn assert_well_formed_xml_1_0(xml: &str) {
        assert!(
            !xml.chars().any(is_xml_1_0_illegal),
            "SVG contains XML 1.0 illegal character"
        );
        let bytes = xml.as_bytes();
        let mut i = 0;
        let mut stack: Vec<&str> = Vec::new();
        let mut saw_root = false;

        while i < bytes.len() {
            if bytes[i] == b'<' {
                let mut quote: Option<u8> = None;
                let mut end = None;
                let mut j = i + 1;
                while j < bytes.len() {
                    let b = bytes[j];
                    if let Some(q) = quote {
                        if b == q {
                            quote = None;
                        }
                    } else if b == b'"' || b == b'\'' {
                        quote = Some(b);
                    } else if b == b'>' {
                        end = Some(j);
                        break;
                    }
                    j += 1;
                }
                let end = end.expect("unclosed '<' tag in SVG");
                let raw_tag = xml[i + 1..end].trim();
                assert!(!raw_tag.is_empty(), "empty XML tag");
                if let Some(closing) = raw_tag.strip_prefix('/') {
                    let name = closing.trim();
                    assert_eq!(stack.pop(), Some(name), "mismatched closing tag </{name}>");
                } else {
                    let self_closing = raw_tag.ends_with('/');
                    let tag_body = raw_tag.strip_suffix('/').unwrap_or(raw_tag).trim_end();
                    let name_end = tag_body
                        .find(|c: char| c.is_ascii_whitespace())
                        .unwrap_or(tag_body.len());
                    let name = &tag_body[..name_end];
                    assert!(!name.is_empty(), "missing XML tag name");
                    let mut attrs = tag_body[name_end..].trim_start();
                    while !attrs.is_empty() {
                        let eq = attrs.find('=').expect("attribute missing '='");
                        let after_eq = attrs[eq + 1..].trim_start();
                        let q = after_eq
                            .bytes()
                            .next()
                            .filter(|&b| b == b'"' || b == b'\'')
                            .expect("attribute value must be quoted");
                        let val_start = 1;
                        let val_end = after_eq[val_start..]
                            .find(q as char)
                            .expect("unclosed attribute quote");
                        let val = &after_eq[val_start..val_start + val_end];
                        assert!(!val.contains('<'), "raw '<' inside attribute: {val}");
                        for (idx, _) in val.match_indices('&') {
                            assert!(
                                is_valid_xml_amp(&val[idx..]),
                                "unescaped '&' inside attribute: {val}"
                            );
                        }
                        attrs = after_eq[val_start + val_end + 1..].trim_start();
                    }
                    saw_root = true;
                    if !self_closing {
                        stack.push(name);
                    }
                }
                i = end + 1;
            } else {
                let next_lt = bytes[i..]
                    .iter()
                    .position(|&b| b == b'<')
                    .map_or(bytes.len(), |p| i + p);
                let text = &xml[i..next_lt];
                assert!(!text.contains('>'), "raw '>' inside text node: {text}");
                for (idx, _) in text.match_indices('&') {
                    assert!(
                        is_valid_xml_amp(&text[idx..]),
                        "unescaped '&' inside text node: {text}"
                    );
                }
                i = next_lt;
            }
        }
        assert!(saw_root, "empty SVG document");
        assert!(stack.is_empty(), "unclosed XML tags: {stack:?}");
    }

    #[test]
    fn a2_4_xml_illegal_control_chars_are_sanitized_to_well_formed_xml() {
        let mut svc = AgentService::headless();
        let session = svc.open_session();
        let doc_id = new_doc(&mut svc, session);

        let ops = vec![
            EditOp::PlacePart {
                symbol: "Resistor-IEEE-Standard".into(),
                at: Point(Pt { x: 0, y: 0 }),
                orient: OrientName(Orient::IDENTITY),
                designator: "R\u{0}1\u{1}\u{8}\u{b}\u{c}\u{1f}\u{fffe}\u{ffff}\t&<>".into(),
                value: "10k\u{0}\n\r\u{1}".into(),
            },
            EditOp::AddLabel {
                at: Point(Pt { x: 4 * G, y: 0 }),
                text: "NET\u{0}\u{1}\u{b}\u{fffe}\u{ffff}\tA&B\nC".into(),
            },
        ];
        let apply_req = Request::new(
            Operation::Apply(crate::schema::ApplyArgs {
                doc_id,
                expected_revision: 0,
                operations: ops,
                preview_id: None,
                circuit: None,
            }),
            None,
        )
        .unwrap();
        assert!(svc.handle(session, &apply_req).outcome().is_ok());

        for theme in [ThemeName::Graphite, ThemeName::Gray] {
            let r1 = call(
                &mut svc,
                session,
                Operation::RenderSvg(RenderSvgArgs {
                    doc_id,
                    area: None,
                    theme,
                }),
            );
            let r2 = call(
                &mut svc,
                session,
                Operation::RenderSvg(RenderSvgArgs {
                    doc_id,
                    area: None,
                    theme,
                }),
            );
            assert_eq!(r1.to_json(), r2.to_json());
            let Ok(Output::RenderSvg(out)) = r1.outcome() else {
                panic!("expected RenderSvg");
            };
            assert_well_formed_xml_1_0(&out.svg);
            assert!(out.svg.contains(
                "R\u{FFFD}1\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\t&amp;&lt;&gt;"
            ));
            assert!(out.svg.contains("10k\u{FFFD}\\n\\r\u{FFFD}"));
            assert!(
                out.svg
                    .contains("NET\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\tA&amp;B\\nC")
            );
        }
        assert_eq!(flattened_char_len("A\u{1}B\nC"), 6);
    }

    #[test]
    fn global_label_svg_all_shapes_and_orientations_fit_viewbox_and_contain_text() {
        let symbols = SymbolLibrary::builtin();
        let orientations = [
            Orient::IDENTITY,
            Orient::ROT_90,
            Orient::ROT_180,
            Orient::ROT_270,
        ];
        for shape in omnia_doc::GlobalLabelShape::ALL {
            for orient in orientations {
                let mut doc = Doc::new();
                doc.apply(omnia_doc::Command::AddGlobalLabel {
                    at: Pt::ZERO,
                    text: "SDA_BUS_LONG".into(),
                    shape,
                    orient,
                })
                .expect("add global label");
                let rendered = render_svg(
                    &doc,
                    &symbols,
                    &RenderSvgArgs {
                        doc_id: DocId(0),
                        area: None,
                        theme: ThemeName::Gray,
                    },
                )
                .expect("render_svg");
                assert_well_formed_xml_1_0(&rendered.svg);
                assert!(rendered.svg.contains("<polygon points=\""));
                assert!(rendered.svg.contains(">SDA_BUS_LONG</text>"));

                // Parse emitted `viewBox="min_x min_y width height"` attribute.
                let vb_start =
                    rendered.svg.find("viewBox=\"").expect("viewBox attr") + "viewBox=\"".len();
                let vb_end = rendered.svg[vb_start..].find('"').expect("viewBox end") + vb_start;
                let nums: Vec<f64> = rendered.svg[vb_start..vb_end]
                    .split_whitespace()
                    .map(|s| s.parse::<f64>().expect("viewBox number"))
                    .collect();
                assert_eq!(nums.len(), 4);
                let (vb_x, vb_y, vb_w, vb_h) = (nums[0], nums[1], nums[2], nums[3]);

                let label = LabelEntry {
                    id: omnia_doc::LabelId(0),
                    at: Pt::ZERO,
                    text: "SDA_BUS_LONG",
                    kind: omnia_doc::LabelKind::global(shape, orient),
                };
                let geom = global_label_svg_geom(
                    &label,
                    shape,
                    orient,
                    omnia_doc::GlobalLabelScale::DEFAULT,
                );

                // Every polygon vertex must lie inside the computed viewBox without clipping.
                for &(px, py) in &geom.points {
                    assert!(
                        px >= vb_x && px <= vb_x + vb_w,
                        "shape={shape:?} orient={orient:?}: x={px} outside [{}, {}]",
                        vb_x,
                        vb_x + vb_w
                    );
                    assert!(
                        py >= vb_y && py <= vb_y + vb_h,
                        "shape={shape:?} orient={orient:?}: y={py} outside [{}, {}]",
                        vb_y,
                        vb_y + vb_h
                    );
                }

                // Body rectangle must always be wide enough for horizontal text in all 4 directions
                // and center the text cleanly inside it.
                let (bl, bt, br, bb) = geom.body_rect;
                let est_w = est_text_width_px("SDA_BUS_LONG", SECONDARY_LABEL_PX);
                assert!(
                    br - bl >= est_w,
                    "shape={shape:?} orient={orient:?}: body width {} < text width {}",
                    br - bl,
                    est_w
                );
                assert!(
                    bb - bt >= 19.9,
                    "shape={shape:?} orient={orient:?}: body height {} < 20",
                    bb - bt
                );
                let (tx, ty) = geom.text_center;
                assert!(tx > bl && tx < br && ty > bt && ty < bb);
            }
        }
    }

    #[test]
    fn global_label_svg_scales_geometry_font_and_viewbox() {
        let symbols = SymbolLibrary::builtin();
        let scale = omnia_doc::GlobalLabelScale::from_percent(150).unwrap();
        let mut doc = Doc::new();
        let change = doc
            .apply(omnia_doc::Command::AddGlobalLabel {
                at: Pt::ZERO,
                text: "CLK_150".into(),
                shape: omnia_doc::GlobalLabelShape::Bidirectional,
                orient: Orient::IDENTITY,
            })
            .expect("add global label");
        let omnia_doc::ItemId::Label(id) = change.added[0] else {
            panic!("expected label");
        };
        doc.apply(omnia_doc::Command::SetLabelKind {
            label: id,
            kind: omnia_doc::LabelKind::Global {
                shape: omnia_doc::GlobalLabelShape::Bidirectional,
                orient: Orient::IDENTITY,
                scale,
            },
        })
        .expect("scale global label");

        let rendered = render_svg(
            &doc,
            &symbols,
            &RenderSvgArgs {
                doc_id: DocId(0),
                area: None,
                theme: ThemeName::Gray,
            },
        )
        .expect("render_svg");
        assert_well_formed_xml_1_0(&rendered.svg);
        assert!(rendered.svg.contains(r#"font-size="19.5""#));
        assert!(rendered.svg.contains(r#"stroke-width="2.25""#));

        let label = LabelEntry {
            id,
            at: Pt::ZERO,
            text: "CLK_150",
            kind: omnia_doc::LabelKind::Global {
                shape: omnia_doc::GlobalLabelShape::Bidirectional,
                orient: Orient::IDENTITY,
                scale,
            },
        };
        let base_geom = global_label_svg_geom(
            &label,
            omnia_doc::GlobalLabelShape::Bidirectional,
            Orient::IDENTITY,
            omnia_doc::GlobalLabelScale::DEFAULT,
        );
        let scaled_geom = global_label_svg_geom(
            &label,
            omnia_doc::GlobalLabelShape::Bidirectional,
            Orient::IDENTITY,
            scale,
        );
        let base_h = base_geom.body_rect.3 - base_geom.body_rect.1;
        let scaled_h = scaled_geom.body_rect.3 - scaled_geom.body_rect.1;
        assert!((scaled_h - base_h * 1.5).abs() < 1e-6);

        // Long wide-glyph labels ('W' ~0.96 em, 'm' ~0.888 em, 'Æ' ~1.003 em in Inter Medium) at
        // 200% scale must fit comfortably inside both their polygon body and emitted SVG viewBox.
        let wide_scale = omnia_doc::GlobalLabelScale::from_percent(200).unwrap();
        let font_200 = SECONDARY_LABEL_PX * 2.0;
        for (ch, actual_em) in [('W', 0.96_f64), ('m', 0.888_f64), ('Æ', 1.003_f64)] {
            let wide_text = ch.to_string().repeat(50);
            let mut wide_doc = Doc::new();
            let wc = wide_doc
                .apply(omnia_doc::Command::AddGlobalLabel {
                    at: Pt::ZERO,
                    text: wide_text.as_str().into(),
                    shape: omnia_doc::GlobalLabelShape::Passive,
                    orient: Orient::IDENTITY,
                })
                .expect("add wide global label");
            let omnia_doc::ItemId::Label(wid) = wc.added[0] else {
                panic!("expected label");
            };
            wide_doc
                .apply(omnia_doc::Command::SetLabelKind {
                    label: wid,
                    kind: omnia_doc::LabelKind::Global {
                        shape: omnia_doc::GlobalLabelShape::Passive,
                        orient: Orient::IDENTITY,
                        scale: wide_scale,
                    },
                })
                .expect("scale wide global label");
            let wide_svg = render_svg(
                &wide_doc,
                &symbols,
                &RenderSvgArgs {
                    doc_id: DocId(0),
                    area: None,
                    theme: ThemeName::Gray,
                },
            )
            .expect("render wide svg");
            assert_well_formed_xml_1_0(&wide_svg.svg);
            let vb_start =
                wide_svg.svg.find("viewBox=\"").expect("viewBox attr") + "viewBox=\"".len();
            let vb_end = wide_svg.svg[vb_start..].find('"').expect("viewBox end") + vb_start;
            let vb: Vec<f64> = wide_svg.svg[vb_start..vb_end]
                .split_whitespace()
                .map(|s| s.parse::<f64>().expect("viewBox number"))
                .collect();
            let wide_entry = LabelEntry {
                id: wid,
                at: Pt::ZERO,
                text: &wide_text,
                kind: omnia_doc::LabelKind::Global {
                    shape: omnia_doc::GlobalLabelShape::Passive,
                    orient: Orient::IDENTITY,
                    scale: wide_scale,
                },
            };
            let wide_geom = global_label_svg_geom(
                &wide_entry,
                omnia_doc::GlobalLabelShape::Passive,
                Orient::IDENTITY,
                wide_scale,
            );
            let body_w = wide_geom.body_rect.2 - wide_geom.body_rect.0;
            let actual_advance = 50.0 * actual_em * font_200;
            assert!(
                body_w >= actual_advance,
                "char={ch}: 200% body width {body_w} < actual Inter advance {actual_advance}"
            );
            assert!(
                vb[2] >= actual_advance,
                "char={ch}: 200% viewBox width {} < actual Inter advance {actual_advance}",
                vb[2]
            );
        }
    }
}
