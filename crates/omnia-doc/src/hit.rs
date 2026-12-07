//! Indexed nearest-item picking in world nanometres (K14: caller converts 4 px).
//!
//! Doc stores caller-supplied local geometry and maintains the interaction index.

use crate::{Doc, GeomError, ItemId, Orient, Part, Pt, Rect, SHEET_LIMIT_NM};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    pub item: ItemId,
    /// Closest point on the part rectangle, wire segment, or label anchor.
    pub at: Pt,
}

#[inline]
pub(crate) fn part_bounds_at(at: Pt, orient: Orient, local: Rect) -> Result<Rect, GeomError> {
    let limit = i64::from(SHEET_LIMIT_NM);
    if local.is_in_bounds() {
        let min_x = i64::from(local.min.x);
        let min_y = i64::from(local.min.y);
        let max_x = i64::from(local.max.x);
        let max_y = i64::from(local.max.y);
        let (ox0, oy0, ox1, oy1) = match orient.to_raw() & 7 {
            0 => (min_x, min_y, max_x, max_y),
            1 => (-max_y, min_x, -min_y, max_x),
            2 => (-max_x, -max_y, -min_x, -min_y),
            3 => (min_y, -max_x, max_y, -min_x),
            4 => (-max_x, min_y, -min_x, max_y),
            5 => (-max_y, -max_x, -min_y, -min_x),
            6 => (min_x, -max_y, max_x, -min_y),
            _ => (min_y, min_x, max_y, max_x),
        };
        let ax = i64::from(at.x);
        let ay = i64::from(at.y);
        return Rect::new(
            Pt {
                x: (ox0 + ax).clamp(-limit, limit) as i32,
                y: (oy0 + ay).clamp(-limit, limit) as i32,
            },
            Pt {
                x: (ox1 + ax).clamp(-limit, limit) as i32,
                y: (oy1 + ay).clamp(-limit, limit) as i32,
            },
        );
    }
    let oriented = local.checked_reorient_around(orient, Pt::ZERO)?;
    // Doc validates anchors and pins, not art extents. Translate in wide arithmetic
    // before clamping so edge-straddling art cannot invalidate the entire index.
    let translate = |p: Pt| Pt {
        x: (i64::from(p.x) + i64::from(at.x)).clamp(-limit, limit) as i32,
        y: (i64::from(p.y) + i64::from(at.y)).clamp(-limit, limit) as i32,
    };
    Rect::new(translate(oriented.min), translate(oriented.max))
}

#[inline]
pub(crate) fn part_bounds(part: &Part, local: Rect) -> Result<Rect, GeomError> {
    part_bounds_at(part.at, part.orient, local)
}

/// Nearest item in the inclusive Euclidean tolerance. Ties use part, wire, label,
/// then ascending ID. Labels use their anchor until text layout supplies geometry.
/// `scratch` is replaced and reusable; no allocation when its capacity suffices.
pub fn hit_test(doc: &Doc, at: Pt, tolerance: i32, scratch: &mut Vec<ItemId>) -> Option<Hit> {
    assert!(at.is_in_bounds() && tolerance >= 0);
    doc.query(search_area(at, tolerance), scratch);
    scratch
        .iter()
        .filter_map(|&item| {
            let nearest = match item {
                ItemId::Part(id) => closest(at, doc.part_body(id)?),
                ItemId::Wire(id) => {
                    let wire = doc.wire(id)?;
                    closest(at, Rect::from_points(wire.a, wire.b).ok()?)
                }
                ItemId::Label(id) => doc.label(id)?.at,
            };
            let distance = at.distance_sq(nearest);
            (distance <= i64::from(tolerance).pow(2)).then_some((
                distance,
                item_key(item),
                Hit { item, at: nearest },
            ))
        })
        .min_by_key(|&(distance, key, _)| (distance, key))
        .map(|(_, _, hit)| hit)
}

pub(crate) fn item_key(item: ItemId) -> (u8, u32) {
    match item {
        ItemId::Part(id) => (0, id.0),
        ItemId::Wire(id) => (1, id.0),
        ItemId::Label(id) => (2, id.0),
    }
}

pub(crate) fn closest(at: Pt, area: Rect) -> Pt {
    Pt {
        x: at.x.clamp(area.min.x, area.max.x),
        y: at.y.clamp(area.min.y, area.max.y),
    }
}

