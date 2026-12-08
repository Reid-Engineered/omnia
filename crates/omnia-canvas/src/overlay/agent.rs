//! A4.3: agent-preview ghost rendering inside [`super::OverlayView`] (`mcp-plan.md` §11.6.3,
//! `D4`, `D7`, `INV6`, `INV7`, `INV11`, `B10`).
//!
//! Defines protocol-free `omnia-doc`-only geometry/diff snapshot types ([`AgentGhostPart`],
//! [`AgentGhostMovedPart`], [`AgentPreviewGhost`]) and paints them across two `window.paint_layer`
//! passes above selection/net-highlight and before tool snap markers:
//! - Added items & K6 junctions: `stage/snap` + `stage/ink`
//! - Moved/modified items: `stage/select` / `stage/select-halo` + dashed `stage/ink-secondary`
//!   origin footprint
//! - Removed items & K6 junctions: `mark/conflict` dashed frame + 2-logical-px snapped
//!   horizontal strike-bar / hollow K6 ring
//!
//! Strictly zero colour literals (`INV6`), zero warm heap allocations (`B10`), device-pixel-snapped
//! quads + `CachedSheet` sprites (`Window::paint_svg`) / `CachedSheet::text_cache()`. Never
//! notifies `SheetView` or mutates `CachedSheet::hidden` (`INV11`).

use super::{
    BAND_DASH_PX, BAND_GAP_PX, DevRect, LABEL_HALF_PX, OverlayPaintScope, PART_FRAME_PAD_PX,
    ghosts::{GhostPaintParams, GhostSizes, paint_symbol_shape, wire_bounds},
    gpui_color, label_rect_dev, padded_rect_dev, paint_dashed_outline, paint_quad_scoped,
    paint_solid_outline, run_gpui, run_omnia, wire_rect_dev,
};
use crate::{
    sheet::lod,
    snap_px::{centered_square, device_rect, device_to_logical, match_parity, stroke_device_px},
};
use gpui::{App, BorderStyle, Corners, Edges, Hsla, Window, fill, px, quad};
use omnia_doc::{DocLineage, Label, Orient, Pt, Rect, SymbolId, Wire};
use omnia_theme::Theme;

/// Logical thickness of the horizontal strike-bar drawn over removed parts and labels (§11.6.3).
const STRIKE_BAR_PX: f64 = 2.0;
/// Logical extra diameter for the hollow K6 ring around removed junctions (§11.6.3).
const REMOVED_JUNCTION_RING_EXTRA_PX: f64 = 4.0;
/// Logical border thickness for the hollow K6 ring around removed junctions.
const REMOVED_JUNCTION_RING_STROKE_PX: f64 = 1.5;

const ADDED_HALO_ALPHA: f32 = 0.18;
const ADDED_WIRE_HALO_ALPHA: f32 = 0.26;
const ADDED_FG_ALPHA: f32 = 0.90;
const MOVED_HALO_ALPHA: f32 = 0.24;
const MOVED_OUTLINE_ALPHA: f32 = 0.90;
const MOVED_WIRE_ALPHA: f32 = 0.85;
const ORIGIN_DASH_ALPHA: f32 = 0.55;
const GHOST_INK_ALPHA: f32 = 0.65;
const REMOVED_HALO_ALPHA: f32 = 0.18;
const REMOVED_WIRE_HALO_ALPHA: f32 = 0.22;
const REMOVED_FG_ALPHA: f32 = 0.90;
const REMOVED_STRIKE_ALPHA: f32 = 0.85;

/// Resolved geometry for an added or moved destination part in [`AgentPreviewGhost`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentGhostPart {
    pub symbol: SymbolId,
    pub at: Pt,
    pub orient: Orient,
    pub body: Rect,
}

/// Before/after geometry for a moved or edited part in [`AgentPreviewGhost`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentGhostMovedPart {
    pub before_body: Rect,
    pub after: AgentGhostPart,
    /// `true` for `SetText` edits whose geometry (`symbol`, `at`, `orient`, `body`) did not change.
    pub text_only: bool,
}

/// Protocol-free geometry/diff snapshot of a pending agent edit (`mcp-plan.md` §11.6.3).
///
/// Built from `omnia-doc` types only so `omnia-canvas` stays independent of `omnia-agent`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentPreviewGhost {
    pub base_revision: u64,
    pub base_lineage: DocLineage,
    pub added_parts: Vec<AgentGhostPart>,
    pub moved_parts: Vec<AgentGhostMovedPart>,
    pub removed_parts: Vec<Rect>,
    pub added_wires: Vec<Wire>,
    pub modified_wires: Vec<(Wire, Wire)>,
    pub removed_wires: Vec<Wire>,
    pub added_labels: Vec<Label>,
    pub modified_labels: Vec<(Label, Label)>,
    pub removed_labels: Vec<Label>,
    pub added_junctions: Vec<Pt>,
    pub removed_junctions: Vec<Pt>,
    pub dirty: Option<Rect>,
}

