//! T6.2: interactive wire tool state, K14/WD5 snapping, and WD6 first-corner routing.
//!
//! Pure state and geometry helpers for [`crate::tool::Tool::Wire`]:
//! - Snap radius is [`SNAP_RADIUS_PX`] (10 logical px, K14, WK4), converted to world nanometres
//!   from the live [`Camera`] scale at each event so snapping stays invariant in screen pixels
//!   across zooms (`TC-snap-09`).
//! - Snapping delegates to [`omnia_doc::snap`] with [`GRID_NM`] (WK1, WD5), marking `Pin`,
//!   `WireEnd`, `Junction`, `WireBody` and `Grid` targets before any click.
//! - First-corner selection follows WD6: when the snapped cursor first leaves `start`, the first
//!   leg prefers the pin face normal at a terminal (W5.3). Otherwise it is vertical
//!   if `|dy| > |dx|`, else horizontal (ties go horizontal, M10). The choice stays
//!   until Space flips it or the segment is committed; each new segment chooses again.
//! - W5.2 (PR 331 item 2): the WD6 choice is a preference. Preview and click share one validity
//!   check ([`omnia_doc::route::check_new_wires_in`], the same test `Command::DrawWires` repeats).
//!   The preferred L is shown whenever it is valid; only when it is blocked is the other L tried,
//!   and the preference is kept for later motion. A blocked straight path or two blocked bends
//!   leave the anchor in place and report the [`Blocker`] so the overlay can show the obstruction.
//! - Committing a click emits one [`Command::DrawWires`] carrying exactly the previewed 1- or
//!   2-segment L-route from [`omnia_doc::l_route`] (T6.1, INV2, INV5). Clicking a `Grid` target continues the wire from
//!   its end; clicking a pin or wire target (`Pin`, `WireEnd`, `Junction`, `WireBody`) ends the
//!   wire while staying in `Tool::Wire`. Shift-click keeps a connected pin as the next anchor.

use crate::{
    camera::Camera,
    tool::{Commit, DocStamp},
};
use omnia_doc::{
    Command, Doc, GRID_NM, ItemId, Pt, Rect, SHEET_LIMIT_NM, Snap, Wire, l_route,
    route::{Axis, Blocker, check_new_wires_in},
    snap,
};

/// K14 / WK4: screen-space snap radius in logical pixels.
pub const SNAP_RADIUS_PX: f64 = 10.0;

/// Converts [`SNAP_RADIUS_PX`] (K14, WK4) into an inclusive nanometre snap radius at `camera`'s
/// current scale (matching `hit_tolerance_nm`'s ceiling rounding while staying exact at rational
/// zoom steps such as 25%, 100%, and 800%).
pub fn snap_radius_nm(camera: &Camera) -> i32 {
    let zoom = camera.zoom();
    debug_assert!(zoom.is_finite() && zoom > 0.0);
    // K3: 20 logical px per GRID_NM at 100% zoom, so 10 px / scale == (10 * GRID_NM) / (20 * zoom).
    ((SNAP_RADIUS_PX * f64::from(GRID_NM)) / (20.0 * zoom))
        .ceil()
        .clamp(0.0, f64::from(i32::MAX)) as i32
}

/// Clamps `p` inside K1 sheet limits (`±SHEET_LIMIT_NM`) so [`omnia_doc::snap`] never panics on
/// synthetic out-of-range coordinates.
#[inline]
fn clamp_in_bounds(p: Pt) -> Pt {
    Pt {
        x: p.x.clamp(-SHEET_LIMIT_NM, SHEET_LIMIT_NM),
        y: p.y.clamp(-SHEET_LIMIT_NM, SHEET_LIMIT_NM),
    }
}

/// Flips a WD6 first-leg [`Axis`].
#[inline]
fn flip_axis(axis: Axis) -> Axis {
    match axis {
        Axis::Horizontal => Axis::Vertical,
        Axis::Vertical => Axis::Horizontal,
    }
}

/// Returns whether leaving `start` along `axis` toward `to` shares a non-zero stretch with any
/// existing wire in `doc` passing through `start`. Allocates nothing once `scratch` has capacity.
fn first_leg_overlaps_existing_wire(
    doc: &Doc,
    start: Pt,
    to: Pt,
    axis: Axis,
    scratch: &mut Vec<ItemId>,
) -> bool {
    let (leg_lo, leg_hi, horizontal) = match axis {
        Axis::Horizontal => {
            if start.x == to.x {
                return false;
            }
            (start.x.min(to.x), start.x.max(to.x), true)
        }
        Axis::Vertical => {
            if start.y == to.y {
                return false;
            }
            (start.y.min(to.y), start.y.max(to.y), false)
        }
    };
    doc.query(
        omnia_doc::Rect {
            min: start,
            max: start,
        },
        scratch,
    );
    for &item in scratch.iter() {
        let ItemId::Wire(wire_id) = item else {
            continue;
        };
        let Some(w) = doc.wire(wire_id) else {
            continue;
        };
        if horizontal {
            if w.a.y == w.b.y && w.a.y == start.y {
                let w_lo = w.a.x.min(w.b.x);
                let w_hi = w.a.x.max(w.b.x);
                if leg_lo.max(w_lo) < leg_hi.min(w_hi) {
                    return true;
                }
            }
        } else if w.a.x == w.b.x && w.a.x == start.x {
            let w_lo = w.a.y.min(w.b.y);
            let w_hi = w.a.y.max(w.b.y);
            if leg_lo.max(w_lo) < leg_hi.min(w_hi) {
                return true;
            }
        }
    }
    false
}

/// WD6 / M10: chooses the first leg of an L-route when the snapped cursor first leaves `start`.
///
/// Returns `None` when `to == start`, [`Axis::Vertical`] when `|dy| > |dx|`, and
/// [`Axis::Horizontal`] otherwise (including diagonal ties `|dx| == |dy|`).
pub fn choose_first_leg(start: Pt, to: Pt) -> Option<Axis> {
    if start == to {
        return None;
    }
    let dx = (i64::from(to.x) - i64::from(start.x)).abs();
    let dy = (i64::from(to.y) - i64::from(start.y)).abs();
    if dy > dx {
        Some(Axis::Vertical)
    } else {
        Some(Axis::Horizontal)
    }
}

/// W5.3: use the nearest unambiguous face of the transformed symbol. Ignore
/// centred axes (including zero-width bounds). WD5 breaks coincident pin ties.
/// Snaps with radius 0, so it only applies when `start` is exactly on a pin.
fn terminal_axis(doc: &Doc, start: Pt, scratch: &mut Vec<ItemId>) -> Option<Axis> {
    let Snap::Pin { part, .. } = snap(doc, start, GRID_NM, 0, scratch) else {
        return None;
    };
    let body = doc.part_body(part)?;
    let distance = |p: i32, lo: i32, hi: i32| {
        let a = p.abs_diff(lo);
        let b = p.abs_diff(hi);
        if a == b { u32::MAX } else { a.min(b) }
    };
    let x = distance(start.x, body.min.x, body.max.x);
    let y = distance(start.y, body.min.y, body.max.y);
    match x.cmp(&y) {
        std::cmp::Ordering::Less => Some(Axis::Horizontal),
        std::cmp::Ordering::Greater => Some(Axis::Vertical),
        std::cmp::Ordering::Equal => None,
    }
}

/// Doc-aware WD6 first-leg selection: avoids locking onto an axis that doubles back along an
/// existing wire passing through `start` (e.g. when `WireBody` snapping projects slight off-wire
/// motion back onto the starting wire, or on a diagonal step leaving a branch point).
fn choose_first_leg_in_doc(
    doc: Option<&Doc>,
    start: Pt,
    to: Pt,
    scratch: &mut Vec<ItemId>,
) -> Option<Axis> {
    let default = choose_first_leg(start, to)?;
    let Some(doc) = doc else {
        return Some(default);
    };
    let h_overlaps = first_leg_overlaps_existing_wire(doc, start, to, Axis::Horizontal, scratch);
    let v_overlaps = first_leg_overlaps_existing_wire(doc, start, to, Axis::Vertical, scratch);
    // A straight preview has no visible elbow. Keep the pin preference for
    // the first off-axis move, unless we are tracking an existing wire.
    if (start.x == to.x && v_overlaps) || (start.y == to.y && h_overlaps) {
        return None;
    }
    match (h_overlaps, v_overlaps) {
        (true, false) => Some(Axis::Vertical),
        (false, true) => Some(Axis::Horizontal),
        _ => terminal_axis(doc, start, scratch).or(Some(default)),
    }
}

/// Checks one candidate L-route exactly as `Command::DrawWires` will at commit (W5.2). Allocates
/// nothing once `scratch` has capacity.
fn check_route(
    doc: &Doc,
    start: Pt,
    end: Pt,
    axis: Axis,
    scratch: &mut Vec<ItemId>,
) -> Result<(), Blocker> {
    let route = l_route(start, end, axis == Axis::Vertical);
    let mut buf = [Wire { a: start, b: start }; 2];
    let mut n = 0;
    for wire in route.into_iter().flatten() {
        buf[n] = wire;
        n += 1;
    }
    if n == 0 {
        return Ok(());
    }
    check_new_wires_in(doc, &buf[..n], [start, end], scratch)
}

/// W5.2: resolves the bend actually shown and committed for `preferred`.
///
/// Returns the preferred axis when its route is valid, else the other L when that one is valid,
/// else the preferred axis with the preferred route's [`Blocker`]. A straight path has one route,
/// so it never switches. Deterministic: the preference wins every both-clear tie.
fn resolve_bend(
    doc: &Doc,
    start: Pt,
    end: Pt,
    preferred: Axis,
    scratch: &mut Vec<ItemId>,
) -> (Axis, Option<Blocker>) {
    let Err(blocker) = check_route(doc, start, end, preferred, scratch) else {
        return (preferred, None);
    };
    if start.x == end.x || start.y == end.y {
        return (preferred, Some(blocker));
    }
    let other = flip_axis(preferred);
    match check_route(doc, start, end, other, scratch) {
        Ok(()) => (other, None),
        Err(_) => (preferred, Some(blocker)),
    }
}

