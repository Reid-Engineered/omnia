//! D4: normalize wire orientation and choose the stroke in whole device pixels.
//!
//! Optional wire hops are visual bridges at perpendicular wire crossings. The document and
//! connectivity are untouched: a crossing still never connects (INV2).

use crate::{
    camera::Camera,
    snap_px::{device_rect, round_device, stroke_device_px_ties_even, to_device},
};
use gpui::{Bounds, Pixels};
use omnia_doc::{GRID_NM, Pt, Wire};

/// K5 wire stroke width in world nanometres (2.0 px at 100% zoom, matching `symbols.rs`).
pub(crate) const WIDTH_NM: f64 = 254_000.0;
/// WK11: hop radius in world nanometres (`GRID_NM / 2`, 10 logical px at 100% zoom).
pub(crate) const HOP_RADIUS_NM: i32 = GRID_NM / 2;
/// A hop smaller than half the WK11 radius is left as a plain crossing.
const MIN_HOP_RADIUS_NM: i32 = HOP_RADIUS_NM / 2;

const _: () = assert!(GRID_NM % 2 == 0);
const _: () = assert!(HOP_RADIUS_NM > 0);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Segment {
    vertical: bool,
    line: i32,
    start: i32,
    end: i32,
}

impl From<Wire> for Segment {
    fn from(wire: Wire) -> Self {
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
}

impl Segment {
    pub(super) fn merge(&mut self, next: Self) -> bool {
        if self.vertical != next.vertical || self.line != next.line || next.start > self.end {
            return false;
        }
        self.end = self.end.max(next.end);
        true
    }

    /// On-screen length of this run in logical pixels (D4, INV8).
    pub(super) fn length_px(self, camera: &Camera) -> f64 {
        (i64::from(self.end) - i64::from(self.start)) as f64 * camera.scale()
    }