impl AgentPreviewGhost {
    /// Returns `true` when the preview contains no visual elements to paint.
    pub fn is_empty(&self) -> bool {
        self.added_parts.is_empty()
            && self.moved_parts.is_empty()
            && self.removed_parts.is_empty()
            && self.added_wires.is_empty()
            && self.modified_wires.is_empty()
            && self.removed_wires.is_empty()
            && self.added_labels.is_empty()
            && self.modified_labels.is_empty()
            && self.removed_labels.is_empty()
            && self.added_junctions.is_empty()
            && self.removed_junctions.is_empty()
    }
}

/// Theme-token palette for [`paint_agent_ghosts`] (`INV6`: zero colour literals).
#[derive(Clone, Copy)]
struct AgentPalette {
    added_halo: Hsla,
    added_wire_halo: Hsla,
    added_fg: Hsla,
    moved_halo: Hsla,
    moved_outline: Hsla,
    moved_wire: Hsla,
    origin_dashed: Hsla,
    ghost_ink: Hsla,
    removed_halo: Hsla,
    removed_wire_halo: Hsla,
    removed_fg: Hsla,
    removed_strike: Hsla,
}

impl AgentPalette {
    fn from_theme(theme: &'static Theme) -> Self {
        let snap = gpui_color(theme.stage_snap);
        let select = gpui_color(theme.stage_select);
        let select_halo = gpui_color(theme.stage_select_halo);
        let ink = gpui_color(theme.stage_ink);
        let ink_secondary = gpui_color(theme.stage_ink_secondary);
        let conflict = gpui_color(theme.mark_conflict);
        Self {
            added_halo: snap.opacity(ADDED_HALO_ALPHA),
            added_wire_halo: snap.opacity(ADDED_WIRE_HALO_ALPHA),
            added_fg: snap.opacity(ADDED_FG_ALPHA),
            moved_halo: select_halo.opacity(MOVED_HALO_ALPHA),
            moved_outline: select.opacity(MOVED_OUTLINE_ALPHA),
            moved_wire: select.opacity(MOVED_WIRE_ALPHA),
            origin_dashed: ink_secondary.opacity(ORIGIN_DASH_ALPHA),
            ghost_ink: ink.opacity(GHOST_INK_ALPHA),
            removed_halo: conflict.opacity(REMOVED_HALO_ALPHA),
            removed_wire_halo: conflict.opacity(REMOVED_WIRE_HALO_ALPHA),
            removed_fg: conflict.opacity(REMOVED_FG_ALPHA),
            removed_strike: conflict.opacity(REMOVED_STRIKE_ALPHA),
        }
    }
}

/// Paints dashed wire segments inside `rect` in whole device pixels (zero allocations).
fn paint_dashed_wire(
    wire: Wire,
    rect: DevRect,
    color: Hsla,
    sf: f32,
    scope: Option<&dyn OverlayPaintScope>,
    window: &mut Window,
) {
    let dash = stroke_device_px(BAND_DASH_PX, sf);
    let gap = stroke_device_px(BAND_GAP_PX, sf);
    let step = dash.saturating_add(gap).max(1);
    let vertical = wire.a.x == wire.b.x;
    if vertical {
        if rect.height <= dash {
            paint_quad_scoped(window, fill(rect.bounds(sf), color), scope);
            return;
        }
        let mut y = 0u32;
        while y < rect.height {
            let seg = dash.min(rect.height - y);
            paint_quad_scoped(
                window,
                fill(
                    device_rect(rect.left, rect.top + f64::from(y), rect.width, seg, sf),
                    color,
                ),
                scope,
            );
            y = y.saturating_add(step);
        }
    } else {
        if rect.width <= dash {
            paint_quad_scoped(window, fill(rect.bounds(sf), color), scope);
            return;
        }
        let mut x = 0u32;
        while x < rect.width {
            let seg = dash.min(rect.width - x);
            paint_quad_scoped(
                window,
                fill(
                    device_rect(rect.left + f64::from(x), rect.top, seg, rect.height, sf),
                    color,
                ),
                scope,
            );
            x = x.saturating_add(step);
        }
    }
}

/// Paints a snapped horizontal strike-bar across the vertical centre of `rect`.
fn paint_strike_bar(
    rect: DevRect,
    strike_dev: u32,
    color: Hsla,
    sf: f32,
    scope: Option<&dyn OverlayPaintScope>,
    window: &mut Window,
) {
    let h = strike_dev.max(1).min(rect.height);
    let top = rect.top + f64::from((rect.height.saturating_sub(h)) / 2);
    paint_quad_scoped(
        window,
        fill(device_rect(rect.left, top, rect.width, h, sf), color),
        scope,
    );
}

fn paint_part_halo(body: Rect, color: Hsla, params: &GhostPaintParams<'_>, window: &mut Window) {
    if !body.intersects(params.visible_padded) {
        return;
    }
    if let Some(rect) = padded_rect_dev(
        body,
        PART_FRAME_PAD_PX,
        params.camera,
        params.sf,
        params.clip,
    ) {
        paint_quad_scoped(window, fill(rect.bounds(params.sf), color), params.scope);
    }
}