/// Whether clicking `target` terminates the current wire chain (T6.2: a click on a pin or wire
/// ends the wire; a click on empty grid continues from its end).
#[inline]
pub fn is_terminating_snap(target: Snap) -> bool {
    matches!(
        target,
        Snap::Pin { .. } | Snap::WireEnd { .. } | Snap::Junction { .. } | Snap::WireBody { .. }
    )
}

/// `Tool::Wire` state: active chain origin, live WD5 snap target, and WD6 first-leg choice (T6.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WireGesture {
    /// Start point of the segment currently being drawn, once the first click has been made.
    pub start: Option<Pt>,
    /// Current snapped world point under the cursor (or raw world point when doc-less).
    pub cursor: Option<Pt>,
    /// Live WD5 snap target under the cursor, marked in `stage/snap` before clicking.
    pub snap: Option<Snap>,
    /// WD6 first-leg axis, locked when the snapped cursor first leaves `start`, flipped by Space,
    /// and cleared on commit or cancel. W5.2: this is the *preference*; it never changes because
    /// the route is blocked.
    pub first_leg: Option<Axis>,
    /// W5.2: the first leg actually previewed and committed after validation, or `None` when no
    /// document check has run (doc-less previews fall back to `first_leg`).
    pub bend: Option<Axis>,
    /// W5.2: why the shown route is refused (straight path blocked, or both bends blocked). The
    /// anchor stays; a click commits nothing.
    pub blocker: Option<Blocker>,
    /// Standalone global label anchor snapped under the cursor (terminates the wire like a pin).
    pub snapped_global_label: Option<Pt>,
}

/// Finds the nearest standalone global label anchor within `snap_radius` of `raw_at`, breaking
/// ties by distance then lowest `LabelId`. Allocates nothing once `scratch` has capacity (`B10`).
fn find_global_label_anchor(
    doc: &Doc,
    raw_at: Pt,
    snap_radius: i32,
    scratch: &mut Vec<ItemId>,
) -> Option<Pt> {
    if !doc.has_global_labels() {
        return None;
    }
    let at = clamp_in_bounds(raw_at);
    let r = i64::from(snap_radius.max(0));
    let limit = i64::from(SHEET_LIMIT_NM);
    let coord = |v: i32, delta: i64| (i64::from(v) + delta).clamp(-limit, limit) as i32;
    let area = Rect {
        min: Pt {
            x: coord(at.x, -r),
            y: coord(at.y, -r),
        },
        max: Pt {
            x: coord(at.x, r),
            y: coord(at.y, r),
        },
    };
    let max_dist_sq = r * r;
    doc.query(area, scratch);
    scratch
        .iter()
        .filter_map(|&item| {
            let ItemId::Label(id) = item else {
                return None;
            };
            if !doc
                .label_kind(id)
                .is_some_and(omnia_doc::LabelKind::is_global)
            {
                return None;
            }
            let pos = doc.label(id)?.at;
            let dist_sq = at.distance_sq(pos);
            (dist_sq <= max_dist_sq).then_some((dist_sq, id.0, pos))
        })
        .min_by_key(|&(d, id, _)| (d, id))
        .map(|(_, _, pos)| pos)
}

impl WireGesture {
    /// Constructs a wire-tool preview directly for golden rendering or programmatic inspection.
    ///
    /// When `start` is `Some(s)` and `first_leg` is `None`, derives the WD6 first leg from
    /// `choose_first_leg(s, snap.at())`. That is the document-free M10 rule: it ignores the
    /// W5.3 terminal preference, so pass `first_leg` explicitly to preview a pin start.
    pub fn for_preview(start: Option<Pt>, snap: Snap, first_leg: Option<Axis>) -> Self {
        let end = snap.at();
        let first_leg = match (start, first_leg) {
            (Some(_), Some(axis)) => Some(axis),
            (Some(s), None) => choose_first_leg(s, end),
            (None, _) => None,
        };
        Self {
            start,
            cursor: Some(end),
            snap: Some(snap),
            first_leg,
            bend: None,
            blocker: None,
            snapped_global_label: None,
        }
    }

    /// W5.2: re-resolves [`Self::bend`] and [`Self::blocker`] against `doc` from the current
    /// preference. Allocates nothing once `scratch` has capacity (B10).
    fn resolve(&mut self, doc: Option<&Doc>, scratch: &mut Vec<ItemId>) {
        self.bend = None;
        self.blocker = None;
        let (Some(doc), Some(start), Some(end)) = (doc, self.start, self.target_point()) else {
            return;
        };
        if start == end {
            return;
        }
        let preferred = self.first_leg.unwrap_or(Axis::Horizontal);
        let (bend, blocker) = resolve_bend(doc, start, end, preferred, scratch);
        self.bend = Some(bend);
        self.blocker = blocker;
    }

    /// W5.2: the refused route and its [`Blocker`], for the overlay's obstruction preview.
    pub fn blocked_route(&self) -> Option<([Wire; 2], usize, Blocker)> {
        let blocker = self.blocker?;
        let start = self.start?;
        let mut buf = [Wire { a: start, b: start }; 2];
        let mut n = 0;
        for wire in self.preview_wires().into_iter().flatten() {
            buf[n] = wire;
            n += 1;
        }
        Some((buf, n, blocker))
    }

    /// Current snapped target point, falling back to `cursor` when no `Snap` is recorded.
    #[inline]
    pub fn target_point(&self) -> Option<Pt> {
        self.snap.map(Snap::at).or(self.cursor)
    }

    /// L-route preview segments from `start` to the current snapped target (T6.1, WD6).
    ///
    /// Returns `[None, None]` when `start` is unset or equals the target point. Allocates nothing.
    pub fn preview_wires(&self) -> [Option<Wire>; 2] {
        let (Some(start), Some(end)) = (self.start, self.target_point()) else {
            return [None, None];
        };
        let flip = matches!(self.bend.or(self.first_leg), Some(Axis::Vertical));
        l_route(start, end, flip)
    }

    /// Updates cursor and WD5 snap target on pointer motion, locking the WD6 first leg the first
    /// time the snapped cursor leaves `start`. Allocates nothing once `scratch` has capacity (B10).
    ///
    /// Returns whether visible preview state changed.
    pub fn update_cursor(
        &mut self,
        doc: Option<&Doc>,
        raw_at: Pt,
        snap_radius: i32,
        scratch: &mut Vec<ItemId>,
    ) -> bool {
        let prev = *self;
        let (next_snap, next_pt, snapped_global) = match doc {
            Some(doc) => {
                let s = snap(
                    doc,
                    clamp_in_bounds(raw_at),
                    GRID_NM,
                    snap_radius.max(0),
                    scratch,
                );
                if matches!(s, Snap::Grid(_))
                    && let Some(g_at) = find_global_label_anchor(doc, raw_at, snap_radius, scratch)
                {
                    (Some(Snap::Grid(g_at)), g_at, Some(g_at))
                } else {
                    (Some(s), s.at(), None)
                }
            }
            None => (None, raw_at, None),
        };
        self.snap = next_snap;
        self.cursor = Some(next_pt);
        self.snapped_global_label = snapped_global;
        if let Some(start) = self.start
            && self.first_leg.is_none()
        {
            self.first_leg = choose_first_leg_in_doc(doc, start, next_pt, scratch);
        }
        self.resolve(doc, scratch);
        *self != prev
    }

    /// Space (T6.2, WD6): flips the first-leg preference of the active L-preview.
    ///
    /// W5.2: the flipped preference is validated against `doc` like any other, so Space never
    /// bypasses the check; a blocked preference shows the other L while it stays clear.
    ///
    /// Returns `true` if a live wire start was active and the preference changed.
    pub fn flip_corner(&mut self, doc: Option<&Doc>, scratch: &mut Vec<ItemId>) -> bool {
        let Some(start) = self.start else {
            return false;
        };
        if let Some(axis) = self.first_leg {
            self.first_leg = Some(flip_axis(axis));
        } else if let Some(end) = self.target_point()
            && let Some(chosen) = choose_first_leg_in_doc(doc, start, end, scratch)
                .or_else(|| choose_first_leg(start, end))
        {
            self.first_leg = Some(flip_axis(chosen));
        } else {
            return false;
        }
        self.resolve(doc, scratch);
        true
    }

    /// Esc (first press while wiring): drops the active wire start and first-leg choice while
    /// keeping the tool active and the cursor snap target intact (INV5).
    pub fn drop_start(&mut self) -> bool {
        if self.start.take().is_some() {
            self.first_leg = None;
            self.bend = None;
            self.blocker = None;
            true
        } else {
            false
        }
    }