    pub(super) fn bounds(self, camera: &Camera, sf: f32, width: u32) -> Bounds<Pixels> {
        let point = |along| {
            if self.vertical {
                Pt {
                    x: self.line,
                    y: along,
                }
            } else {
                Pt {
                    x: along,
                    y: self.line,
                }
            }
        };
        let start = camera.world_to_screen(point(self.start));
        let end = camera.world_to_screen(point(self.end));
        let stroke_start = |axis| round_device(to_device(axis, sf) - f64::from(width) / 2.0);
        let snap = |axis| round_device(to_device(axis, sf));
        // Square caps cover bends and keep a segment visible even if both ends snap
        // to the same pixel. Overlap cannot change the opaque ink's coverage.
        let cap = f64::from(width / 2);
        if self.vertical {
            let length = (snap(end.y) - snap(start.y)) as u32;
            device_rect(
                stroke_start(start.x),
                snap(start.y) - cap,
                width,
                length.saturating_add(width),
                sf,
            )
        } else {
            let length = (snap(end.x) - snap(start.x)) as u32;
            device_rect(
                snap(start.x) - cap,
                stroke_start(start.y),
                length.saturating_add(width),
                width,
                sf,
            )
        }
    }
}

pub(crate) fn width(camera: &Camera, sf: f32) -> u32 {
    stroke_device_px_ties_even(WIDTH_NM * camera.scale(), sf)
}

// Keep world coordinates so every frame still uses the current camera and stroke.
// Compare geometry in stable wire-id order, including edits that reuse a wire id.
#[derive(Debug, Default)]
pub(super) struct MergedSegments {
    source: Vec<Segment>,
    runs: Vec<Segment>,
}

impl MergedSegments {
    pub(super) fn visible(
        &mut self,
        segments: impl Iterator<Item = Segment> + Clone,
    ) -> &[Segment] {
        if !segments.clone().eq(self.source.iter().copied()) {
            self.source.clear();
            self.source.extend(segments);
            self.runs.clone_from(&self.source);
            self.runs.sort_unstable();
            self.runs.dedup_by(|next, current| current.merge(*next));
        }
        &self.runs
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SweepEvent {
    y: i32,
    kind: u8,
    seg: u32,
}

// At the same y: remove ending verticals before queries, and insert starting verticals
// after queries, so only strictly interior crossings are reported.
const EVENT_END: u8 = 0;
const EVENT_QUERY: u8 = 1;
const EVENT_START: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ActiveVertical {
    x: i32,
    seg: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Crossing {
    vertical: usize,
    y: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HopSpan {
    segment: usize,
    at: i32,
    radius: i32,
}

/// One hop as drawn this frame, in world coordinates (`WK11`). The overlay reads these so a
/// highlighted wire bridges exactly where the sheet does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct DrawnHop {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) radius: i32,
}

/// The hops the sheet drew in its last paint, sorted by line then position (`WK11`). Retained
/// across frames, so publishing them allocates nothing once warm (B10).
#[derive(Debug, Default)]
pub(crate) struct HopIndex {
    hops: Vec<DrawnHop>,
}

impl HopIndex {
    pub(super) fn clear(&mut self) {
        self.hops.clear();
    }

    pub(super) fn push(&mut self, hop: DrawnHop) {
        self.hops.push(hop);
    }

    pub(super) fn finish(&mut self) {
        self.hops.sort_unstable();
    }

    /// The drawn hops strictly inside the vertical span `start..end` on line `x`, in order.
    #[cfg(test)]
    pub(crate) fn on_vertical(&self, x: i32, start: i32, end: i32) -> &[DrawnHop] {
        let first = self.hops.partition_point(|h| (h.x, h.y) <= (x, start));
        let last = self.hops.partition_point(|h| (h.x, h.y) < (x, end));
        &self.hops[first..last.max(first)]
    }

    /// The drawn hops on lines `x0..=x1`, sorted by line then position.
    pub(crate) fn in_columns(&self, x0: i32, x1: i32) -> &[DrawnHop] {
        let first = self.hops.partition_point(|h| h.x < x0);
        let last = self.hops.partition_point(|h| h.x <= x1);
        &self.hops[first..last.max(first)]
    }
}

/// One visual output of the hop layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HopMark {
    Segment(Segment),
    Hop { at: Pt, radius: i32 },
}

/// Computes visual bridge spans for one frame's drawable wire segments.
///
/// All buffers are retained across frames so paint stays allocation-free once warm (B10,
/// INV7). A vertical segment bridges over a horizontal segment only when both interiors meet
/// strictly; endpoints, junctions and touching segments never hop.
#[derive(Debug, Default)]
pub(super) struct Hops {
    drawn: Vec<Segment>,
    /// Points where wires connect: every wire end in view (`WD13`). A crossing there is a
    /// junction, never a hop, and no hop may reach one.
    connections: Vec<(i32, i32)>,
    events: Vec<SweepEvent>,
    active: Vec<ActiveVertical>,
    crossings: Vec<Crossing>,
    spans: Vec<HopSpan>,
}

impl Hops {
    /// Rebuilds the hop layout from the segments that will be drawn this frame.
    ///
    /// `connections` are the points where wires connect (every wire end in view). Drawn
    /// segments may be merged runs that pass through such a point, so a crossing at one is a
    /// junction and is never bridged, and a hop's radius stops short of any on its line (WD13).
    pub(super) fn layout(
        &mut self,
        segments: impl Iterator<Item = Segment>,
        connections: impl Iterator<Item = Pt>,
    ) {
        self.drawn.clear();
        self.drawn.extend(segments);
        self.spans.clear();
        if self.drawn.len() < 2
            || !self.drawn.iter().any(|s| s.vertical)
            || self.drawn.iter().all(|s| s.vertical)
        {
            return;
        }
        self.connections.clear();
        self.connections.extend(connections.map(|p| (p.x, p.y)));
        self.connections.sort_unstable();
        self.connections.dedup();

        self.events.clear();
        for (index, segment) in self.drawn.iter().copied().enumerate() {
            let seg = index as u32;
            if segment.start >= segment.end {
                continue;
            }
            if segment.vertical {
                self.events.push(SweepEvent {
                    y: segment.start,
                    kind: EVENT_START,
                    seg,
                });
                self.events.push(SweepEvent {
                    y: segment.end,
                    kind: EVENT_END,
                    seg,
                });
            } else {
                self.events.push(SweepEvent {
                    y: segment.line,
                    kind: EVENT_QUERY,
                    seg,
                });
            }
        }
        self.events
            .sort_unstable_by_key(|event| (event.y, event.kind, event.seg));

        self.crossings.clear();
        self.active.clear();
        for event in self.events.iter().copied() {
            let segment = self.drawn[event.seg as usize];
            match event.kind {
                EVENT_START => {
                    let entry = ActiveVertical {
                        x: segment.line,
                        seg: event.seg,
                    };
                    let pos = self
                        .active
                        .binary_search_by_key(&(entry.x, entry.seg), |a| (a.x, a.seg))
                        .unwrap_or_else(|pos| pos);
                    self.active.insert(pos, entry);
                }
                EVENT_END => {
                    let key = (segment.line, event.seg);
                    if let Ok(pos) = self.active.binary_search_by_key(&key, |a| (a.x, a.seg)) {
                        self.active.remove(pos);
                    }
                }
                EVENT_QUERY => {
                    let first = self.active.partition_point(|a| a.x <= segment.start);
                    let last = self.active.partition_point(|a| a.x < segment.end);
                    for active in &self.active[first..last] {
                        self.crossings.push(Crossing {
                            vertical: active.seg as usize,
                            y: event.y,
                        });
                    }
                }
                _ => {}
            }
        }

        self.crossings.sort_unstable_by_key(|c| (c.vertical, c.y));
        self.crossings.dedup();

        let mut i = 0;
        while i < self.crossings.len() {
            let vertical = self.crossings[i].vertical;
            let segment = self.drawn[vertical];
            let mut j = i + 1;
            while j < self.crossings.len() && self.crossings[j].vertical == vertical {
                j += 1;
            }
            for k in i..j {
                let y = self.crossings[k].y;
                if self.connections.binary_search(&(segment.line, y)).is_ok() {
                    continue;
                }
                let mut available = (y - segment.start).min(segment.end - y);
                available = available.min(self.clearance_to_connection(segment.line, y));
                if k > i {
                    available = available.min((y - self.crossings[k - 1].y) / 2);
                }
                if k + 1 < j {
                    available = available.min((self.crossings[k + 1].y - y) / 2);
                }
                let radius = available.min(HOP_RADIUS_NM);
                if radius >= MIN_HOP_RADIUS_NM {
                    self.spans.push(HopSpan {
                        segment: vertical,
                        at: y,
                        radius,
                    });
                }
            }
            i = j;
        }
    }

    /// Segments the last layout considered; zero when the sweep was skipped.
    #[cfg(test)]
    pub(super) fn laid_out(&self) -> usize {
        self.drawn.len()
    }

    /// Distance from `(x, y)` to the nearest connection on vertical line `x`, or `i32::MAX`.
    fn clearance_to_connection(&self, x: i32, y: i32) -> i32 {
        let pos = self.connections.partition_point(|&c| c < (x, y));
        let mut clearance = i32::MAX;
        if let Some(&(cx, cy)) = self.connections.get(pos)
            && cx == x
        {
            clearance = clearance.min(cy.saturating_sub(y));
        }
        if let Some(&(cx, cy)) = pos.checked_sub(1).and_then(|p| self.connections.get(p))
            && cx == x
        {
            clearance = clearance.min(y.saturating_sub(cy));
        }
        clearance
    }

    /// Emits each drawable straight piece and each hop in deterministic visual order.
    ///
    /// `min_radius_nm` applies the LOD floor: a hop smaller than this stays a plain straight
    /// wire so far-zoom views do not draw sub-pixel bumps.
    pub(super) fn visit(&self, min_radius_nm: i32, mut on_mark: impl FnMut(HopMark)) {
        let mut span_index = 0;
        for (index, segment) in self.drawn.iter().copied().enumerate() {
            while span_index < self.spans.len() && self.spans[span_index].segment < index {
                span_index += 1;
            }
            if !segment.vertical {
                on_mark(HopMark::Segment(segment));
                continue;
            }
            let mut cursor = segment.start;
            let mut k = span_index;
            while k < self.spans.len() && self.spans[k].segment == index {
                let hop = self.spans[k];
                if hop.radius >= min_radius_nm {
                    let before = hop.at - hop.radius;
                    if before > cursor {
                        on_mark(HopMark::Segment(Segment {
                            vertical: true,
                            line: segment.line,
                            start: cursor,
                            end: before,
                        }));
                    }
                    on_mark(HopMark::Hop {
                        at: Pt {
                            x: segment.line,
                            y: hop.at,
                        },
                        radius: hop.radius,
                    });
                    cursor = hop.at + hop.radius;
                }
                k += 1;
            }
            span_index = k;
            if segment.end > cursor {
                on_mark(HopMark::Segment(Segment {
                    vertical: true,
                    line: segment.line,
                    start: cursor,
                    end: segment.end,
                }));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn horizontal(line: i32, start: i32, end: i32) -> Segment {
        Segment {
            vertical: false,
            line,
            start,
            end,
        }
    }

    fn vertical(line: i32, start: i32, end: i32) -> Segment {
        Segment {
            vertical: true,
            line,
            start,
            end,
        }
    }

    fn hop_at(x: i32, y: i32) -> Pt {
        Pt { x, y }
    }

    fn ends(segments: &[Segment]) -> Vec<Pt> {
        segments
            .iter()
            .flat_map(|s| {
                let at = |along| {
                    if s.vertical {
                        Pt {
                            x: s.line,
                            y: along,
                        }
                    } else {
                        Pt {
                            x: along,
                            y: s.line,
                        }
                    }
                };
                [at(s.start), at(s.end)]
            })
            .collect()
    }

    /// Lays out `segments` with their own ends as the connection points, as the sheet does.
    fn lay(hops: &mut Hops, segments: &[Segment]) {
        hops.layout(segments.iter().copied(), ends(segments).into_iter());
    }

    #[test]
    fn k5_wire_stroke_matches_symbol_stroke() {
        assert_eq!(WIDTH_NM, super::super::symbols::SYMBOL_STROKE_NM);
        let cam_100 = Camera::new(Pt::ZERO, 1.0, Bounds::default());
        assert_eq!(width(&cam_100, 1.0), 2);
        assert_eq!(width(&cam_100, 1.25), 2);
        assert_eq!(width(&cam_100, 1.5), 3);
        assert_eq!(width(&cam_100, 1.75), 4);
        assert_eq!(width(&cam_100, 2.0), 4);
        let cam_3200 = Camera::new(Pt::ZERO, 32.0, Bounds::default());
        assert_eq!(width(&cam_3200, 1.0), 64);
        assert_eq!(width(&cam_3200, 1.25), 80);
        assert_eq!(width(&cam_3200, 1.5), 96);
    }

    #[test]
    fn d4_visible_runs_follow_geometry_and_view_changes() {
        let segment = |start, end| Segment {
            vertical: false,
            line: 0,
            start,
            end,
        };
        let mut cache = MergedSegments::default();
        let input = [segment(2, 3), segment(0, 1), segment(1, 2)];
        for _ in 0..2 {
            assert_eq!(cache.visible(input.into_iter()), &[segment(0, 3)]);
        }
        let edited = [segment(2, 3), segment(0, 1), segment(5, 6)];
        assert_eq!(
            cache.visible(edited.into_iter()),
            &[edited[1], edited[0], edited[2]]
        );
        assert_eq!(cache.visible(input[..1].iter().copied()), &input[..1]);
        assert!(cache.visible(std::iter::empty()).is_empty());
    }

    #[test]
    fn hops_bridge_strict_interior_crossings_and_ignore_endpoints() {
        let mut hops = Hops::default();
        let g = GRID_NM;
        let crossing = horizontal(10 * g, 0, 20 * g);
        let bridged = vertical(10 * g, -20 * g, 30 * g);
        let touch_end = vertical(5 * g, 10 * g, 30 * g);
        let touch_start = vertical(15 * g, -20 * g, 10 * g);
        lay(&mut hops, &[crossing, bridged, touch_end, touch_start]);
        let mut pieces = Vec::new();
        let mut arcs = Vec::new();
        hops.visit(0, |mark| match mark {
            HopMark::Segment(segment) => pieces.push(segment),
            HopMark::Hop { at, radius } => arcs.push((at, radius)),
        });
        assert_eq!(arcs, vec![(hop_at(10 * g, 10 * g), HOP_RADIUS_NM)]);
        assert!(pieces.contains(&horizontal(10 * g, 0, 20 * g)));
        assert!(pieces.contains(&vertical(5 * g, 10 * g, 30 * g)));
        assert!(pieces.contains(&vertical(15 * g, -20 * g, 10 * g)));
        assert!(pieces.contains(&vertical(10 * g, -20 * g, 10 * g - HOP_RADIUS_NM)));
        assert!(pieces.contains(&vertical(10 * g, 10 * g + HOP_RADIUS_NM, 30 * g)));
        assert!(!pieces.contains(&bridged));
    }

    #[test]
    fn hops_shrink_between_neighbours_and_respect_minimum_and_lod() {
        let mut hops = Hops::default();
        let near = 1_500_000;
        let g = GRID_NM;
        lay(
            &mut hops,
            &[
                horizontal(0, -10 * g, 10 * g),
                horizontal(near, -10 * g, 10 * g),
                vertical(0, -5 * g, 5 * g),
            ],
        );
        let mut arcs = Vec::new();
        hops.visit(0, |mark| {
            if let HopMark::Hop { at, radius } = mark {
                arcs.push((at.y, radius));
            }
        });
        assert_eq!(arcs.len(), 2);
        assert_eq!(arcs[0].1, near / 2);
        assert_eq!(arcs[1].1, near / 2);

        // A hop below the minimum radius stays straight.
        let mut crowded = Hops::default();
        lay(
            &mut crowded,
            &[horizontal(1, -10 * g, 10 * g), vertical(0, 0, 10 * g)],
        );
        let mut pieces = Vec::new();
        crowded.visit(0, |mark| match mark {
            HopMark::Segment(s) => pieces.push(s),
            HopMark::Hop { .. } => panic!("no hop"),
        });
        assert_eq!(
            pieces,
            vec![horizontal(1, -10 * g, 10 * g), vertical(0, 0, 10 * g)]
        );

        // The LOD floor suppresses the hop without splitting the wire.
        let mut lod = Hops::default();
        lay(
            &mut lod,
            &[horizontal(0, -g, g), vertical(0, -2 * g, 2 * g)],
        );
        let mut pieces = Vec::new();
        lod.visit(HOP_RADIUS_NM + 1, |mark| match mark {
            HopMark::Segment(s) => pieces.push(s),
            HopMark::Hop { .. } => panic!("LOD must hide the hop"),
        });
        assert!(pieces.contains(&vertical(0, -2 * g, 2 * g)));
    }

    #[test]
    fn hops_are_deterministic_under_segment_order() {
        let g = GRID_NM;
        let input = [
            horizontal(10 * g, 0, 20 * g),
            vertical(10 * g, -20 * g, 30 * g),
            horizontal(-5 * g, 0, 20 * g),
            vertical(5 * g, -20 * g, 30 * g),
        ];
        let collect = |segments: &[Segment]| {
            let mut hops = Hops::default();
            lay(&mut hops, segments);
            let mut arcs = Vec::new();
            hops.visit(0, |mark| {
                if let HopMark::Hop { at, radius } = mark {
                    arcs.push((at.x, at.y, radius));
                }
            });
            arcs.sort_unstable();
            arcs
        };
        let forward = collect(&input);
        let mut reversed = input;
        reversed.reverse();
        assert_eq!(forward, collect(&reversed));
        assert_eq!(forward.len(), 4);
    }

    fn hop_marks(hops: &Hops) -> Vec<(i32, i32, i32)> {
        let mut arcs = Vec::new();
        hops.visit(0, |mark| {
            if let HopMark::Hop { at, radius } = mark {
                arcs.push((at.x, at.y, radius));
            }
        });
        arcs.sort_unstable();
        arcs
    }

    /// WD13: four legs that end at one junction merge into two crossing runs at far zoom. The
    /// merged runs cross where the legs connect, so the junction must not become a hop.
    #[test]
    fn wd13_merged_runs_through_a_junction_never_hop() {
        let g = GRID_NM;
        let legs = [
            horizontal(0, -10 * g, 0),
            horizontal(0, 0, 10 * g),
            vertical(0, -10 * g, 0),
            vertical(0, 0, 10 * g),
        ];
        let mut runs = MergedSegments::default();
        let merged = runs.visible(legs.iter().copied()).to_vec();
        assert_eq!(
            merged,
            vec![horizontal(0, -10 * g, 10 * g), vertical(0, -10 * g, 10 * g)]
        );
        let mut hops = Hops::default();
        hops.layout(merged.iter().copied(), ends(&legs).into_iter());
        assert!(hop_marks(&hops).is_empty(), "a junction is not a hop");
    }

    /// WD13: a hop stops short of a connection on its own line, even inside a merged run.
    #[test]
    fn wd13_hop_radius_stops_at_a_connection_on_its_line() {
        let g = GRID_NM;
        let gap = HOP_RADIUS_NM * 3 / 4;
        // The vertical run is two wires meeting at (0, gap); a horizontal crosses at y = 0.
        let wires = [
            horizontal(0, -10 * g, 10 * g),
            vertical(0, -10 * g, gap),
            vertical(0, gap, 10 * g),
        ];
        let mut runs = MergedSegments::default();
        let merged = runs.visible(wires.iter().copied()).to_vec();
        let mut hops = Hops::default();
        hops.layout(merged.iter().copied(), ends(&wires).into_iter());
        assert_eq!(hop_marks(&hops), vec![(0, 0, gap)]);
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

        /// WK11, WD13, determinism: for generated grid wires, the hops do not depend on input
        /// order, never sit on a connection, and never reach one on their own line.
        #[test]
        fn wk11_wd13_hops_are_order_free_and_clear_of_connections(
            raw in proptest::collection::vec(
                (proptest::bool::ANY, -6i32..6, -6i32..6, 1i32..8),
                2..24,
            ),
            rotate in 0usize..24,
        ) {
            let g = GRID_NM;
            let segments: Vec<Segment> = raw
                .iter()
                .map(|&(vertical, line, start, len)| Segment {
                    vertical,
                    line: line * g,
                    start: start * g,
                    end: (start + len) * g,
                })
                .collect();
            let connections = ends(&segments);
            let mut a = Hops::default();
            a.layout(segments.iter().copied(), connections.iter().copied());
            let mut shuffled = segments.clone();
            shuffled.reverse();
            let n = shuffled.len();
            shuffled.rotate_left(rotate % n);
            let mut b = Hops::default();
            b.layout(shuffled.iter().copied(), connections.iter().rev().copied());
            let forward = hop_marks(&a);
            proptest::prop_assert_eq!(&forward, &hop_marks(&b));
            for &(x, y, radius) in &forward {
                for c in &connections {
                    proptest::prop_assert!(!(c.x == x && c.y == y), "hop on a connection");
                    if c.x == x {
                        proptest::prop_assert!((c.y - y).abs() >= radius, "hop reaches a connection");
                    }
                }
            }
        }
    }
}