fn paint_wire_halo(
    wire: Wire,
    wire_halo_dev: u32,
    color: Hsla,
    params: &GhostPaintParams<'_>,
    window: &mut Window,
) {
    if !wire_bounds(wire).intersects(params.visible_padded) {
        return;
    }
    if let Some(rect) = wire_rect_dev(wire, params.camera, params.sf, wire_halo_dev, params.clip) {
        paint_quad_scoped(window, fill(rect.bounds(params.sf), color), params.scope);
    }
}

fn paint_label_halo(at: Pt, color: Hsla, params: &GhostPaintParams<'_>, window: &mut Window) {
    if !params.visible_padded.contains(at) {
        return;
    }
    if let Some(rect) = label_rect_dev(at, LABEL_HALF_PX, params.camera, params.sf, params.clip) {
        paint_quad_scoped(window, fill(rect.bounds(params.sf), color), params.scope);
    }
}

fn paint_added_junctions(
    points: &[Pt],
    color: Hsla,
    params: &GhostPaintParams<'_>,
    window: &mut Window,
    cx: &App,
) {
    if points.is_empty() {
        return;
    }
    let Some(diameter) = lod::junction_diameter(params.camera) else {
        return;
    };
    let side = stroke_device_px(diameter, params.sf);
    for &p in points {
        if !params.visible_padded.contains(p) {
            continue;
        }
        let center = params.camera.world_to_screen(p);
        if side < 3 {
            paint_quad_scoped(
                window,
                fill(centered_square(center, side, params.sf), color),
                params.scope,
            );
        } else {
            let shape = params.masks.dot(center.x, center.y, diameter, params.sf);
            let (bounds, matrix) = shape.sprite(params.sf);
            let key = shape.mask.key.clone();
            run_gpui(params.scope, || {
                if let Err(error) =
                    window.paint_svg(bounds, key, Some(&shape.mask.svg), matrix, color, cx)
                {
                    eprintln!("agent ghost dot: {error}");
                }
            });
        }
    }
}

fn paint_removed_junctions(
    points: &[Pt],
    color: Hsla,
    params: &GhostPaintParams<'_>,
    window: &mut Window,
) {
    if points.is_empty() {
        return;
    }
    let Some(diameter) = lod::junction_diameter(params.camera) else {
        return;
    };
    let dot_dev = stroke_device_px(diameter, params.sf);
    let ring_dev = match_parity(
        stroke_device_px(diameter + REMOVED_JUNCTION_RING_EXTRA_PX, params.sf),
        dot_dev,
    );
    let border_dev = stroke_device_px(REMOVED_JUNCTION_RING_STROKE_PX, params.sf);
    let radius = device_to_logical(f64::from(ring_dev) / 2.0, params.sf);
    let border = device_to_logical(f64::from(border_dev), params.sf);
    let transparent_fill = color.opacity(0.0);
    for &p in points {
        if !params.visible_padded.contains(p) {
            continue;
        }
        let center = params.camera.world_to_screen(p);
        let bounds = centered_square(center, ring_dev, params.sf);
        paint_quad_scoped(
            window,
            quad(
                bounds,
                Corners::all(radius),
                transparent_fill,
                Edges::all(border),
                color,
                BorderStyle::Solid,
            ),
            params.scope,
        );
    }
}