    /// Left click in `Tool::Wire`:
    /// - When `start` is `None`, anchors `start` at the WD5 snap target (no edit, INV5).
    /// - When `start` is `Some(s)`, emits one `Command::DrawWires` for `l_route(s, target, flip)`
    ///   (when `target != s`). Clicking a `Grid` target continues the wire from `target` with a
    ///   fresh WD6 first-leg choice; clicking a pin or wire target (`Pin`, `WireEnd`, `Junction`,
    ///   `WireBody`) ends the wire (`start = None`) while remaining in `Tool::Wire`.
    pub fn click(
        &mut self,
        doc: &Doc,
        doc_key: u64,
        raw_at: Pt,
        snap_radius: i32,
        scratch: &mut Vec<ItemId>,
    ) -> (Option<Commit>, bool) {
        let prev = *self;
        let raw_snap = snap(
            doc,
            clamp_in_bounds(raw_at),
            GRID_NM,
            snap_radius.max(0),
            scratch,
        );
        let (target, snapped_global) = if matches!(raw_snap, Snap::Grid(_))
            && let Some(g_at) = find_global_label_anchor(doc, raw_at, snap_radius, scratch)
        {
            (Snap::Grid(g_at), Some(g_at))
        } else {
            (raw_snap, None)
        };
        let target_pt = target.at();
        self.snap = Some(target);
        self.cursor = Some(target_pt);
        self.snapped_global_label = snapped_global;

        let Some(start) = self.start else {
            self.start = Some(target_pt);
            self.first_leg = None;
            self.bend = None;
            self.blocker = None;
            return (None, *self != prev);
        };

        if self.first_leg.is_none() {
            self.first_leg = choose_first_leg_in_doc(Some(doc), start, target_pt, scratch);
        }
        // W5.1/W5.2: resolve against the document the click sees, so an edit between preview
        // and click is honoured, and refuse before advancing the chain. Doc::apply repeats the
        // check against the document that actually receives this command.
        self.resolve(Some(doc), scratch);
        if self.blocker.is_some() {
            return (None, *self != prev);
        }

        let mut wires = Vec::new();
        for wire in self.preview_wires().into_iter().flatten() {
            wires.push(wire);
        }
        let commit = (!wires.is_empty()).then(|| Commit {
            command: Command::DrawWires(wires),
            base: DocStamp {
                key: doc_key,
                revision: doc.revision(),
            },
        });

        if is_terminating_snap(target) || snapped_global.is_some() {
            self.start = None;
            self.first_leg = None;
            self.bend = None;
        } else if target_pt != start {
            self.start = Some(target_pt);
            self.first_leg = None;
            self.bend = None;
        }

        let changed = *self != prev || commit.is_some();
        (commit, changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Bounds, point, px, size};
    use omnia_doc::{Orient, PIN_LATTICE_NM, Part, PartId, Rect, SymbolId, WireId};

    const G: i32 = GRID_NM;

    fn pt(x: i32, y: i32) -> Pt {
        Pt { x: x * G, y: y * G }
    }

    fn viewport() -> Bounds<gpui::Pixels> {
        Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0)))
    }

    #[test]
    fn w51_retracing_the_current_chain_preserves_anchor_nets_and_history() {
        let mut doc = Doc::new();
        let mut gesture = WireGesture::default();
        let mut scratch = Vec::new();
        let start = pt(0, 0);
        let end = pt(4, 0);
        assert!(gesture.click(&doc, 1, start, 0, &mut scratch).0.is_none());
        let first = gesture.click(&doc, 1, end, 0, &mut scratch).0.unwrap();
        doc.apply(first.command).unwrap();
        let net = doc.net_at(start).unwrap();
        let rev = doc.revision();
        for target in [pt(2, 0), start, pt(-2, 0)] {
            assert!(gesture.click(&doc, 1, target, 0, &mut scratch).0.is_none());
            assert_eq!(gesture.start, Some(end));
            assert_eq!(doc.revision(), rev);
            assert_eq!(doc.net_at(end), Some(net));
            assert_eq!(doc.wires().count(), 1);
        }
        doc.undo().unwrap();
        assert!(!doc.can_undo());
        assert_eq!(doc.wires().count(), 0);
        doc.redo().unwrap();
        assert_eq!(doc.net_at(start), doc.net_at(end));

        // The check must run again even if a clear click already produced a command.
        let click = gesture.click(&doc, 1, pt(4, 4), 0, &mut scratch).0.unwrap();
        doc.apply(Command::AddWires(vec![Wire {
            a: end,
            b: pt(4, 2),
        }]))
        .unwrap();
        let before = doc.fork();
        assert!(doc.apply(click.command).is_err());
        assert!(doc.content_eq(&before));
    }

    /// W5.2 fixture: one part whose body spans grid `(x0, y0)..(x1, y1)` per entry, no pins.
    fn bodies(rects: &[(i32, i32, i32, i32)]) -> Doc {
        bodies_and_wires(rects, &[])
    }

    /// W5.2 fixture: [`bodies`] plus grid-unit wires `(ax, ay, bx, by)`.
    fn bodies_and_wires(rects: &[(i32, i32, i32, i32)], wires: &[(i32, i32, i32, i32)]) -> Doc {
        Doc::from_items(
            rects.iter().enumerate().map(|(i, &(x0, y0, x1, y1))| {
                (
                    Part {
                        symbol: SymbolId(0),
                        at: Pt::ZERO,
                        orient: Orient::IDENTITY,
                        designator: format!("R{i}").into(),
                        value: "1k".into(),
                    },
                    vec![],
                    Rect::from_points(pt(x0, y0), pt(x1, y1)).unwrap(),
                )
            }),
            wires.iter().map(|&(ax, ay, bx, by)| Wire {
                a: pt(ax, ay),
                b: pt(bx, by),
            }),
            [],
        )
        .unwrap()
    }

    fn l(a: Pt, corner: Pt, b: Pt) -> Command {
        Command::DrawWires(vec![Wire { a, b: corner }, Wire { a: corner, b }])
    }

    /// PR 331 item 2 / W5.2, recording 07:30 in both directions: the WD6 preference crosses the
    /// part, so the clear other L previews and commits identically while the preference stays.
    #[test]
    fn w52_tc_bend_01_clear_bend_previews_and_commits_identically_both_directions() {
        let doc = bodies(&[(2, -1, 4, 1)]);
        let mut scratch = Vec::new();

        // Across first would cross R0; down-then-across is clear.
        let mut g = WireGesture::default();
        g.click(&doc, 1, pt(0, 0), 0, &mut scratch);
        g.update_cursor(Some(&doc), pt(6, 1), 0, &mut scratch);
        assert_eq!(g.first_leg, Some(Axis::Horizontal));
        g.update_cursor(Some(&doc), pt(6, 4), 0, &mut scratch);
        assert_eq!(g.first_leg, Some(Axis::Horizontal), "preference is kept");
        assert_eq!((g.bend, g.blocker), (Some(Axis::Vertical), None));
        let shown = g.preview_wires();
        assert_eq!(
            shown,
            [
                Some(Wire {
                    a: pt(0, 0),
                    b: pt(0, 4)
                }),
                Some(Wire {
                    a: pt(0, 4),
                    b: pt(6, 4)
                }),
            ]
        );
        let commit = g.click(&doc, 1, pt(6, 4), 0, &mut scratch).0.unwrap();
        assert_eq!(commit.command, l(pt(0, 0), pt(0, 4), pt(6, 4)));
        let mut applied = doc.fork();
        applied.apply(commit.command).unwrap();
        assert_eq!(applied.net_at(pt(0, 0)), applied.net_at(pt(6, 4)));

        // Reverse: up first would cross R0; across-then-up is clear.
        let mut g = WireGesture::default();
        g.click(&doc, 1, pt(6, 4), 0, &mut scratch);
        g.update_cursor(Some(&doc), pt(6, 2), 0, &mut scratch);
        assert_eq!(g.first_leg, Some(Axis::Vertical));
        g.update_cursor(Some(&doc), pt(0, 0), 0, &mut scratch);
        assert_eq!(
            (g.first_leg, g.bend),
            (Some(Axis::Vertical), Some(Axis::Horizontal))
        );
        let commit = g.click(&doc, 1, pt(0, 0), 0, &mut scratch).0.unwrap();
        assert_eq!(commit.command, l(pt(6, 4), pt(0, 4), pt(0, 0)));

        // Later motion where the preference is clear again returns to it.
        let mut g = WireGesture::default();
        g.click(&doc, 1, pt(0, 0), 0, &mut scratch);
        g.update_cursor(Some(&doc), pt(6, 4), 0, &mut scratch);
        assert_eq!(g.bend, Some(Axis::Vertical));
        g.update_cursor(Some(&doc), pt(1, 4), 0, &mut scratch);
        assert_eq!(
            (g.first_leg, g.bend),
            (Some(Axis::Horizontal), Some(Axis::Horizontal))
        );
    }

    /// W5.2: when both bends are clear the preference wins; Space changes the preference and the
    /// result is still validated.
    #[test]
    fn w52_tc_bend_02_both_clear_tie_and_explicit_flip() {
        let empty = Doc::new();
        let mut scratch = Vec::new();
        let mut g = WireGesture::default();
        g.click(&empty, 1, pt(0, 0), 0, &mut scratch);
        g.update_cursor(Some(&empty), pt(6, 4), 0, &mut scratch);
        assert_eq!(
            (g.first_leg, g.bend, g.blocker),
            (Some(Axis::Horizontal), Some(Axis::Horizontal), None)
        );
        assert!(g.flip_corner(Some(&empty), &mut scratch));
        assert_eq!(
            (g.first_leg, g.bend),
            (Some(Axis::Vertical), Some(Axis::Vertical))
        );

        // Flipping onto a blocked preference does not bypass validation.
        let doc = bodies(&[(2, -1, 4, 1)]);
        let mut g = WireGesture::default();
        g.click(&doc, 1, pt(0, 0), 0, &mut scratch);
        g.update_cursor(Some(&doc), pt(1, 6), 0, &mut scratch);
        g.update_cursor(Some(&doc), pt(6, 4), 0, &mut scratch);
        assert_eq!(g.first_leg, Some(Axis::Vertical));
        assert_eq!(g.bend, Some(Axis::Vertical));
        assert!(g.flip_corner(Some(&doc), &mut scratch));
        assert_eq!(
            (g.first_leg, g.bend, g.blocker),
            (Some(Axis::Horizontal), Some(Axis::Vertical), None)
        );
        let commit = g.click(&doc, 1, pt(6, 4), 0, &mut scratch).0.unwrap();
        assert_eq!(commit.command, l(pt(0, 0), pt(0, 4), pt(6, 4)));
    }

    /// W5.2: a blocked straight path or two blocked bends show the obstruction, keep the anchor
    /// and commit nothing; Escape clears the refusal; a waypoint click continues the chain.
    #[test]
    fn w52_tc_bend_03_both_blocked_keeps_anchor_and_reports_obstruction() {
        let doc = bodies(&[(2, -1, 4, 1), (-1, 1, 1, 3)]);
        let mut scratch = Vec::new();
        let rev = doc.revision();
        let mut g = WireGesture::default();
        g.click(&doc, 1, pt(0, 0), 0, &mut scratch);
        g.update_cursor(Some(&doc), pt(6, 1), 0, &mut scratch);
        g.update_cursor(Some(&doc), pt(6, 4), 0, &mut scratch);
        assert_eq!(
            g.blocker,
            Some(Blocker::Body(PartId(0))),
            "reports the preferred route's obstruction"
        );
        assert_eq!(g.bend, Some(Axis::Horizontal));
        let (route, n, blocker) = g.blocked_route().unwrap();
        assert_eq!(
            (&route[..n], blocker),
            (
                &[
                    Wire {
                        a: pt(0, 0),
                        b: pt(6, 0)
                    },
                    Wire {
                        a: pt(6, 0),
                        b: pt(6, 4)
                    }
                ][..],
                Blocker::Body(PartId(0))
            )
        );
        assert!(g.click(&doc, 1, pt(6, 4), 0, &mut scratch).0.is_none());
        assert_eq!(g.start, Some(pt(0, 0)), "anchor stays");
        assert_eq!(doc.revision(), rev);

        // Blocked straight path: there is no other L to try.
        g.update_cursor(Some(&doc), pt(6, 0), 0, &mut scratch);
        assert_eq!(g.blocker, Some(Blocker::Body(PartId(0))));
        assert!(g.click(&doc, 1, pt(6, 0), 0, &mut scratch).0.is_none());

        // Waypoint: a clear intermediate click continues the chain from there.
        g.update_cursor(Some(&doc), pt(0, -3), 0, &mut scratch);
        assert_eq!(g.blocker, None);
        let commit = g.click(&doc, 1, pt(0, -3), 0, &mut scratch).0.unwrap();
        assert_eq!(
            commit.command,
            Command::DrawWires(vec![Wire {
                a: pt(0, 0),
                b: pt(0, -3)
            }])
        );
        assert_eq!(g.start, Some(pt(0, -3)));
        assert_eq!((g.first_leg, g.bend, g.blocker), (None, None, None));

        // Escape drops the anchor and the refusal together.
        g.update_cursor(Some(&doc), pt(6, -3), 0, &mut scratch);
        g.update_cursor(Some(&doc), pt(3, 0), 0, &mut scratch);
        assert!(g.blocker.is_some());
        assert!(g.drop_start());
        assert_eq!(
            (g.start, g.first_leg, g.bend, g.blocker),
            (None, None, None, None)
        );
        assert_eq!(g.blocked_route(), None);
    }

    /// W5.2: a document edit between preview and click is honoured by the click, and a snap
    /// change re-resolves the bend.
    #[test]
    fn w52_tc_bend_04_edit_between_preview_and_click_and_snap_change() {
        let mut doc = Doc::new();
        let mut scratch = Vec::new();
        let mut g = WireGesture::default();
        g.click(&doc, 1, pt(0, 0), 0, &mut scratch);
        g.update_cursor(Some(&doc), pt(6, 4), 0, &mut scratch);
        assert_eq!(g.bend, Some(Axis::Horizontal));
        // Another edit lands on the previewed across-first leg.
        doc.apply(Command::AddWires(vec![Wire {
            a: pt(2, 0),
            b: pt(4, 0),
        }]))
        .unwrap();
        let commit = g.click(&doc, 1, pt(6, 4), 0, &mut scratch).0.unwrap();
        assert_eq!(commit.command, l(pt(0, 0), pt(0, 4), pt(6, 4)));
        doc.apply(commit.command).unwrap();

        // An edit that blocks the only clear bend: refused, anchor kept.
        let mut doc = bodies(&[(2, -1, 4, 1)]);
        let mut g = WireGesture::default();
        g.click(&doc, 1, pt(0, 0), 0, &mut scratch);
        g.update_cursor(Some(&doc), pt(6, 4), 0, &mut scratch);
        assert_eq!((g.bend, g.blocker), (Some(Axis::Vertical), None));
        doc.apply(Command::AddWires(vec![Wire {
            a: pt(0, 1),
            b: pt(0, 2),
        }]))
        .unwrap();
        let rev = doc.revision();
        assert!(g.click(&doc, 1, pt(6, 4), 0, &mut scratch).0.is_none());
        assert!(g.blocker.is_some());
        assert_eq!((g.start, doc.revision()), (Some(pt(0, 0)), rev));

        // Snap-class changes re-resolve against the snapped target.
        let r = PIN_LATTICE_NM;
        let doc = bodies_and_wires(&[(2, -1, 4, 1)], &[(6, 4, 8, 4), (6, 0, 8, 0)]);
        let near = |p: Pt| Pt {
            x: p.x + r / 2,
            y: p.y + r / 2,
        };
        let mut g = WireGesture::default();
        g.click(&doc, 1, pt(0, 0), r, &mut scratch);
        g.update_cursor(Some(&doc), pt(5, 1), r, &mut scratch);
        assert_eq!(g.first_leg, Some(Axis::Horizontal));
        g.update_cursor(Some(&doc), near(pt(6, 4)), r, &mut scratch);
        assert!(matches!(g.snap, Some(Snap::WireEnd { at, .. }) if at == pt(6, 4)));
        assert_eq!((g.bend, g.blocker), (Some(Axis::Vertical), None));
        g.update_cursor(Some(&doc), near(pt(6, 0)), r, &mut scratch);
        assert!(matches!(g.snap, Some(Snap::WireEnd { at, .. }) if at == pt(6, 0)));
        assert_eq!(
            g.blocker,
            Some(Blocker::Body(PartId(0))),
            "straight path through R0"
        );
        g.update_cursor(Some(&doc), pt(1, 4), r, &mut scratch);
        assert!(matches!(g.snap, Some(Snap::Grid(_))));
        assert_eq!((g.bend, g.blocker), (Some(Axis::Horizontal), None));

        // A blocked terminating snap keeps the anchor; a clear one commits and ends the wire.
        assert!(
            g.click(&doc, 1, near(pt(6, 0)), r, &mut scratch)
                .0
                .is_none()
        );
        assert_eq!(g.start, Some(pt(0, 0)));
        let commit = g.click(&doc, 1, near(pt(6, 4)), r, &mut scratch).0.unwrap();
        assert_eq!(commit.command, l(pt(0, 0), pt(0, 4), pt(6, 4)));
        assert_eq!((g.start, g.first_leg, g.bend), (None, None, None));
    }

    /// W5.2 / B10: resolving bends on the warm pointer path allocates nothing, including refusals.
    #[test]
    fn w52_b10_warm_bend_resolution_makes_zero_heap_allocations() {
        let doc = bodies(&[(2, -1, 4, 1), (-1, 1, 1, 3)]);
        let mut scratch = Vec::with_capacity(32);
        let mut g = WireGesture::default();
        g.click(&doc, 1, Pt::ZERO, 0, &mut scratch);
        for p in [pt(6, 1), pt(6, 4), pt(0, -3), pt(6, 0)] {
            g.update_cursor(Some(&doc), p, PIN_LATTICE_NM, &mut scratch);
        }
        let prev = crate::sheet::replace_alloc_counter(Some(0));
        let mut blocked = 0;
        for step in 0..40 {
            let p = pt(step % 9 - 2, step % 7 - 3);
            g.update_cursor(Some(&doc), p, PIN_LATTICE_NM, &mut scratch);
            if step % 5 == 0 {
                g.flip_corner(Some(&doc), &mut scratch);
            }
            blocked += usize::from(g.blocked_route().is_some());
            let _ = g.preview_wires();
        }
        let used = crate::sheet::replace_alloc_counter(prev).unwrap_or(0);
        assert!(blocked > 0, "the sweep must exercise refusals");
        assert_eq!(used, 0, "B10: warm bend resolution must not allocate");
    }

    #[test]
    fn k14_wk4_snap_radius_tracks_screen_pixels_across_zooms() {
        let cam_100 = Camera::new(Pt::ZERO, 1.0, viewport());
        assert_eq!(snap_radius_nm(&cam_100), PIN_LATTICE_NM);
        let cam_25 = Camera::new(Pt::ZERO, 0.25, viewport());
        assert_eq!(snap_radius_nm(&cam_25), 2 * GRID_NM);
        let cam_800 = Camera::new(Pt::ZERO, 8.0, viewport());
        assert_eq!(snap_radius_nm(&cam_800), PIN_LATTICE_NM / 8);
    }

    #[test]
    fn tc_corner_01_to_04_wd6_first_leg_and_space_flip() {
        let doc = Doc::new();
        let mut scratch = Vec::new();
        let r = PIN_LATTICE_NM;

        // TC-corner-01: leave start to the right -> horizontal first.
        let mut g = WireGesture::default();
        g.click(&doc, 1, pt(0, 0), r, &mut scratch);
        g.update_cursor(Some(&doc), pt(2, 0), r, &mut scratch);
        assert_eq!(g.first_leg, Some(Axis::Horizontal));
        // TC-corner-04: moving so vertical dominates does not flip.
        g.update_cursor(Some(&doc), pt(2, 6), r, &mut scratch);
        assert_eq!(g.first_leg, Some(Axis::Horizontal));
        assert_eq!(
            g.preview_wires(),
            [
                Some(Wire {
                    a: pt(0, 0),
                    b: pt(2, 0),
                }),
                Some(Wire {
                    a: pt(2, 0),
                    b: pt(2, 6),
                }),
            ]
        );
        // Space flips the corner to vertical first.
        assert!(g.flip_corner(Some(&doc), &mut scratch));
        assert_eq!(g.first_leg, Some(Axis::Vertical));
        assert_eq!(
            g.preview_wires(),
            [
                Some(Wire {
                    a: pt(0, 0),
                    b: pt(0, 6),
                }),
                Some(Wire {
                    a: pt(0, 6),
                    b: pt(2, 6),
                }),
            ]
        );

        // TC-corner-02: leave start upward -> vertical first.
        let mut g = WireGesture::default();
        g.click(&doc, 1, pt(0, 0), r, &mut scratch);
        g.update_cursor(Some(&doc), pt(0, -2), r, &mut scratch);
        assert_eq!(g.first_leg, Some(Axis::Vertical));
        // Moving horizontally keeps vertical first until Space flips it.
        g.update_cursor(Some(&doc), pt(6, -2), r, &mut scratch);
        assert_eq!(g.first_leg, Some(Axis::Vertical));
        assert!(g.flip_corner(Some(&doc), &mut scratch));
        assert_eq!(g.first_leg, Some(Axis::Horizontal));

        // TC-corner-03: leave start diagonally (|dx| == |dy|) -> tie goes horizontal (M10).
        let mut g = WireGesture::default();
        g.click(&doc, 1, pt(0, 0), r, &mut scratch);
        g.update_cursor(Some(&doc), pt(3, -3), r, &mut scratch);
        assert_eq!(g.first_leg, Some(Axis::Horizontal));
    }

    #[test]
    fn tc_snap_09_same_screen_distance_wins_at_25_and_800_zoom() {
        // Place a pin at (0, 0). At 8 px screen distance from the pin, Pin must win at both
        // 25% and 800% zoom, while at 12 px screen distance Grid must win at both zooms.
        let doc = Doc::from_items(
            [(
                Part {
                    symbol: SymbolId(0),
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: "R1".into(),
                    value: "".into(),
                },
                vec![Pt::ZERO],
                Rect::new(Pt::ZERO, Pt::ZERO).unwrap(),
            )],
            [],
            [],
        )
        .unwrap();
        let mut scratch = Vec::new();

        for zoom in [0.25, 8.0] {
            let cam = Camera::new(Pt::ZERO, zoom, viewport());
            let radius = snap_radius_nm(&cam);
            let origin = cam.world_to_screen(Pt::ZERO);

            let inside = cam.screen_to_world(point(origin.x + 8.0, origin.y));
            let mut g = WireGesture::default();
            g.update_cursor(Some(&doc), inside, radius, &mut scratch);
            assert_eq!(
                g.snap,
                Some(Snap::Pin {
                    part: PartId(0),
                    pin: 0,
                    at: Pt::ZERO,
                }),
                "8 px screen distance must snap to Pin at zoom {zoom}"
            );

            let outside = cam.screen_to_world(point(origin.x + 12.0, origin.y));
            g.update_cursor(Some(&doc), outside, radius, &mut scratch);
            assert!(
                matches!(g.snap, Some(Snap::Grid(_))),
                "12 px screen distance must fall back to Grid at zoom {zoom}, got {:?}",
                g.snap
            );
        }
    }

    #[test]
    fn terminating_snap_classification_matches_t6_2() {
        assert!(is_terminating_snap(Snap::Pin {
            part: PartId(0),
            pin: 0,
            at: Pt::ZERO,
        }));
        assert!(is_terminating_snap(Snap::WireEnd {
            wire: WireId(0),
            at: Pt::ZERO,
        }));
        assert!(is_terminating_snap(Snap::Junction { at: Pt::ZERO }));
        assert!(is_terminating_snap(Snap::WireBody {
            wire: WireId(0),
            at: Pt::ZERO,
        }));
        assert!(!is_terminating_snap(Snap::Grid(Pt::ZERO)));
    }

    #[test]
    fn b10_warm_wire_update_cursor_makes_zero_heap_allocations() {
        let doc = Doc::from_items(
            [(
                Part {
                    symbol: SymbolId(0),
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: "R1".into(),
                    value: "".into(),
                },
                vec![Pt::ZERO, pt(4, 0)],
                Rect::new(Pt::ZERO, pt(4, 0)).unwrap(),
            )],
            [Wire {
                a: pt(0, 4),
                b: pt(8, 4),
            }],
            [],
        )
        .unwrap();
        let mut scratch = Vec::with_capacity(32);
        let mut g = WireGesture::default();
        // Warm once.
        g.click(&doc, 1, Pt::ZERO, PIN_LATTICE_NM, &mut scratch);
        g.update_cursor(Some(&doc), pt(2, 2), PIN_LATTICE_NM, &mut scratch);

        let prev = crate::sheet::replace_alloc_counter(Some(0));
        for step in 0..20 {
            let p = Pt {
                x: step * PIN_LATTICE_NM,
                y: (step % 5) * GRID_NM,
            };
            g.update_cursor(Some(&doc), p, PIN_LATTICE_NM, &mut scratch);
            let _ = g.preview_wires();
        }
        let used = crate::sheet::replace_alloc_counter(prev).unwrap_or(0);
        assert_eq!(used, 0, "B10: warm wire preview update must not allocate");
    }

    fn terminal_sheet(orient: Orient) -> Doc {
        Doc::from_items(
            [pt(0, 0), pt(6, -3), pt(10, -3)]
                .into_iter()
                .enumerate()
                .map(|(i, p)| {
                    (
                        Part {
                            symbol: SymbolId(0),
                            at: p,
                            orient,
                            designator: format!("R{i}").into(),
                            value: "10k".into(),
                        },
                        vec![Pt::ZERO, pt(0, 4)],
                        Rect::new(pt(-1, 0), pt(1, 4)).unwrap(),
                    )
                }),
            [],
            [],
        )
        .unwrap()
    }

    #[test]
    fn w53_rotated_pin_prefers_horizontal_without_warm_allocations() {
        let doc = terminal_sheet(Orient::ROT_90);
        let mut scratch = Vec::new();
        let choose =
            |buf: &mut Vec<ItemId>| choose_first_leg_in_doc(Some(&doc), Pt::ZERO, pt(1, 5), buf);
        assert_eq!(choose(&mut scratch), Some(Axis::Horizontal));
        let prev = crate::sheet::replace_alloc_counter(Some(0));
        let axis = choose(&mut scratch);
        let used = crate::sheet::replace_alloc_counter(prev).unwrap_or(0);
        assert_eq!(axis, Some(Axis::Horizontal));
        assert_eq!(used, 0, "B10: warm pin departure");
    }

    #[test]
    fn w53_pin_axis_survives_lateral_motion_and_space_still_flips() {
        let doc = terminal_sheet(Orient::IDENTITY);
        let mut g = WireGesture::default();
        let mut scratch = Vec::new();
        g.click(&doc, 1, Pt::ZERO, 0, &mut scratch);
        g.update_cursor(Some(&doc), pt(2, 0), 0, &mut scratch);
        g.update_cursor(Some(&doc), pt(4, -1), 0, &mut scratch);
        assert_eq!(
            (g.first_leg, g.bend, g.blocker),
            (Some(Axis::Vertical), Some(Axis::Vertical), None)
        );
        assert!(g.flip_corner(Some(&doc), &mut scratch));
        assert_eq!(g.bend, Some(Axis::Horizontal));
        assert!(g.flip_corner(Some(&doc), &mut scratch));
        g.update_cursor(Some(&doc), pt(4, 2), 0, &mut scratch);
        assert_eq!((g.bend, g.blocker), (Some(Axis::Horizontal), None));
        g.update_cursor(Some(&doc), pt(4, -1), 0, &mut scratch);
        assert_eq!(g.bend, Some(Axis::Vertical));
    }

    /// TC-corner-05 (W5.3): over all 8 orientations of an asymmetric body whose pin sits off
    /// both faces, the first leg follows the transformed nearest face even when the cursor's
    /// dominant axis says otherwise.
    #[test]
    fn w53_tc_corner_05_terminal_axis_in_all_orientations() {
        for orient in Orient::ALL {
            let doc = Doc::from_items(
                [(
                    Part {
                        symbol: SymbolId(0),
                        at: pt(3, 2),
                        orient,
                        designator: "Q1".into(),
                        value: "".into(),
                    },
                    // Local: 2 from the left face, 3 from the right, 1 from the top: vertical.
                    vec![pt(0, 1)],
                    Rect::new(pt(-2, 0), pt(3, 4)).unwrap(),
                )],
                [],
                [],
            )
            .unwrap();
            let pin = doc.pins(PartId(0)).unwrap()[0];
            let quarter_turned = orient.to_raw() & 1 == 1;
            let expected = if quarter_turned {
                Axis::Horizontal
            } else {
                Axis::Vertical
            };
            let mut scratch = Vec::new();
            // Leave so that the other axis dominates: the pin face must still win.
            let away = match expected {
                Axis::Horizontal => pt(pin.x / GRID_NM + 1, pin.y / GRID_NM + 5),
                Axis::Vertical => pt(pin.x / GRID_NM + 5, pin.y / GRID_NM + 1),
            };
            assert_eq!(
                choose_first_leg_in_doc(Some(&doc), pin, away, &mut scratch),
                Some(expected),
                "orientation {orient:?}"
            );
        }
    }

    /// TC-corner-06 (W5.3): a pin whose nearest faces are equally far on both axes, or that is
    /// centred on both axes, has no terminal preference, so the M10 dominant-axis rule decides,
    /// in every orientation.
    #[test]
    fn w53_tc_corner_06_equal_face_distance_falls_back_to_m10() {
        // (local pin, local body): equal nearest-face distance (1 on each axis); centred on both.
        let cases = [
            (pt(1, 1), Rect::new(Pt::ZERO, pt(4, 4)).unwrap()),
            (pt(0, 2), Rect::new(pt(-1, 0), pt(1, 4)).unwrap()),
        ];
        for (orient, (local_pin, body)) in Orient::ALL
            .into_iter()
            .flat_map(|o| cases.into_iter().map(move |c| (o, c)))
        {
            let doc = Doc::from_items(
                [(
                    Part {
                        symbol: SymbolId(0),
                        at: Pt::ZERO,
                        orient,
                        designator: "Q1".into(),
                        value: "".into(),
                    },
                    vec![local_pin],
                    body,
                )],
                [],
                [],
            )
            .unwrap();
            let pin = doc.pins(PartId(0)).unwrap()[0];
            let (gx, gy) = (pin.x / GRID_NM, pin.y / GRID_NM);
            let mut scratch = Vec::new();
            assert_eq!(
                choose_first_leg_in_doc(Some(&doc), pin, pt(gx + 5, gy + 1), &mut scratch),
                Some(Axis::Horizontal),
                "orientation {orient:?}"
            );
            assert_eq!(
                choose_first_leg_in_doc(Some(&doc), pin, pt(gx + 1, gy + 5), &mut scratch),
                Some(Axis::Vertical),
                "orientation {orient:?}"
            );
        }
    }

    /// W5.3 review: Space before the first leg is locked flips the terminal preference, not the
    /// plain M10 choice.
    #[test]
    fn w53_space_before_first_move_flips_the_terminal_axis() {
        let doc = terminal_sheet(Orient::IDENTITY);
        let mut scratch = Vec::new();
        let mut g = WireGesture {
            start: Some(Pt::ZERO),
            cursor: Some(pt(5, 1)),
            ..WireGesture::default()
        };
        // The pin prefers vertical; M10 alone would say horizontal.
        assert!(g.flip_corner(Some(&doc), &mut scratch));
        assert_eq!(g.first_leg, Some(Axis::Horizontal));
    }

    /// TC-chain-02 (W5.3): Shift-click continues only from a pin. On a wire end, junction or
    /// wire body it still ends the wire; on empty grid it continues exactly like a plain click.
    #[gpui::test]
    fn w53_tc_chain_02_shift_click_on_wire_targets_and_grid(cx: &mut gpui::TestAppContext) {
        use crate::tool::{Tool, ToolState};
        let doc = Doc::from_items(
            [],
            [
                // WireEnd at (0, -6).
                Wire {
                    a: pt(0, -6),
                    b: pt(0, -10),
                },
                // 3-wire Junction at (10, 0).
                Wire {
                    a: pt(6, 0),
                    b: pt(10, 0),
                },
                Wire {
                    a: pt(10, 0),
                    b: pt(14, 0),
                },
                Wire {
                    a: pt(10, 0),
                    b: pt(10, 4),
                },
                // Horizontal WireBody through (0, 6).
                Wire {
                    a: pt(-4, 6),
                    b: pt(4, 6),
                },
            ],
            [],
        )
        .unwrap();
        let (overlay, doc, cx) = open_wire_overlay(cx, doc);
        cx.update(|_, cx| overlay.update(cx, |o, cx| o.set_tool(Tool::Wire, cx)));
        let shift_click = |cx: &mut gpui::VisualTestContext, p| {
            let pos = overlay_screen(&overlay, cx, p);
            cx.simulate_mouse_down(pos, gpui::MouseButton::Left, gpui::Modifiers::shift());
            cx.simulate_mouse_up(pos, gpui::MouseButton::Left, gpui::Modifiers::shift());
            cx.run_until_parked();
        };
        let state = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let ToolState::Wiring(g) = overlay.read(cx).tool_state() else {
                    panic!("expected wire tool")
                };
                (g.start, g.snap)
            })
        };
        // Revision, not wire count: a collinear leg merges into the wire it meets (WD4).
        let revision =
            |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| doc.read(cx).revision());

        for (label, from, target) in [
            ("WireEnd", pt(0, -2), pt(0, -6)),
            ("Junction", pt(16, -4), pt(10, 0)),
            ("WireBody", pt(0, 10), pt(0, 6)),
        ] {
            let before = revision(cx);
            click_overlay_world(&overlay, cx, from);
            move_overlay_world(&overlay, cx, target);
            let (_, snap) = state(cx);
            assert!(
                matches!(
                    (label, snap),
                    ("WireEnd", Some(Snap::WireEnd { .. }))
                        | ("Junction", Some(Snap::Junction { .. }))
                        | ("WireBody", Some(Snap::WireBody { .. }))
                ),
                "{label}: snapped to {snap:?}"
            );
            shift_click(cx, target);
            assert!(
                revision(cx) > before,
                "{label}: Shift-click commits the leg"
            );
            assert_eq!(
                state(cx).0,
                None,
                "{label}: Shift-click still ends the wire"
            );
        }

        // Grid: Shift-click continues from the clicked point, exactly as a plain click does.
        let before = revision(cx);
        click_overlay_world(&overlay, cx, pt(20, 10));
        move_overlay_world(&overlay, cx, pt(24, 10));
        shift_click(cx, pt(24, 10));
        assert!(revision(cx) > before, "Grid: Shift-click commits the leg");
        assert_eq!(state(cx).0, Some(pt(24, 10)));
        move_overlay_world(&overlay, cx, pt(28, 10));
        click_overlay_world(&overlay, cx, pt(28, 10));
        assert_eq!(
            state(cx).0,
            Some(pt(28, 10)),
            "a plain Grid click continues the same way"
        );
    }

    /// TC-chain-01 and TC-chain-03 (W5.3 / Omnia_5): the intervening pin needs an explicit
    /// connection. Hovering over pins never connects, a refused Shift-click keeps the anchor, and
    /// each leg of the chain is its own undo step.
    #[gpui::test]
    fn w53_shift_click_chains_only_accepted_pins(cx: &mut gpui::TestAppContext) {
        use crate::tool::{Tool, ToolState};
        let (overlay, doc, cx) = open_wire_overlay(cx, terminal_sheet(Orient::IDENTITY));
        cx.update(|_, cx| overlay.update(cx, |o, cx| o.set_tool(Tool::Wire, cx)));
        let (source, r1, r2) = (Pt::ZERO, pt(6, -3), pt(10, -3));
        click_overlay_world(&overlay, cx, source);
        // Hovering across both pins edits nothing and joins no nets.
        let rev0 = cx.update(|_, cx| doc.read(cx).revision());
        move_overlay_world(&overlay, cx, r2);
        move_overlay_world(&overlay, cx, r1);
        cx.update(|_, cx| {
            let d = doc.read(cx);
            assert_eq!(d.revision(), rev0, "hovering never edits");
            assert_eq!(d.wires().count(), 0);
            assert!(d.net_at(r1).is_none() || d.net_at(r1) != d.net_at(source));
        });
        let shift_click = |cx: &mut gpui::VisualTestContext, p| {
            let pos = overlay_screen(&overlay, cx, p);
            cx.simulate_mouse_down(pos, gpui::MouseButton::Left, gpui::Modifiers::shift());
            cx.simulate_mouse_up(pos, gpui::MouseButton::Left, gpui::Modifiers::shift());
            cx.run_until_parked();
        };
        let anchor = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let ToolState::Wiring(g) = overlay.read(cx).tool_state() else {
                    panic!("expected wire tool")
                };
                g.start
            })
        };
        // TC-chain-03: both bends to R2 are refused (WD4). Vertical-first runs through R1's pin
        // at (6, -3); horizontal-first along y = 0 crosses R1's and R2's bodies.
        shift_click(cx, r2);
        assert_eq!(anchor(cx), Some(source));
        assert_eq!(cx.update(|_, cx| doc.read(cx).wires().count()), 0);
        shift_click(cx, r1);
        assert_eq!(anchor(cx), Some(r1));
        move_overlay_world(&overlay, cx, r2);
        click_overlay_world(&overlay, cx, r2);
        assert_eq!(anchor(cx), None);
        cx.update(|_, cx| {
            let d = doc.read(cx);
            assert_eq!(d.wires().count(), 3);
            let net = d.net_at(source).unwrap();
            assert_eq!(d.net_at(r1), Some(net));
            assert_eq!(d.net_at(r2), Some(net));
        });
        cx.update(|_, cx| {
            doc.update(cx, |d, _| {
                d.undo().unwrap();
                assert_eq!(d.net_at(source), d.net_at(r1));
                assert_ne!(d.net_at(source), d.net_at(r2));
                d.undo().unwrap();
                assert_eq!(d.wires().count(), 0);
            })
        });
    }

    fn open_wire_overlay(
        cx: &mut gpui::TestAppContext,
        doc: Doc,
    ) -> (
        gpui::Entity<crate::OverlayView>,
        gpui::Entity<Doc>,
        &mut gpui::VisualTestContext,
    ) {
        use gpui::AppContext;
        cx.update(|cx| cx.bind_keys(crate::keymap::standalone_bindings()));
        let doc = cx.new(|_| doc);
        let doc_clone = doc.clone();
        let (overlay, cx) = cx.add_window_view(move |window, cx| {
            let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
            let view = crate::OverlayView::new(doc_clone, camera, &omnia_theme::GRAPHITE, cx);
            window.activate_window();
            window.focus(view.focus_handle(), cx);
            view
        });
        cx.run_until_parked();
        (overlay, doc, cx)
    }

    fn overlay_screen(
        overlay: &gpui::Entity<crate::OverlayView>,
        cx: &mut gpui::VisualTestContext,
        world: Pt,
    ) -> gpui::Point<gpui::Pixels> {
        cx.update(|_, cx| overlay.read(cx).camera().world_to_pixels(world))
    }

    fn move_overlay_world(
        overlay: &gpui::Entity<crate::OverlayView>,
        cx: &mut gpui::VisualTestContext,
        world: Pt,
    ) {
        let p = overlay_screen(overlay, cx, world);
        cx.simulate_mouse_move(p, None, gpui::Modifiers::none());
        cx.run_until_parked();
    }

    fn click_overlay_world(
        overlay: &gpui::Entity<crate::OverlayView>,
        cx: &mut gpui::VisualTestContext,
        world: Pt,
    ) {
        let p = overlay_screen(overlay, cx, world);
        cx.simulate_mouse_down(p, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_up(p, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
    }

    /// W3.1 done-when (`TC-corner-01`..`TC-corner-04`, `WD6`, `M10`, `INV5`, `INV11`):
    /// simulated GPUI pointer/keyboard input chooses first leg once when leaving `start`
    /// (right -> Horizontal, up -> Vertical, diagonal tie -> Horizontal), keeps it even when the
    /// other axis dominates, flips only on Space, resets on each new segment, and causes zero
    /// `SheetView` paints during preview/flip/cancel.
    #[gpui::test]
    fn tc_corner_01_to_04_simulated_input_and_zero_sheet_paints(cx: &mut gpui::TestAppContext) {
        use crate::tool::{Tool, ToolState};
        use std::{cell::Cell, rc::Rc};

        let (overlay, doc, cx) = open_wire_overlay(cx, Doc::new());
        let sheet_notifies = Rc::new(Cell::new(0u32));
        let sn = sheet_notifies.clone();
        cx.update(|_, cx| {
            let sheet = overlay.read(cx).sheet_entity().clone();
            cx.observe(&sheet, move |_, _| sn.set(sn.get() + 1))
                .detach();
            overlay.update(cx, |o, cx| o.set_tool(Tool::Wire, cx));
        });
        cx.run_until_parked();

        let sp0 = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        let sn0 = sheet_notifies.get();
        let rev0 = cx.update(|_, cx| doc.read(cx).revision());

        // TC-corner-01: anchor start at (0, 0) and leave right to (3, 0) -> Horizontal first.
        click_overlay_world(&overlay, cx, pt(0, 0));
        move_overlay_world(&overlay, cx, pt(3, 0));
        match cx.update(|_, cx| overlay.read(cx).tool_state().clone()) {
            ToolState::Wiring(w) => {
                assert_eq!(w.first_leg, Some(Axis::Horizontal));
                assert_eq!(
                    w.preview_wires(),
                    [
                        Some(Wire {
                            a: pt(0, 0),
                            b: pt(3, 0)
                        }),
                        None
                    ]
                );
            }
            other => panic!("expected Wiring state, got {other:?}"),
        }

        // TC-corner-04 (H->V): move so vertical dominates (3, 8) -> Horizontal stays locked.
        move_overlay_world(&overlay, cx, pt(3, 8));
        match cx.update(|_, cx| overlay.read(cx).tool_state().clone()) {
            ToolState::Wiring(w) => {
                assert_eq!(w.first_leg, Some(Axis::Horizontal));
                assert_eq!(
                    w.preview_wires(),
                    [
                        Some(Wire {
                            a: pt(0, 0),
                            b: pt(3, 0)
                        }),
                        Some(Wire {
                            a: pt(3, 0),
                            b: pt(3, 8)
                        }),
                    ]
                );
            }
            other => panic!("expected Wiring state, got {other:?}"),
        }
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            sp0,
            "INV11: pointer preview moves must cost 0 SheetView paints"
        );
        // Space flips the corner to Vertical (0 CachedSheet notifies; at most 1 G17 pointer->key
        // modality-switch paint).
        let sp_before_space = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        cx.simulate_keystrokes("space");
        cx.run_until_parked();
        match cx.update(|_, cx| overlay.read(cx).tool_state().clone()) {
            ToolState::Wiring(w) => {
                assert_eq!(w.first_leg, Some(Axis::Vertical));
                assert_eq!(
                    w.preview_wires(),
                    [
                        Some(Wire {
                            a: pt(0, 0),
                            b: pt(0, 8)
                        }),
                        Some(Wire {
                            a: pt(0, 8),
                            b: pt(3, 8)
                        }),
                    ]
                );
            }
            other => panic!("expected flipped Wiring state, got {other:?}"),
        }
        assert_eq!(
            cx.update(|_, cx| doc.read(cx).revision()),
            rev0,
            "INV5: preview and Space flip must not modify Doc"
        );
        assert_eq!(
            sheet_notifies.get(),
            sn0,
            "INV11: preview and Space flip must never notify CachedSheet"
        );
        assert!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)) <= sp_before_space + 1,
            "INV11/G17: Space flip causes at most 1 GPUI modality-switch paint"
        );

        // Commit on empty Grid (3, 8): continues from (3, 8) with a fresh WD6 choice.
        click_overlay_world(&overlay, cx, pt(3, 8));
        assert_eq!(cx.update(|_, cx| doc.read(cx).revision()), rev0 + 1);
        let sn_after_commit = sheet_notifies.get();

        // TC-corner-02: leave upward from (3, 8) to (3, 5) -> Vertical first.
        move_overlay_world(&overlay, cx, pt(3, 5));
        let sp_seg2 = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        assert!(matches!(
            cx.update(|_, cx| overlay.read(cx).tool_state().clone()),
            ToolState::Wiring(WireGesture {
                first_leg: Some(Axis::Vertical),
                ..
            })
        ));
        // TC-corner-04 (V->H): move right to (10, 5) -> Vertical stays locked until Space flips.
        move_overlay_world(&overlay, cx, pt(10, 5));
        assert!(matches!(
            cx.update(|_, cx| overlay.read(cx).tool_state().clone()),
            ToolState::Wiring(WireGesture {
                first_leg: Some(Axis::Vertical),
                ..
            })
        ));
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            sp_seg2,
            "INV11: second-segment pointer preview must cost 0 SheetView paints"
        );
        cx.simulate_keystrokes("space");
        cx.run_until_parked();
        assert!(matches!(
            cx.update(|_, cx| overlay.read(cx).tool_state().clone()),
            ToolState::Wiring(WireGesture {
                first_leg: Some(Axis::Horizontal),
                ..
            })
        ));
        assert_eq!(
            sheet_notifies.get(),
            sn_after_commit,
            "INV11: second-segment preview and flip must never notify CachedSheet"
        );

        // Esc drops active start without editing Doc, staying in Tool::Wire.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| doc.read(cx).revision()), rev0 + 1);

        // TC-corner-03: start at (-4, -4) and leave diagonally to (-1, -7) (|dx| == |dy|).
        click_overlay_world(&overlay, cx, pt(-4, -4));
        let sp_diag = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        move_overlay_world(&overlay, cx, pt(-1, -7));
        assert!(matches!(
            cx.update(|_, cx| overlay.read(cx).tool_state().clone()),
            ToolState::Wiring(WireGesture {
                first_leg: Some(Axis::Horizontal),
                ..
            })
        ));
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            sp_diag,
            "INV11: diagonal preview must cost 0 SheetView paints"
        );
        assert_eq!(sheet_notifies.get(), sn_after_commit);
    }

    /// W5.2 / PR 331 item 2: recording 07:30 through simulated GPUI input. The clear bend previews,
    /// commits identically and joins the net; a refused route keeps the anchor; no step costs a
    /// `SheetView` paint during preview (INV11).
    #[gpui::test]
    fn w52_tc_bend_01_simulated_input_commits_the_previewed_bend(cx: &mut gpui::TestAppContext) {
        use crate::tool::{Tool, ToolState};

        let (overlay, doc, cx) = open_wire_overlay(cx, bodies(&[(2, -1, 4, 1), (8, 3, 10, 5)]));
        cx.update(|_, cx| overlay.update(cx, |o, cx| o.set_tool(Tool::Wire, cx)));
        cx.run_until_parked();
        let rev0 = cx.update(|_, cx| doc.read(cx).revision());

        click_overlay_world(&overlay, cx, pt(0, 0));
        let sp0 = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        move_overlay_world(&overlay, cx, pt(6, 1));
        move_overlay_world(&overlay, cx, pt(6, 4));
        let shown = match cx.update(|_, cx| overlay.read(cx).tool_state().clone()) {
            ToolState::Wiring(w) => {
                assert_eq!(
                    (w.first_leg, w.bend, w.blocker),
                    (Some(Axis::Horizontal), Some(Axis::Vertical), None)
                );
                w.preview_wires()
            }
            other => panic!("expected Wiring state, got {other:?}"),
        };
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            sp0
        );
        click_overlay_world(&overlay, cx, pt(6, 4));
        cx.update(|_, cx| {
            let d = doc.read(cx);
            assert_eq!(d.revision(), rev0 + 1);
            for wire in shown.into_iter().flatten() {
                assert!(
                    d.wires().any(|(_, &w)| w == wire
                        || w == Wire {
                            a: wire.b,
                            b: wire.a
                        }),
                    "{wire:?} committed"
                );
            }
            assert_eq!(d.net_at(pt(0, 0)), d.net_at(pt(6, 4)));
        });

        // Continue straight through R1: refused, anchor kept, document unchanged, and neither
        // the refusal ghost, a flip nor the refused click costs a SheetView paint (INV11).
        let sp1 = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        move_overlay_world(&overlay, cx, pt(12, 4));
        match cx.update(|_, cx| overlay.read(cx).tool_state().clone()) {
            ToolState::Wiring(w) => assert_eq!(w.blocker, Some(Blocker::Body(PartId(1)))),
            other => panic!("expected Wiring state, got {other:?}"),
        }
        assert!(cx.update(|_, cx| overlay.update(cx, |o, cx| o.flip_wire_corner(cx))));
        cx.run_until_parked();
        click_overlay_world(&overlay, cx, pt(12, 4));
        assert_eq!(
            cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
            sp1
        );
        assert_eq!(cx.update(|_, cx| doc.read(cx).revision()), rev0 + 1);
        assert!(matches!(
            cx.update(|_, cx| overlay.read(cx).tool_state().clone()),
            ToolState::Wiring(WireGesture { start: Some(p), .. }) if p == pt(6, 4)
        ));
    }

    /// W3.1 done-when (`TC-snap-09`, `WD5`, `WK4`, `INV11`): simulated pointer motion at 25% and
    /// 800% zoom selects the exact same snap class (`Pin`, `WireEnd`, `Junction`, `WireBody`) at
    /// 8 px screen distance and falls back to `Grid` at 12 px screen distance, with 0 `SheetView`
    /// paints.
    #[gpui::test]
    fn tc_snap_09_simulated_input_25_and_800_zoom_zero_sheet_paints(cx: &mut gpui::TestAppContext) {
        use crate::tool::{Tool, ToolState};

        let doc = Doc::from_items(
            [(
                Part {
                    symbol: SymbolId(0),
                    at: pt(-10, 0),
                    orient: Orient::IDENTITY,
                    designator: "R1".into(),
                    value: "".into(),
                },
                vec![Pt::ZERO],
                Rect::new(Pt::ZERO, Pt::ZERO).unwrap(),
            )],
            [
                // WireEnd at (0, -6) with vertical body extending upward.
                Wire {
                    a: pt(0, -6),
                    b: pt(0, -10),
                },
                // 3-wire Junction at (10, 0).
                Wire {
                    a: pt(6, 0),
                    b: pt(10, 0),
                },
                Wire {
                    a: pt(10, 0),
                    b: pt(14, 0),
                },
                Wire {
                    a: pt(10, 0),
                    b: pt(10, 4),
                },
                // Horizontal WireBody passing through (0, 6).
                Wire {
                    a: pt(-4, 6),
                    b: pt(4, 6),
                },
            ],
            [],
        )
        .unwrap();

        let (overlay, _, cx) = open_wire_overlay(cx, doc);
        cx.update(|_, cx| overlay.update(cx, |o, cx| o.set_tool(Tool::Wire, cx)));
        cx.run_until_parked();

        let cases = [
            ("Pin", pt(-10, 0), (8.0_f32, 0.0_f32), (12.0_f32, 0.0_f32)),
            ("WireEnd", pt(0, -6), (0.0, 8.0), (0.0, 12.0)),
            ("Junction", pt(10, 0), (0.0, -8.0), (0.0, -12.0)),
            ("WireBody", pt(0, 6), (0.0, 8.0), (0.0, 12.0)),
        ];

        for zoom in [0.25, 8.0] {
            for &(label, target, inside_px, outside_px) in &cases {
                cx.update(|_, cx| {
                    overlay.update(cx, |o, cx| {
                        let vp = o.viewport();
                        o.set_camera(Camera::new(target, zoom, vp), cx);
                    });
                });
                cx.run_until_parked();
                let sp0 = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
                let target_px = overlay_screen(&overlay, cx, target);

                let inside = gpui::point(
                    target_px.x + gpui::px(inside_px.0),
                    target_px.y + gpui::px(inside_px.1),
                );
                cx.simulate_mouse_move(inside, None, gpui::Modifiers::none());
                cx.run_until_parked();
                let inside_snap = match cx.update(|_, cx| overlay.read(cx).tool_state().clone()) {
                    ToolState::Wiring(w) => w.snap,
                    other => panic!("expected Wiring state, got {other:?}"),
                };
                match label {
                    "Pin" => assert_eq!(
                        inside_snap,
                        Some(Snap::Pin {
                            part: PartId(0),
                            pin: 0,
                            at: target,
                        }),
                        "8 px inside must snap to Pin at zoom {zoom}"
                    ),
                    "WireEnd" => assert_eq!(
                        inside_snap,
                        Some(Snap::WireEnd {
                            wire: WireId(0),
                            at: target,
                        }),
                        "8 px inside must snap to WireEnd at zoom {zoom}"
                    ),
                    "Junction" => assert_eq!(
                        inside_snap,
                        Some(Snap::Junction { at: target }),
                        "8 px inside must snap to Junction at zoom {zoom}"
                    ),
                    "WireBody" => assert_eq!(
                        inside_snap,
                        Some(Snap::WireBody {
                            wire: WireId(4),
                            at: target,
                        }),
                        "8 px inside must snap to WireBody at zoom {zoom}"
                    ),
                    _ => unreachable!(),
                }

                let outside = gpui::point(
                    target_px.x + gpui::px(outside_px.0),
                    target_px.y + gpui::px(outside_px.1),
                );
                cx.simulate_mouse_move(outside, None, gpui::Modifiers::none());
                cx.run_until_parked();
                let outside_snap = match cx.update(|_, cx| overlay.read(cx).tool_state().clone()) {
                    ToolState::Wiring(w) => w.snap,
                    other => panic!("expected Wiring state, got {other:?}"),
                };
                assert!(
                    matches!(outside_snap, Some(Snap::Grid(_))),
                    "12 px outside {label} must fall back to Grid at zoom {zoom}, got {outside_snap:?}"
                );
                assert_eq!(
                    cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx)),
                    sp0,
                    "INV11: TC-snap-09 pointer moves must cost 0 SheetView paints"
                );
            }
        }
    }

    /// WD6 regression: branching downward from a horizontal return wire (even with slight
    /// horizontal drift inside the WireBody snap corridor) must depart vertically from the chosen
    /// branch point instead of doubling back along the existing wire, and committing must match
    /// the preview and join the return net. Also verifies symmetric horizontal-first departure
    /// from a vertical wire.
    #[test]
    fn wd6_branch_off_existing_wire_does_not_double_back() {
        let mut doc = Doc::from_items(
            [],
            [
                // Horizontal return wire between R2 and R3 at y = 4.
                Wire {
                    a: pt(-4, 4),
                    b: pt(8, 4),
                },
                // Vertical bus at x = -6 for symmetric horizontal-first check.
                Wire {
                    a: pt(-6, -4),
                    b: pt(-6, 8),
                },
            ],
            [],
        )
        .unwrap();
        let mut scratch = Vec::new();
        let r = GRID_NM; // Wide snap radius (e.g. 50% zoom) where WireBody catches slight drift.

        // 1. Start on horizontal return at (0, 4), move slightly down-right (snapped back onto
        //    the horizontal wire at (1, 4)), then down to (1, 6), then right to (6, 6).
        let mut g = WireGesture::default();
        let (commit, _) = g.click(&doc, 1, pt(0, 4), r, &mut scratch);
        assert!(commit.is_none());
        assert_eq!(g.start, Some(pt(0, 4)));

        // Still inside the horizontal wire's snap corridor: snaps to (1, 4) on WireBody.
        g.update_cursor(
            Some(&doc),
            Pt {
                x: G,
                y: 4 * G + G / 3,
            },
            r,
            &mut scratch,
        );
        assert_eq!(g.target_point(), Some(pt(1, 4)));
        assert_eq!(
            g.first_leg, None,
            "moving along the existing horizontal wire must not prematurely lock Horizontal"
        );

        // Leave the wire downward and move right toward the meter's negative lead at (6, 6).
        g.update_cursor(Some(&doc), pt(1, 6), r, &mut scratch);
        assert_eq!(g.first_leg, Some(Axis::Vertical));
        g.update_cursor(Some(&doc), pt(6, 6), r, &mut scratch);
        assert_eq!(g.first_leg, Some(Axis::Vertical));
        let preview = g.preview_wires();
        assert_eq!(
            preview,
            [
                Some(Wire {
                    a: pt(0, 4),
                    b: pt(0, 6),
                }),
                Some(Wire {
                    a: pt(0, 6),
                    b: pt(6, 6),
                }),
            ]
        );

        // Commit and verify committed wires match the preview and connect to the return net.
        let (commit, _) = g.click(&doc, 1, pt(6, 6), r, &mut scratch);
        let commit = commit.expect("clicking destination commits wires");
        assert_eq!(
            commit.command,
            Command::DrawWires(vec![
                Wire {
                    a: pt(0, 4),
                    b: pt(0, 6),
                },
                Wire {
                    a: pt(0, 6),
                    b: pt(6, 6),
                },
            ])
        );
        doc.apply(commit.command).unwrap();
        assert_eq!(
            doc.net_at(pt(-4, 4)),
            doc.net_at(pt(6, 6)),
            "committed branch must stay electrically connected to the return net"
        );
        assert!(
            doc.wires().any(|(_, &w)| w
                == Wire {
                    a: pt(0, 4),
                    b: pt(0, 6)
                }
                || w == Wire {
                    a: pt(0, 6),
                    b: pt(0, 4)
                }),
            "committed vertical departure must start at the chosen branch point (0, 4)"
        );

        // 2. Symmetric horizontal-first check: start on vertical wire at (-6, 0), drift onto
        //    (-6, 1) within snap corridor, then move right to (-2, 1) and down to (-2, 6).
        let mut g = WireGesture::default();
        g.click(&doc, 1, pt(-6, 0), r, &mut scratch);
        g.update_cursor(
            Some(&doc),
            Pt {
                x: -6 * G + G / 3,
                y: G,
            },
            r,
            &mut scratch,
        );
        assert_eq!(g.target_point(), Some(pt(-6, 1)));
        assert_eq!(g.first_leg, None);
        g.update_cursor(Some(&doc), pt(-2, 1), r, &mut scratch);
        assert_eq!(g.first_leg, Some(Axis::Horizontal));
        g.update_cursor(Some(&doc), pt(-2, 6), r, &mut scratch);
        assert_eq!(g.first_leg, Some(Axis::Horizontal));
        assert_eq!(
            g.preview_wires(),
            [
                Some(Wire {
                    a: pt(-6, 0),
                    b: pt(-2, 0),
                }),
                Some(Wire {
                    a: pt(-2, 0),
                    b: pt(-2, 6),
                }),
            ]
        );
    }
}