pub(crate) fn search_area(at: Pt, radius: i32) -> Rect {
    let limit = i64::from(SHEET_LIMIT_NM);
    let coord = |v: i32, delta: i64| (i64::from(v) + delta).clamp(-limit, limit) as i32;
    let r = i64::from(radius);
    Rect {
        min: Pt {
            x: coord(at.x, -r),
            y: coord(at.y, -r),
        },
        max: Pt {
            x: coord(at.x, r),
            y: coord(at.y, r),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Label, Orient, PartId, SymbolId, Wire};
    use proptest::prelude::*;

    fn bounds(_: SymbolId) -> Rect {
        Rect::from_points(Pt { x: -101, y: -203 }, Pt { x: 307, y: 409 }).unwrap()
    }

    proptest! {
        #[test]
        fn indexed_matches_independent_brute_force_and_snap_inv9(
            mut items in prop::collection::vec((-999_999_000i32..=999_999_000, -999_999_000i32..=999_999_000, 0u8..8), 1..80),
            overlaps in prop::collection::vec((-100i32..=100, -100i32..=100, 0u8..8), 1..30),
            x in -SHEET_LIMIT_NM..=SHEET_LIMIT_NM,
            y in -SHEET_LIMIT_NM..=SHEET_LIMIT_NM,
            tolerance in 0i32..=SHEET_LIMIT_NM,
            grid in 1i32..=i32::MAX,
            pick in any::<usize>(),
            dx in -500i32..=500,
            dy in -500i32..=500,
            boundary_step in 1i32..=100,
        ) {
            // Retain full-sheet coverage and also force cross-item overlaps.
            items.extend(overlaps);
            let mut doc = Doc::new();
            let mut oracle = Vec::new();
            for &(x, y, o) in &items {
                let orient = Orient::ALL[o as usize];
                let at = Pt { x, y };
                let part = Part { symbol: SymbolId(0), at, orient, designator: "R".into(), value: "".into() };
                let id = doc.insert_part(part, &[Pt { x: 700, y: 0 }, Pt::ZERO], bounds(SymbolId(0))).unwrap();
                // Independent transform of all four corners (not part_bounds).
                let corners: Vec<_> = [-101, 307].into_iter().flat_map(|cx| [-203, 409].into_iter().map(move |cy| {
                    let cx = if o >= 4 { -cx } else { cx };
                    let (tx, ty) = match o % 4 { 0 => (cx, cy), 1 => (-cy, cx), 2 => (-cx, -cy), _ => (cy, -cx) };
                    Pt { x: x + tx, y: y + ty }
                })).collect();
                oracle.push((ItemId::Part(id), Rect { min: Pt { x: corners.iter().map(|p| p.x).min().unwrap(), y: corners.iter().map(|p| p.y).min().unwrap() }, max: Pt { x: corners.iter().map(|p| p.x).max().unwrap(), y: corners.iter().map(|p| p.y).max().unwrap() } }));
                let b = if o % 2 == 0 { Pt { x: -x, y } } else { Pt { x, y: -y } };
                if at != b {
                    let id = doc.insert_wire(Wire { a: at, b }).unwrap();
                    oracle.push((ItemId::Wire(id), Rect::from_points(at, b).unwrap()));
                }
                let id = doc.insert_label(Label { at, text: "net".into() }).unwrap();
                oracle.push((ItemId::Label(id), Rect::new(at, at).unwrap()));
            }
            let mut scratch = Vec::new();
            let chosen = items[pick % items.len()];
            // Probe just beyond the rightmost item. Nothing else can be closer,
            // so the nearest distance is exactly boundary_step (not merely the
            // distance to an item hidden behind a nearer overlapping body).
            let rightmost = oracle.iter().max_by_key(|(_, area)| area.max.x).unwrap().1;
            let boundary = Pt { x: rightmost.max.x + boundary_step, y: ((i64::from(rightmost.min.y) + i64::from(rightmost.max.y)) / 2) as i32 };
            for (at, tolerance) in [
                (Pt { x, y }, tolerance),
                (Pt { x: chosen.0 + dx, y: chosen.1 + dy }, tolerance),
                (boundary, boundary_step),
                (boundary, boundary_step - 1),
            ] {
                let expected = oracle.iter().filter_map(|&(item, area)| {
                    let q = Pt { x: at.x.max(area.min.x).min(area.max.x), y: at.y.max(area.min.y).min(area.max.y) };
                    let dx = i128::from(at.x) - i128::from(q.x);
                    let dy = i128::from(at.y) - i128::from(q.y);
                    let d = dx * dx + dy * dy;
                    (d <= i128::from(tolerance).pow(2)).then_some((d, item_key(item), Hit { item, at: q }))
                }).min_by_key(|&(d, key, _)| (d, key)).map(|(_, _, h)| h);
                prop_assert_eq!(hit_test(&doc, at, tolerance, &mut scratch), expected);
                // INV9 as reworded by the owner decision of 2026-11-16 ("radius wins"):
                // an owner-approved change of the invariant; the ranges are unchanged.
                crate::snap::oracle::assert_inv9(&doc, at, grid, tolerance, &mut scratch)?;
            }
            // Pin outside the symbol rectangle must still be indexed for snapping.
            let pin = doc.pins(PartId(0)).unwrap()[0];
            prop_assert!(matches!(crate::snap(&doc, pin, grid, 0, &mut scratch), crate::Snap::Pin { .. }), "exact pin must snap to pin");
        }
    }

    #[test]
    fn art_crossing_sheet_edges_remains_indexable_pickable_and_snappable() {
        let mut scratch = Vec::new();
        for x in [-SHEET_LIMIT_NM, 0, SHEET_LIMIT_NM] {
            for y in [-SHEET_LIMIT_NM, 0, SHEET_LIMIT_NM] {
                if x == 0 && y == 0 {
                    continue;
                }
                for orient in Orient::ALL {
                    let at = Pt { x, y };
                    let doc = Doc::from_items(
                        [(
                            Part {
                                symbol: SymbolId(0),
                                at,
                                orient,
                                designator: "edge".into(),
                                value: "".into(),
                            },
                            vec![Pt::ZERO],
                            bounds(SymbolId(0)),
                        )],
                        [],
                        [Label {
                            at: Pt::ZERO,
                            text: "unrelated".into(),
                        }],
                    )
                    .unwrap();
                    // Independent corner-by-corner translation/clamping reference.
                    let corners: Vec<_> = [-101, 307]
                        .into_iter()
                        .flat_map(|cx| {
                            [-203, 409].into_iter().map(move |cy| {
                                let offset = orient.apply(Pt { x: cx, y: cy });
                                Pt {
                                    x: (x + offset.x).clamp(-SHEET_LIMIT_NM, SHEET_LIMIT_NM),
                                    y: (y + offset.y).clamp(-SHEET_LIMIT_NM, SHEET_LIMIT_NM),
                                }
                            })
                        })
                        .collect();
                    let expected = Rect {
                        min: Pt {
                            x: corners.iter().map(|p| p.x).min().unwrap(),
                            y: corners.iter().map(|p| p.y).min().unwrap(),
                        },
                        max: Pt {
                            x: corners.iter().map(|p| p.x).max().unwrap(),
                            y: corners.iter().map(|p| p.y).max().unwrap(),
                        },
                    };
                    let mut found = Vec::new();
                    doc.query(
                        Rect::new(
                            Pt {
                                x: -SHEET_LIMIT_NM,
                                y: -SHEET_LIMIT_NM,
                            },
                            Pt {
                                x: SHEET_LIMIT_NM,
                                y: SHEET_LIMIT_NM,
                            },
                        )
                        .unwrap(),
                        &mut found,
                    );
                    assert_eq!(found.len(), 2);
                    assert_eq!(doc.part_body(PartId(0)), Some(expected));
                    for point in [at, expected.center()] {
                        assert_eq!(
                            hit_test(&doc, point, 0, &mut scratch),
                            Some(Hit {
                                item: ItemId::Part(PartId(0)),
                                at: point
                            })
                        );
                    }
                    let near_pin = Pt {
                        x: x - x.signum() * 3,
                        y: y - y.signum() * 4,
                    };
                    let snapped = crate::snap(&doc, near_pin, 10, 5, &mut scratch);
                    assert_eq!(
                        snapped,
                        crate::Snap::Pin {
                            part: PartId(0),
                            pin: 0,
                            at
                        }
                    );
                    assert_eq!(
                        crate::snap(&doc, snapped.at(), 10, 5, &mut scratch),
                        snapped
                    );
                    assert_eq!(
                        hit_test(&doc, Pt::ZERO, 0, &mut scratch).unwrap().item,
                        ItemId::Label(crate::LabelId(0))
                    );
                }
            }
        }
    }

    #[test]
    fn inclusive_circle_body_distance_and_deterministic_ties() {
        let doc = Doc::from_items(
            [(
                Part {
                    symbol: SymbolId(0),
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: "R1".into(),
                    value: "".into(),
                },
                vec![Pt { x: 100, y: 100 }],
                Rect::new(Pt::ZERO, Pt { x: 10, y: 10 }).unwrap(),
            )],
            [Wire {
                a: Pt::ZERO,
                b: Pt { x: 10, y: 0 },
            }],
            [
                Label {
                    at: Pt::ZERO,
                    text: "A".into(),
                },
                Label {
                    at: Pt::ZERO,
                    text: "B".into(),
                },
            ],
        )
        .unwrap();
        let mut scratch = Vec::new();
        assert_eq!(
            hit_test(&doc, Pt::ZERO, 0, &mut scratch).unwrap().item,
            ItemId::Part(PartId(0))
        );
        assert_eq!(
            hit_test(&doc, Pt { x: 5, y: 5 }, 0, &mut scratch)
                .unwrap()
                .at,
            Pt { x: 5, y: 5 }
        );
        let corner = Pt { x: 13, y: 14 };
        assert_eq!(
            hit_test(&doc, corner, 5, &mut scratch),
            Some(Hit {
                item: ItemId::Part(PartId(0)),
                at: Pt { x: 10, y: 10 }
            })
        );
        assert_eq!(hit_test(&doc, corner, 4, &mut scratch), None);
        // Indexed pin envelopes must not enlarge the part's pickable body.
        assert_eq!(hit_test(&doc, Pt { x: 100, y: 100 }, 0, &mut scratch), None);
    }

    #[test]
    fn removed_slots_and_sheet_edges() {
        let mut doc = Doc::new();
        let gone = doc
            .insert_label(Label {
                at: Pt::ZERO,
                text: "gone".into(),
            })
            .unwrap();
        doc.remove_label(gone);
        let at = Pt {
            x: SHEET_LIMIT_NM,
            y: -SHEET_LIMIT_NM,
        };
        let live = doc
            .insert_label(Label {
                at,
                text: "live".into(),
            })
            .unwrap();
        assert_eq!(doc.labels().map(|(id, _)| id).collect::<Vec<_>>(), [live]);
        assert_eq!(doc.pins(PartId(0)), None);
        let mut scratch = Vec::new();
        assert_eq!(
            hit_test(&doc, at, i32::MAX, &mut scratch),
            Some(Hit {
                item: ItemId::Label(live),
                at
            })
        );
        assert_eq!(hit_test(&doc, Pt::ZERO, 0, &mut scratch), None);
    }

    #[test]
    fn part_bounds_at_fast_path_matches_checked_reorient_across_all_orients() {
        let local = Rect::new(Pt { x: -101, y: -203 }, Pt { x: 307, y: 409 }).unwrap();
        let limit = i64::from(SHEET_LIMIT_NM);
        for at in [
            Pt::ZERO,
            Pt {
                x: 123_456,
                y: -654_321,
            },
            Pt {
                x: SHEET_LIMIT_NM,
                y: -SHEET_LIMIT_NM,
            },
            Pt {
                x: -SHEET_LIMIT_NM,
                y: SHEET_LIMIT_NM,
            },
        ] {
            for orient in Orient::ALL {
                let oriented = local.checked_reorient_around(orient, Pt::ZERO).unwrap();
                let expected = Rect::new(
                    Pt {
                        x: (i64::from(oriented.min.x) + i64::from(at.x)).clamp(-limit, limit)
                            as i32,
                        y: (i64::from(oriented.min.y) + i64::from(at.y)).clamp(-limit, limit)
                            as i32,
                    },
                    Pt {
                        x: (i64::from(oriented.max.x) + i64::from(at.x)).clamp(-limit, limit)
                            as i32,
                        y: (i64::from(oriented.max.y) + i64::from(at.y)).clamp(-limit, limit)
                            as i32,
                    },
                )
                .unwrap();
                assert_eq!(part_bounds_at(at, orient, local).unwrap(), expected);
            }
        }
        let inverted = Rect {
            min: Pt { x: 10, y: 0 },
            max: Pt { x: 0, y: 10 },
        };
        assert_eq!(
            part_bounds_at(Pt::ZERO, Orient::IDENTITY, inverted).unwrap(),
            Rect::new(Pt { x: 0, y: 0 }, Pt { x: 10, y: 10 }).unwrap()
        );
        let invalid = Rect {
            min: Pt { x: i32::MIN, y: 0 },
            max: Pt { x: 10, y: 10 },
        };
        assert!(part_bounds_at(Pt::ZERO, Orient::ROT_90, invalid).is_err());
    }
}