/// Paints `ghost` across two `window.paint_layer` passes (Layer 1 halos/tints, Layer 2
/// foreground) inside `paint_overlay`'s content mask (`D4`, `D7`, `INV6`, `INV7`, `INV11`, `B10`).
pub(super) fn paint_agent_ghosts(
    ghost: &AgentPreviewGhost,
    params: &GhostPaintParams<'_>,
    window: &mut Window,
    cx: &App,
) {
    if ghost.is_empty()
        || params.bounds.size.width <= px(0.0)
        || params.bounds.size.height <= px(0.0)
    {
        return;
    }

    let palette = AgentPalette::from_theme(params.theme);
    let sizes = GhostSizes::for_params(params);
    let strike_dev = stroke_device_px(STRIKE_BAR_PX, params.sf);

    // Layer 1: translucent halos and tints.
    window.paint_layer(|window| {
        run_omnia(params.scope, || {
            for part in &ghost.added_parts {
                paint_part_halo(part.body, palette.added_halo, params, window);
            }
            for &wire in &ghost.added_wires {
                paint_wire_halo(
                    wire,
                    sizes.wire_halo_dev,
                    palette.added_wire_halo,
                    params,
                    window,
                );
            }
            for label in &ghost.added_labels {
                paint_label_halo(label.at, palette.added_halo, params, window);
            }

            for mp in &ghost.moved_parts {
                paint_part_halo(mp.after.body, palette.moved_halo, params, window);
            }
            for &(_, after) in &ghost.modified_wires {
                paint_wire_halo(
                    after,
                    sizes.wire_halo_dev,
                    palette.moved_halo,
                    params,
                    window,
                );
            }
            for (_, after) in &ghost.modified_labels {
                paint_label_halo(after.at, palette.moved_halo, params, window);
            }

            for &body in &ghost.removed_parts {
                paint_part_halo(body, palette.removed_halo, params, window);
            }
            for &wire in &ghost.removed_wires {
                paint_wire_halo(
                    wire,
                    sizes.wire_halo_dev,
                    palette.removed_wire_halo,
                    params,
                    window,
                );
            }
            for label in &ghost.removed_labels {
                paint_label_halo(label.at, palette.removed_halo, params, window);
            }
        });
    });

    // Layer 2: foreground outlines, sprites, wires, labels, strike-bars, and K6 junctions.
    window.paint_layer(|window| {
        run_omnia(params.scope, || {
            // ---- Added ----
            for part in &ghost.added_parts {
                if !part.body.intersects(params.visible_padded) {
                    continue;
                }
                if let Some(rect) = padded_rect_dev(
                    part.body,
                    PART_FRAME_PAD_PX,
                    params.camera,
                    params.sf,
                    params.clip,
                ) {
                    paint_solid_outline(
                        rect,
                        sizes.outline_dev,
                        palette.added_fg,
                        params.sf,
                        params.scope,
                        window,
                    );
                }
                if let Some(shape) = params.masks.symbol_at(
                    part.symbol,
                    part.at,
                    part.orient,
                    params.camera,
                    params.sf,
                ) {
                    paint_symbol_shape(
                        shape,
                        palette.ghost_ink,
                        params.use_lod_boxes(),
                        params.sf,
                        params.scope,
                        window,
                        cx,
                    );
                }
            }
            for &wire in &ghost.added_wires {
                if !wire_bounds(wire).intersects(params.visible_padded) {
                    continue;
                }
                if let Some(rect) = wire_rect_dev(
                    wire,
                    params.camera,
                    params.sf,
                    sizes.wire_width_dev,
                    params.clip,
                ) {
                    paint_quad_scoped(
                        window,
                        fill(rect.bounds(params.sf), palette.added_fg),
                        params.scope,
                    );
                }
            }
            for label in &ghost.added_labels {
                if !params.visible_padded.contains(label.at) {
                    continue;
                }
                if let Some(rect) = label_rect_dev(
                    label.at,
                    LABEL_HALF_PX,
                    params.camera,
                    params.sf,
                    params.clip,
                ) {
                    paint_solid_outline(
                        rect,
                        sizes.outline_dev,
                        palette.added_fg,
                        params.sf,
                        params.scope,
                        window,
                    );
                }
                let screen = params.camera.world_to_screen(label.at);
                paint_quad_scoped(
                    window,
                    fill(
                        centered_square(screen, sizes.label_dot_dev, params.sf),
                        palette.added_fg,
                    ),
                    params.scope,
                );
            }
            paint_added_junctions(&ghost.added_junctions, palette.added_fg, params, window, cx);

            // ---- Moved / modified ----
            for mp in &ghost.moved_parts {
                if !mp.text_only
                    && mp.before_body.intersects(params.visible_padded)
                    && let Some(rect) = padded_rect_dev(
                        mp.before_body,
                        PART_FRAME_PAD_PX,
                        params.camera,
                        params.sf,
                        params.clip,
                    )
                {
                    paint_dashed_outline(
                        rect,
                        sizes.outline_dev,
                        palette.origin_dashed,
                        params.sf,
                        params.scope,
                        window,
                    );
                }
                if !mp.after.body.intersects(params.visible_padded) {
                    continue;
                }
                if let Some(rect) = padded_rect_dev(
                    mp.after.body,
                    PART_FRAME_PAD_PX,
                    params.camera,
                    params.sf,
                    params.clip,
                ) {
                    paint_solid_outline(
                        rect,
                        sizes.outline_dev,
                        palette.moved_outline,
                        params.sf,
                        params.scope,
                        window,
                    );
                }
                if !mp.text_only
                    && let Some(shape) = params.masks.symbol_at(
                        mp.after.symbol,
                        mp.after.at,
                        mp.after.orient,
                        params.camera,
                        params.sf,
                    )
                {
                    paint_symbol_shape(
                        shape,
                        palette.ghost_ink,
                        params.use_lod_boxes(),
                        params.sf,
                        params.scope,
                        window,
                        cx,
                    );
                }
            }
            for &(before, after) in &ghost.modified_wires {
                if before != after
                    && wire_bounds(before).intersects(params.visible_padded)
                    && let Some(rect) = wire_rect_dev(
                        before,
                        params.camera,
                        params.sf,
                        sizes.wire_width_dev,
                        params.clip,
                    )
                {
                    paint_dashed_wire(
                        before,
                        rect,
                        palette.origin_dashed,
                        params.sf,
                        params.scope,
                        window,
                    );
                }
                if wire_bounds(after).intersects(params.visible_padded)
                    && let Some(rect) = wire_rect_dev(
                        after,
                        params.camera,
                        params.sf,
                        sizes.wire_width_dev,
                        params.clip,
                    )
                {
                    paint_quad_scoped(
                        window,
                        fill(rect.bounds(params.sf), palette.moved_wire),
                        params.scope,
                    );
                }
            }
            for (before, after) in &ghost.modified_labels {
                if before.at != after.at
                    && params.visible_padded.contains(before.at)
                    && let Some(rect) = label_rect_dev(
                        before.at,
                        LABEL_HALF_PX,
                        params.camera,
                        params.sf,
                        params.clip,
                    )
                {
                    paint_dashed_outline(
                        rect,
                        sizes.outline_dev,
                        palette.origin_dashed,
                        params.sf,
                        params.scope,
                        window,
                    );
                }
                if !params.visible_padded.contains(after.at) {
                    continue;
                }
                if let Some(rect) = label_rect_dev(
                    after.at,
                    LABEL_HALF_PX,
                    params.camera,
                    params.sf,
                    params.clip,
                ) {
                    paint_solid_outline(
                        rect,
                        sizes.outline_dev,
                        palette.moved_outline,
                        params.sf,
                        params.scope,
                        window,
                    );
                }
                let screen = params.camera.world_to_screen(after.at);
                paint_quad_scoped(
                    window,
                    fill(
                        centered_square(screen, sizes.label_dot_dev, params.sf),
                        palette.moved_outline,
                    ),
                    params.scope,
                );
            }

            // ---- Added & modified label text above K9 LOD ----
            if let Some(text_cache) = params.text_cache {
                let count = ghost.added_labels.len() + ghost.modified_labels.len();
                let labels = ghost
                    .added_labels
                    .iter()
                    .map(|l| (l, palette.ghost_ink))
                    .chain(
                        ghost
                            .modified_labels
                            .iter()
                            .map(|(_, after)| (after, palette.ghost_ink)),
                    );
                text_cache.borrow_mut().paint_agent_ghost_labels(
                    count,
                    labels,
                    crate::sheet::text::GhostLabelView {
                        camera: params.camera,
                        viewport: params.bounds,
                        scale_factor: params.sf,
                    },
                    window,
                    |work| run_gpui(params.scope, work),
                );
            }

            // ---- Removed ----
            for &body in &ghost.removed_parts {
                if !body.intersects(params.visible_padded) {
                    continue;
                }
                if let Some(rect) = padded_rect_dev(
                    body,
                    PART_FRAME_PAD_PX,
                    params.camera,
                    params.sf,
                    params.clip,
                ) {
                    paint_dashed_outline(
                        rect,
                        sizes.outline_dev,
                        palette.removed_fg,
                        params.sf,
                        params.scope,
                        window,
                    );
                    paint_strike_bar(
                        rect,
                        strike_dev,
                        palette.removed_strike,
                        params.sf,
                        params.scope,
                        window,
                    );
                }
            }
            for &wire in &ghost.removed_wires {
                if !wire_bounds(wire).intersects(params.visible_padded) {
                    continue;
                }
                if let Some(rect) = wire_rect_dev(
                    wire,
                    params.camera,
                    params.sf,
                    sizes.wire_width_dev,
                    params.clip,
                ) {
                    paint_dashed_wire(
                        wire,
                        rect,
                        palette.removed_fg,
                        params.sf,
                        params.scope,
                        window,
                    );
                }
            }
            for label in &ghost.removed_labels {
                if !params.visible_padded.contains(label.at) {
                    continue;
                }
                if let Some(rect) = label_rect_dev(
                    label.at,
                    LABEL_HALF_PX,
                    params.camera,
                    params.sf,
                    params.clip,
                ) {
                    paint_dashed_outline(
                        rect,
                        sizes.outline_dev,
                        palette.removed_fg,
                        params.sf,
                        params.scope,
                        window,
                    );
                    paint_strike_bar(
                        rect,
                        strike_dev,
                        palette.removed_strike,
                        params.sf,
                        params.scope,
                        window,
                    );
                }
            }
            paint_removed_junctions(&ghost.removed_junctions, palette.removed_fg, params, window);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        camera::Camera,
        overlay::{OverlayPaintScope, OverlayView},
        sheet::replace_alloc_counter,
    };
    use gpui::{
        AppContext, Bounds, Entity, Modifiers, TestAppContext, VisualTestContext, point, px, size,
    };
    use omnia_doc::{
        Change, Command, Doc, DocLineage, GRID_NM, ItemId, Label, NetDelta, Orient, Part, PartId,
        Pt, Wire,
    };
    use omnia_symbols::SymbolLibrary;
    use omnia_theme::{GRAPHITE, GRAY};
    use std::{cell::Cell, rc::Rc};

    const G: i32 = GRID_NM;

    fn pt(x: i32, y: i32) -> Pt {
        Pt { x: x * G, y: y * G }
    }

    struct AgentAllocScope {
        counting: Cell<bool>,
        omnia_allocs: Cell<usize>,
        omnia_calls: Cell<u32>,
    }

    impl AgentAllocScope {
        fn new() -> Self {
            Self {
                counting: Cell::new(false),
                omnia_allocs: Cell::new(0),
                omnia_calls: Cell::new(0),
            }
        }
    }

    impl OverlayPaintScope for AgentAllocScope {
        fn omnia(&self, work: &mut dyn FnMut()) {
            self.omnia_calls.set(self.omnia_calls.get() + 1);
            if !self.counting.get() {
                work();
                return;
            }
            let prev = replace_alloc_counter(Some(0));
            work();
            let used = replace_alloc_counter(prev).unwrap_or(0);
            self.omnia_allocs.set(self.omnia_allocs.get() + used);
        }

        fn gpui(&self, work: &mut dyn FnMut()) {
            if !self.counting.get() {
                work();
                return;
            }
            let paused = replace_alloc_counter(None);
            work();
            replace_alloc_counter(paused);
        }
    }

    fn place_part(doc: &mut Doc, sym_name: &str, at: Pt, des: &str) -> PartId {
        let lib = SymbolLibrary::builtin();
        let sym = lib.by_name(sym_name).unwrap();
        let def = lib.get(sym);
        doc.apply(Command::PlacePart {
            part: Part {
                symbol: sym,
                at,
                orient: Orient::IDENTITY,
                designator: des.into(),
                value: "10k".into(),
            },
            local_pins: def.pins.iter().map(|p| p.at).collect(),
            local_bounds: def.bounds,
            def: omnia_doc::PlaceDef::Unmodelled,
            params: omnia_doc::Params::new(),
        })
        .unwrap()
        .added
        .into_iter()
        .find_map(|id| match id {
            ItemId::Part(p) => Some(p),
            _ => None,
        })
        .unwrap()
    }

    fn sample_doc() -> Doc {
        let mut doc = Doc::new();
        let _r1 = place_part(&mut doc, "Resistor-IEEE-Standard", pt(-6, 0), "R1");
        let _c1 = place_part(&mut doc, "Capacitor-IEEE-NonPolarized", pt(6, 0), "C1");
        doc.apply(Command::AddWires(vec![
            Wire {
                a: pt(-4, 0),
                b: pt(0, 0),
            },
            Wire {
                a: pt(0, 0),
                b: pt(4, 0),
            },
            Wire {
                a: pt(0, 0),
                b: pt(0, 4),
            },
        ]))
        .unwrap();
        doc.apply(Command::AddLabel(Label {
            at: pt(0, -2),
            text: "NET_A".into(),
        }))
        .unwrap();
        doc
    }

    fn rich_ghost(base_revision: u64, base_lineage: DocLineage) -> AgentPreviewGhost {
        let lib = SymbolLibrary::builtin();
        let res = lib.by_name("Resistor-IEEE-Standard").unwrap();
        let cap = lib.by_name("Capacitor-IEEE-NonPolarized").unwrap();
        let res_def = lib.get(res);
        let cap_def = lib.get(cap);
        let res_body = |at: Pt| res_def.bounds.translate(at).unwrap();
        let cap_body = |at: Pt| cap_def.bounds.translate(at).unwrap();

        AgentPreviewGhost {
            base_revision,
            base_lineage,
            added_parts: vec![AgentGhostPart {
                symbol: res,
                at: pt(2, -6),
                orient: Orient::IDENTITY,
                body: res_body(pt(2, -6)),
            }],
            moved_parts: vec![
                AgentGhostMovedPart {
                    before_body: res_body(pt(-6, 0)),
                    after: AgentGhostPart {
                        symbol: res,
                        at: pt(-6, 4),
                        orient: Orient::IDENTITY,
                        body: res_body(pt(-6, 4)),
                    },
                    text_only: false,
                },
                AgentGhostMovedPart {
                    before_body: cap_body(pt(6, 0)),
                    after: AgentGhostPart {
                        symbol: cap,
                        at: pt(6, 0),
                        orient: Orient::IDENTITY,
                        body: cap_body(pt(6, 0)),
                    },
                    text_only: true,
                },
            ],
            removed_parts: vec![res_body(pt(-12, -4))],
            added_wires: vec![Wire {
                a: pt(0, -6),
                b: pt(6, -6),
            }],
            modified_wires: vec![(
                Wire {
                    a: pt(-4, 0),
                    b: pt(0, 0),
                },
                Wire {
                    a: pt(-4, 4),
                    b: pt(0, 4),
                },
            )],
            removed_wires: vec![Wire {
                a: pt(0, 0),
                b: pt(0, 4),
            }],
            added_labels: vec![Label {
                at: pt(3, -6),
                text: "CLK\nBUF".into(),
            }],
            modified_labels: vec![(
                Label {
                    at: pt(0, -2),
                    text: "NET_A".into(),
                },
                Label {
                    at: pt(2, -2),
                    text: "NET_B".into(),
                },
            )],
            removed_labels: vec![Label {
                at: pt(-8, -4),
                text: "OLD_NET".into(),
            }],
            added_junctions: vec![pt(3, -6)],
            removed_junctions: vec![pt(0, 0)],
            dirty: Some(Rect::from_points(pt(-14, -8), pt(10, 8)).unwrap()),
        }
    }

    fn open_agent_overlay(
        cx: &mut TestAppContext,
        scope: Option<Rc<dyn OverlayPaintScope>>,
    ) -> (
        Entity<Doc>,
        Entity<OverlayView>,
        Rc<Cell<u32>>,
        &mut VisualTestContext,
    ) {
        let doc = cx.new(|_| sample_doc());
        let doc_clone = doc.clone();
        let viewport = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0)));
        let (overlay, cx) = cx.add_window_view(move |window, cx| {
            let mut view = OverlayView::new(
                doc_clone,
                Camera::new(Pt::ZERO, 1.0, viewport),
                &GRAPHITE,
                cx,
            );
            if let Some(scope) = scope {
                view = view.with_paint_scope(scope);
            }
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
        (doc, overlay, sheet_notifies, cx)
    }

    /// `INV11`: mounting, updating, theming, and clearing `AgentPreviewGhost` paints only
    /// `OverlayView`, never notifies `SheetView`, never repaints `SheetView`, and never mutates
    /// `CachedSheet::hidden`.
    #[gpui::test]
    fn inv11_agent_ghost_never_repaints_sheet_or_mutates_hidden(cx: &mut TestAppContext) {
        let (doc, overlay, sheet_notifies, cx) = open_agent_overlay(cx, None);

        let initial_sheet_paints = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        let initial_sheet_renders = cx.update(|_, cx| overlay.read(cx).sheet_render_count(cx));
        let initial_overlay_paints = cx.update(|_, cx| overlay.read(cx).overlay_paint_count());
        assert_eq!(initial_sheet_paints, 1);
        assert_eq!(initial_sheet_renders, 1);
        assert!(cx.update(|_, cx| {
            overlay
                .read(cx)
                .sheet_entity()
                .read(cx)
                .hidden_items()
                .is_empty()
        }));

        let (rev, lineage) = doc.read_with(cx, |d, _| (d.revision(), d.lineage()));
        let mut ghost = rich_ghost(rev, lineage);
        overlay.update(cx, |o, cx| {
            o.set_agent_ghost(Some(ghost.clone()), cx);
        });
        cx.run_until_parked();

        assert!(cx.update(|_, cx| overlay.read(cx).overlay_paint_count()) > initial_overlay_paints);
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            initial_sheet_paints,
            "INV11: mounting agent ghost must not repaint SheetView"
        );
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_render_count(cx)),
            initial_sheet_renders
        );
        assert_eq!(sheet_notifies.get(), 0);
        assert!(cx.update(|_, cx| {
            overlay
                .read(cx)
                .sheet_entity()
                .read(cx)
                .hidden_items()
                .is_empty()
        }));

        // Modify ghost and clear it: still zero SheetView paints or hidden items.
        let overlay_paints_before_update =
            cx.update(|_, cx| overlay.read(cx).overlay_paint_count());
        ghost.added_wires.push(Wire {
            a: pt(0, 6),
            b: pt(4, 6),
        });
        overlay.update(cx, |o, cx| {
            o.set_agent_ghost(Some(ghost), cx);
        });
        cx.run_until_parked();
        assert!(
            cx.update(|_, cx| overlay.read(cx).overlay_paint_count())
                > overlay_paints_before_update
        );

        let overlay_paints_before_clear = cx.update(|_, cx| overlay.read(cx).overlay_paint_count());
        overlay.update(cx, |o, cx| {
            o.set_agent_ghost(None, cx);
        });
        cx.run_until_parked();
        assert!(
            cx.update(|_, cx| overlay.read(cx).overlay_paint_count()) > overlay_paints_before_clear
        );
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            initial_sheet_paints,
            "INV11: updating and clearing agent ghost must not repaint SheetView"
        );
        assert_eq!(sheet_notifies.get(), 0);
        assert!(cx.update(|_, cx| {
            overlay
                .read(cx)
                .sheet_entity()
                .read(cx)
                .hidden_items()
                .is_empty()
        }));
    }

    /// `B10`: warm `AgentPreviewGhost` painting across added/moved/removed parts, wires,
    /// multi-line net labels, and K6 junctions at normal and far zoom makes zero Omnia heap
    /// allocations across `GRAPHITE` and `GRAY`.
    #[gpui::test]
    fn b10_warm_agent_ghost_paint_makes_zero_omnia_allocations(cx: &mut TestAppContext) {
        let scope = Rc::new(AgentAllocScope::new());
        let (doc, overlay, _, cx) = open_agent_overlay(cx, Some(scope.clone()));
        let viewport = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0)));
        let (rev, lineage) = doc.read_with(cx, |d, _| (d.revision(), d.lineage()));
        let ghost = rich_ghost(rev, lineage);

        // Warm normal zoom (1.0: sprites + text cache + K6 junctions) across both themes so label
        // shaping and line cache entries are populated.
        overlay.update(cx, |o, cx| {
            o.set_agent_ghost(Some(ghost.clone()), cx);
        });
        cx.run_until_parked();

        scope.omnia_allocs.set(0);
        scope.omnia_calls.set(0);
        scope.counting.set(true);
        for (dx, theme) in [(1, &GRAY), (2, &GRAPHITE), (0, &GRAY)] {
            overlay.update(cx, |o, cx| {
                o.set_theme(theme, cx);
                o.set_camera(Camera::new(pt(dx, 0), 1.0, viewport), cx);
            });
            // Also move pointer across empty space to exercise overlay repaint with active ghost.
            let pos = point(px(120.0 + f32::from(dx as i16) * 10.0), px(90.0));
            cx.simulate_mouse_move(pos, None, Modifiers::none());
            cx.run_until_parked();
        }
        scope.counting.set(false);
        assert!(scope.omnia_calls.get() >= 3);
        assert_eq!(
            scope.omnia_allocs.get(),
            0,
            "B10: warm normal-zoom agent ghost paint must make 0 Omnia allocations"
        );

        // Warm far-zoom LOD path (0.05: blocks + square junction dots, labels culled).
        overlay.update(cx, |o, cx| {
            o.set_camera(Camera::new(Pt::ZERO, 0.05, viewport), cx);
        });
        cx.run_until_parked();

        scope.omnia_allocs.set(0);
        scope.omnia_calls.set(0);
        scope.counting.set(true);
        for (dx, theme) in [(1, &GRAPHITE), (2, &GRAY), (0, &GRAPHITE)] {
            overlay.update(cx, |o, cx| {
                o.set_theme(theme, cx);
                o.set_camera(Camera::new(pt(dx, 0), 0.05, viewport), cx);
            });
            cx.run_until_parked();
        }
        scope.counting.set(false);
        assert!(scope.omnia_calls.get() >= 3);
        assert_eq!(
            scope.omnia_allocs.get(),
            0,
            "B10: warm far-zoom agent ghost paint must make 0 Omnia allocations"
        );
    }

    /// Stale ghosts clear automatically whenever `on_doc_change` sees a revision or lineage mismatch
    /// or `set_document` swaps documents, while matching snapshots stay mounted.
    #[gpui::test]
    fn stale_ghost_clears_on_doc_change_mismatch_and_set_document(cx: &mut TestAppContext) {
        let (doc, overlay, _, cx) = open_agent_overlay(cx, None);
        let (rev, lineage) = doc.read_with(cx, |d, _| (d.revision(), d.lineage()));
        let ghost = rich_ghost(rev, lineage);

        overlay.update(cx, |o, cx| {
            o.set_agent_ghost(Some(ghost.clone()), cx);
            // Same revision + lineage keeps ghost intact.
            let noop_change = Change {
                lineage,
                revision: rev,
                dirty: None,
                added: Vec::new(),
                removed: Vec::new(),
                modified: Vec::new(),
                edited_parts: Vec::new(),
                modified_wires: Vec::new(),
                modified_labels: Vec::new(),
                nets_changed: false,
                net_delta: NetDelta::default(),
                ext_changed: false,
            };
            o.on_doc_change(&noop_change, cx);
            assert!(o.agent_ghost().is_some());
        });

        // Apply a doc mutation (bumps revision) and notify on_doc_change -> clears ghost.
        let change = doc.update(cx, |d, _| {
            d.apply(Command::AddLabel(Label {
                at: pt(10, 10),
                text: "STALE_TRIGGER".into(),
            }))
            .unwrap()
        });
        overlay.update(cx, |o, cx| {
            o.on_doc_change(&change, cx);
            assert!(
                o.agent_ghost().is_none(),
                "revision mismatch in on_doc_change must clear stale agent ghost"
            );
        });

        // Lineage mismatch with matching revision -> also clears ghost.
        let (rev2, lineage2) = doc.read_with(cx, |d, _| (d.revision(), d.lineage()));
        let different_lineage = Doc::new().lineage();
        assert_ne!(different_lineage, lineage2);
        let mismatched = rich_ghost(rev2, different_lineage);
        overlay.update(cx, |o, cx| {
            o.set_agent_ghost(Some(mismatched), cx);
            o.on_doc_change(&change, cx);
            assert!(
                o.agent_ghost().is_none(),
                "lineage mismatch in on_doc_change must clear stale agent ghost"
            );
        });

        // Matching ghost clears on set_document.
        let matching = rich_ghost(rev2, lineage2);
        let other_doc = cx.new(|_| Doc::new());
        overlay.update(cx, |o, cx| {
            o.set_agent_ghost(Some(matching), cx);
            assert!(o.agent_ghost().is_some());
            o.set_document(other_doc, cx);
            assert!(
                o.agent_ghost().is_none(),
                "set_document must clear agent ghost"
            );
        });
    }
}
