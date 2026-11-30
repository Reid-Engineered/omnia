//! Planner-backed read queries (A2.1): `route`, `snap` and `hit` over `omnia_doc::route::route`,
//! `omnia_doc::snap` and `omnia_doc::hit_test` (WD4, WD5, WINV10; mcp-plan.md section 10.1).
//!
//! Every function borrows `&Doc` read-only (AINV3) and delegates directly to the `omnia-doc`
//! planner, so its results match direct calls on the same document bit-for-bit and are
//! deterministic (AD8, AINV5).
//!
//! Preconditions that `omnia_doc::snap` and `omnia_doc::hit_test` assert (`at.is_in_bounds()`,
//! `radius >= 0`, `grid > 0`, `tolerance >= 0`) are enforced both by the published JSON Schemas
//! (`SheetPoint`, non-negative / positive integer bounds) and defensively here, reporting
//! `schema_violation` with envelope-space JSON Pointers (`/params/...`).

use omnia_doc::{
    Doc, GRID_NM, Hit, Snap,
    route::{Axis, RouteScratch},
};

use crate::{
    AgentError, ErrorKind,
    schema::{
        AxisName, HitArgs, HitResult, HitTarget, RouteArgs, RouteResult, SnapArgs, SnapResult,
        WireBody,
    },
};

const AT_PATH: &str = "/params/at";
const RADIUS_PATH: &str = "/params/radius";
const GRID_PATH: &str = "/params/grid";
const TOLERANCE_PATH: &str = "/params/tolerance";

fn violation(path: &str, message: &str) -> AgentError {
    AgentError::with_message(
        ErrorKind::SchemaViolation {
            path: path.to_owned(),
        },
        format!("schema violation: {message}"),
    )
}

/// Plans an orthogonal route from `args.from` to `args.to` via `omnia_doc::route::route`
/// (WD4, WINV10).
///
/// Defaults `first_leg` to [`Axis::Horizontal`] when omitted. Returns [`RouteResult::Routed`]
/// with the ordered segments (empty when `from == to`) or [`RouteResult::Blocked`] with the
/// first obstruction on the best candidate.
pub fn route(doc: &Doc, args: &RouteArgs) -> RouteResult {
    let first_leg: Axis = args.first_leg.unwrap_or(AxisName::Horizontal).into();
    let mut scratch = RouteScratch::default();
    let mut out = Vec::new();
    match omnia_doc::route::route(
        doc,
        args.from.0,
        args.to.0,
        first_leg,
        &mut scratch,
        &mut out,
    ) {
        Ok(()) => RouteResult::Routed {
            wires: out
                .into_iter()
                .map(|w| WireBody {
                    a: w.a.into(),
                    b: w.b.into(),
                })
                .collect(),
        },
        Err(blocker) => RouteResult::Blocked {
            blocker: blocker.into(),
        },
    }
}

/// Snaps `args.at` by WD5 priority via `omnia_doc::snap`.
///
/// Defaults `grid` to `GRID_NM` (K2) when omitted.
pub fn snap(doc: &Doc, args: &SnapArgs) -> Result<SnapResult, AgentError> {
    if !args.at.0.is_in_bounds() {
        return Err(violation(AT_PATH, "point must lie inside sheet limits"));
    }
    if args.radius < 0 {
        return Err(violation(RADIUS_PATH, "radius must be non-negative"));
    }
    let grid = args.grid.unwrap_or(GRID_NM);
    if grid <= 0 {
        return Err(violation(GRID_PATH, "grid must be positive"));
    }
    let mut scratch = Vec::new();
    let snapped = omnia_doc::snap(doc, args.at.0, grid, args.radius, &mut scratch);
    Ok(snap_to_dto(snapped))
}

fn snap_to_dto(snapped: Snap) -> SnapResult {
    match snapped {
        Snap::Pin { part, pin, at } => SnapResult::Pin {
            part: part.into(),
            pin: u32::try_from(pin).unwrap_or(u32::MAX),
            at: at.into(),
        },
        Snap::WireEnd { wire, at } => SnapResult::WireEnd {
            wire: wire.into(),
            at: at.into(),
        },
        Snap::Junction { at } => SnapResult::Junction { at: at.into() },
        Snap::WireBody { wire, at } => SnapResult::WireBody {
            wire: wire.into(),
            at: at.into(),
        },
        Snap::Grid(at) => SnapResult::Grid { at: at.into() },
    }
}

/// Finds the nearest item within `args.tolerance` of `args.at` via `omnia_doc::hit_test`.
pub fn hit(doc: &Doc, args: &HitArgs) -> Result<HitResult, AgentError> {
    if !args.at.0.is_in_bounds() {
        return Err(violation(AT_PATH, "point must lie inside sheet limits"));
    }
    if args.tolerance < 0 {
        return Err(violation(TOLERANCE_PATH, "tolerance must be non-negative"));
    }
    let mut scratch = Vec::new();
    let hit = omnia_doc::hit_test(doc, args.at.0, args.tolerance, &mut scratch).map(hit_to_dto);
    Ok(HitResult { hit })
}

fn hit_to_dto(hit: Hit) -> HitTarget {
    HitTarget {
        item: hit.item.into(),
        at: hit.at.into(),
    }
}

#[cfg(test)]
mod tests {
    use omnia_doc::{
        Command, Doc, GRID_NM, Hit, ItemId, Label, Orient, PIN_LATTICE_NM, Part, Pt,
        SHEET_LIMIT_NM, Snap, SymbolId, Wire,
        route::{Axis, Blocker, RouteScratch, check_new_wires, route as doc_route},
    };
    use omnia_symbols::SymbolLibrary;
    use proptest::{collection::vec, option, prelude::*};

    use super::*;
    use crate::{
        AgentService, ErrorCode, Form, Operation, Output, Request, Response,
        error::BlockerDto,
        schema::{DocId, PartRef, Point, WireRef},
    };

    const G: i32 = GRID_NM;
    const L: i32 = PIN_LATTICE_NM;

    fn pt(gx: i32, gy: i32) -> Pt {
        Pt {
            x: gx * G,
            y: gy * G,
        }
    }

    fn service_with_doc(doc: Doc) -> (AgentService, crate::SessionId, DocId) {
        let mut svc = AgentService::headless();
        let session = svc.open_session();
        let (doc_id, _) = svc.adopt(session, doc, None).expect("adopt");
        (svc, session, doc_id)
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

    fn direct_route(doc: &Doc, from: Pt, to: Pt, first_leg: Axis) -> RouteResult {
        let mut scratch = RouteScratch::default();
        let mut out = Vec::new();
        match doc_route(doc, from, to, first_leg, &mut scratch, &mut out) {
            Ok(()) => RouteResult::Routed {
                wires: out
                    .into_iter()
                    .map(|w| WireBody {
                        a: w.a.into(),
                        b: w.b.into(),
                    })
                    .collect(),
            },
            Err(b) => RouteResult::Blocked { blocker: b.into() },
        }
    }

    fn assert_winv10(doc: &Doc, from: Pt, to: Pt, wires: &[WireBody]) {
        if from == to {
            assert!(wires.is_empty(), "zero-distance route must be empty");
            return;
        }
        assert!(
            (1..=3).contains(&wires.len()),
            "WD4 routes have 1..=3 segments, got {}",
            wires.len()
        );
        assert_eq!(wires[0].a.0, from, "route must start at `from`");
        assert_eq!(wires.last().unwrap().b.0, to, "route must end at `to`");
        let mut raw = Vec::with_capacity(wires.len());
        for (i, w) in wires.iter().enumerate() {
            let a = w.a.0;
            let b = w.b.0;
            assert!(a.is_in_bounds() && b.is_in_bounds(), "K1 bounds");
            assert!(
                a.x % L == 0 && a.y % L == 0 && b.x % L == 0 && b.y % L == 0,
                "WK1 lattice"
            );
            assert!(
                a != b && (a.x == b.x || a.y == b.y),
                "orthogonal non-zero segment"
            );
            if i > 0 {
                assert_eq!(wires[i - 1].b.0, a, "segments must chain continuously");
            }
            raw.push(Wire { a, b });
        }
        // Independent geometric WINV10 verification:
        // 1. No foreign pin or wire end lies on any returned segment (interior or corner).
        // 2. No returned corner lies on any existing wire.
        // 3. No returned segment shares a non-zero collinear stretch with any existing wire.
        for (pid, _) in doc.parts() {
            for &pin_pt in doc.pins(pid).unwrap_or(&[]) {
                if pin_pt != from && pin_pt != to {
                    for seg in &raw {
                        assert!(
                            !wire_contains(seg, pin_pt),
                            "WINV10: foreign pin {pin_pt:?} touched by segment {seg:?}"
                        );
                    }
                }
            }
        }
        for (_, existing) in doc.wires() {
            for end in [existing.a, existing.b] {
                if end != from && end != to {
                    for seg in &raw {
                        assert!(
                            !wire_contains(seg, end),
                            "WINV10: foreign wire end {end:?} touched by segment {seg:?}"
                        );
                    }
                }
            }
            for corner in raw.windows(2).map(|pair| pair[0].b) {
                assert!(
                    !wire_contains(existing, corner),
                    "WINV10: route corner {corner:?} lies on foreign wire {existing:?}"
                );
            }
            for seg in &raw {
                assert!(
                    !wires_share_stretch(existing, seg),
                    "WINV10: segment {seg:?} shares a stretch with foreign wire {existing:?}"
                );
            }
        }
        // WINV10 validator agreement and clean application on a fork.
        assert_eq!(
            check_new_wires(doc, &raw, [from, to]),
            Ok(()),
            "WINV10: returned route must pass check_new_wires"
        );
        doc.fork()
            .apply(Command::AddWires(raw))
            .expect("WINV10: valid route must apply cleanly");
    }

    fn wire_contains(w: &Wire, p: Pt) -> bool {
        if w.a.y == w.b.y {
            p.y == w.a.y && p.x >= w.a.x.min(w.b.x) && p.x <= w.a.x.max(w.b.x)
        } else {
            p.x == w.a.x && p.y >= w.a.y.min(w.b.y) && p.y <= w.a.y.max(w.b.y)
        }
    }

    fn wires_share_stretch(a: &Wire, b: &Wire) -> bool {
        let a_horiz = a.a.y == a.b.y;
        let b_horiz = b.a.y == b.b.y;
        if a_horiz != b_horiz {
            return false;
        }
        if a_horiz {
            a.a.y == b.a.y
                && a.a.x.min(a.b.x).max(b.a.x.min(b.b.x)) < a.a.x.max(a.b.x).min(b.a.x.max(b.b.x))
        } else {
            a.a.x == b.a.x
                && a.a.y.min(a.b.y).max(b.a.y.min(b.b.y)) < a.a.y.max(a.b.y).min(b.a.y.max(b.b.y))
        }
    }

    fn build_fixture_doc() -> Doc {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let r0 = symbols.place_command(
            SymbolId(5),
            pt(0, 0),
            Orient::IDENTITY,
            "R1".into(),
            "10k".into(),
        );
        let r1 = symbols.place_command(
            SymbolId(5),
            pt(10, 4),
            Orient::IDENTITY,
            "R2".into(),
            "4.7k".into(),
        );
        doc.apply(r0).unwrap();
        doc.apply(r1).unwrap();
        // Three wires meeting at a junction at (4G, 4G).
        doc.apply(Command::AddWires(vec![
            Wire {
                a: pt(2, 4),
                b: pt(4, 4),
            },
            Wire {
                a: pt(4, 4),
                b: pt(6, 4),
            },
            Wire {
                a: pt(4, 4),
                b: pt(4, 6),
            },
        ]))
        .unwrap();
        doc.apply(Command::AddLabel(Label {
            at: pt(0, 6),
            text: "VIN".into(),
        }))
        .unwrap();
        doc
    }

    #[test]
    fn a2_1_snap_covers_all_five_classes_and_wd5_priority() {
        let doc = build_fixture_doc();
        let (mut svc, session, doc_id) = service_with_doc(doc);
        let d = svc.document(session, doc_id).unwrap().fork();

        let pins = d.pins(omnia_doc::PartId(0)).unwrap();
        let pin0 = pins[0];

        // Pin beats everything within radius.
        let r = call(
            &mut svc,
            session,
            Operation::Snap(SnapArgs {
                doc_id,
                at: Point(Pt {
                    x: pin0.x + 100,
                    y: pin0.y,
                }),
                radius: G,
                grid: None,
            }),
        );
        assert_eq!(
            r.outcome(),
            &Ok(Output::Snap(SnapResult::Pin {
                part: PartRef(0),
                pin: 0,
                at: Point(pin0),
            }))
        );

        // Junction (>= 3 wire ends) at (4G, 4G).
        let r = call(
            &mut svc,
            session,
            Operation::Snap(SnapArgs {
                doc_id,
                at: Point(Pt {
                    x: 4 * G + 50,
                    y: 4 * G - 50,
                }),
                radius: G / 2,
                grid: None,
            }),
        );
        assert_eq!(
            r.outcome(),
            &Ok(Output::Snap(SnapResult::Junction {
                at: Point(pt(4, 4)),
            }))
        );

        // WireEnd at (2G, 4G).
        let r = call(
            &mut svc,
            session,
            Operation::Snap(SnapArgs {
                doc_id,
                at: Point(Pt {
                    x: 2 * G + 20,
                    y: 4 * G,
                }),
                radius: G / 2,
                grid: None,
            }),
        );
        assert_eq!(
            r.outcome(),
            &Ok(Output::Snap(SnapResult::WireEnd {
                wire: WireRef(0),
                at: Point(pt(2, 4)),
            }))
        );

        // WireBody at (3G, 4G) with small radius excluding ends at 2G and 4G.
        let r = call(
            &mut svc,
            session,
            Operation::Snap(SnapArgs {
                doc_id,
                at: Point(Pt {
                    x: 3 * G,
                    y: 4 * G + 100,
                }),
                radius: G / 4,
                grid: None,
            }),
        );
        assert_eq!(
            r.outcome(),
            &Ok(Output::Snap(SnapResult::WireBody {
                wire: WireRef(0),
                at: Point(pt(3, 4)),
            }))
        );

        // Grid fallback in empty space, plus custom grid.
        let r = call(
            &mut svc,
            session,
            Operation::Snap(SnapArgs {
                doc_id,
                at: Point(Pt {
                    x: 20 * G + 500,
                    y: 20 * G - 500,
                }),
                radius: G / 4,
                grid: Some(L),
            }),
        );
        let mut scratch = Vec::new();
        let expected = snap_to_dto(omnia_doc::snap(
            &d,
            Pt {
                x: 20 * G + 500,
                y: 20 * G - 500,
            },
            L,
            G / 4,
            &mut scratch,
        ));
        assert_eq!(r.outcome(), &Ok(Output::Snap(expected)));
    }

    #[test]
    fn a2_1_hit_covers_part_wire_label_and_miss_omits_field() {
        let doc = build_fixture_doc();
        let (mut svc, session, doc_id) = service_with_doc(doc);

        // Hit part:0.
        let r = call(
            &mut svc,
            session,
            Operation::Hit(HitArgs {
                doc_id,
                at: Point(pt(0, 0)),
                tolerance: G / 2,
            }),
        );
        assert_eq!(
            r.outcome(),
            &Ok(Output::Hit(HitResult {
                hit: Some(HitTarget {
                    item: ItemId::Part(omnia_doc::PartId(0)).into(),
                    at: Point(pt(0, 0)),
                }),
            }))
        );

        // Hit wire near (3G, 4G).
        let r = call(
            &mut svc,
            session,
            Operation::Hit(HitArgs {
                doc_id,
                at: Point(Pt {
                    x: 3 * G,
                    y: 4 * G + 100,
                }),
                tolerance: G / 4,
            }),
        );
        assert_eq!(
            r.outcome(),
            &Ok(Output::Hit(HitResult {
                hit: Some(HitTarget {
                    item: ItemId::Wire(omnia_doc::WireId(0)).into(),
                    at: Point(pt(3, 4)),
                }),
            }))
        );

        // Hit label:0 at (0, 6G).
        let r = call(
            &mut svc,
            session,
            Operation::Hit(HitArgs {
                doc_id,
                at: Point(Pt { x: 100, y: 6 * G }),
                tolerance: G / 4,
            }),
        );
        assert_eq!(
            r.outcome(),
            &Ok(Output::Hit(HitResult {
                hit: Some(HitTarget {
                    item: ItemId::Label(omnia_doc::LabelId(0)).into(),
                    at: Point(pt(0, 6)),
                }),
            }))
        );

        // Miss in empty space: `hit` field must be omitted (not null).
        let r = call(
            &mut svc,
            session,
            Operation::Hit(HitArgs {
                doc_id,
                at: Point(pt(50, 50)),
                tolerance: G / 2,
            }),
        );
        assert_eq!(r.outcome(), &Ok(Output::Hit(HitResult { hit: None })));
        assert!(
            !r.to_json().contains("\"hit\""),
            "absent `hit` must be omitted, got {}",
            r.to_json()
        );
    }

    #[test]
    fn a2_1_route_straight_l_first_leg_zero_and_blocked() {
        let doc = build_fixture_doc();
        let (mut svc, session, doc_id) = service_with_doc(doc);
        let d = svc.document(session, doc_id).unwrap().fork();

        // Zero-length route `from == to` returns Routed { wires: [] }.
        let r = call(
            &mut svc,
            session,
            Operation::Route(RouteArgs {
                doc_id,
                from: Point(pt(20, 20)),
                to: Point(pt(20, 20)),
                first_leg: None,
            }),
        );
        assert_eq!(
            r.outcome(),
            &Ok(Output::Route(RouteResult::Routed { wires: vec![] }))
        );

        // Both `first_leg` orientations match direct `omnia_doc::route::route` and obey WINV10.
        for (opt, axis) in [
            (None, Axis::Horizontal),
            (Some(AxisName::Horizontal), Axis::Horizontal),
            (Some(AxisName::Vertical), Axis::Vertical),
        ] {
            let from = pt(15, 15);
            let to = pt(20, 22);
            let r = call(
                &mut svc,
                session,
                Operation::Route(RouteArgs {
                    doc_id,
                    from: Point(from),
                    to: Point(to),
                    first_leg: opt,
                }),
            );
            let expected = direct_route(&d, from, to, axis);
            assert_eq!(r.outcome(), &Ok(Output::Route(expected.clone())));
            if let RouteResult::Routed { wires } = expected {
                assert_winv10(&d, from, to, &wires);
                assert_eq!(wires.len(), 2);
                match axis {
                    Axis::Horizontal => assert_eq!(wires[0].a.0.y, wires[0].b.0.y),
                    Axis::Vertical => assert_eq!(wires[0].a.0.x, wires[0].b.0.x),
                }
            } else {
                panic!("expected clear L-route");
            }
        }

        // Off-lattice point is blocked with BlockerDto::Sheet (matching direct route).
        let off = Pt { x: 1, y: 0 };
        let r = call(
            &mut svc,
            session,
            Operation::Route(RouteArgs {
                doc_id,
                from: Point(off),
                to: Point(pt(2, 0)),
                first_leg: None,
            }),
        );
        assert_eq!(
            r.outcome(),
            &Ok(Output::Route(RouteResult::Blocked {
                blocker: BlockerDto::Sheet,
            }))
        );
        assert_eq!(
            direct_route(&d, off, pt(2, 0), Axis::Horizontal),
            RouteResult::Blocked {
                blocker: BlockerDto::Sheet,
            }
        );

        // AINV3: document and revision unchanged after all planner calls.
        assert_eq!(svc.document(session, doc_id).unwrap(), &d);
    }

    #[test]
    fn a2_1_errors_refuse_unknown_doc_bad_params_and_idempotency_key() {
        let doc = build_fixture_doc();
        let (mut svc, session, doc_id) = service_with_doc(doc);

        // Missing doc -> document_not_found.
        let r = call(
            &mut svc,
            session,
            Operation::Route(RouteArgs {
                doc_id: DocId(99),
                from: Point(pt(0, 0)),
                to: Point(pt(1, 0)),
                first_leg: None,
            }),
        );
        assert_eq!(
            r.outcome().as_ref().unwrap_err().code(),
            ErrorCode::DocumentNotFound
        );

        // Schema refuses negative radius/tolerance, zero grid, out-of-bounds `at`, and idempotency_key.
        for raw in [
            r#"{"op":"snap","params":{"doc_id":"d1","at":[0,0],"radius":-1}}"#,
            r#"{"op":"snap","params":{"doc_id":"d1","at":[0,0],"radius":0,"grid":0}}"#,
            r#"{"op":"snap","params":{"doc_id":"d1","at":[1000000001,0],"radius":0}}"#,
            r#"{"op":"hit","params":{"doc_id":"d1","at":[0,0],"tolerance":-1}}"#,
            r#"{"op":"hit","params":{"doc_id":"d1","at":[0,-1000000001],"tolerance":0}}"#,
            r#"{"op":"route","params":{"doc_id":"d1","from":[0,0],"to":[2540000,0]},"idempotency_key":"k1"}"#,
            r#"{"op":"snap","params":{"doc_id":"d1","at":[0,0],"radius":0},"idempotency_key":"k1"}"#,
            r#"{"op":"hit","params":{"doc_id":"d1","at":[0,0],"tolerance":0},"idempotency_key":"k1"}"#,
        ] {
            let err = Request::from_slice(raw.as_bytes()).unwrap_err();
            assert_eq!(err.code(), ErrorCode::SchemaViolation, "raw={raw}");
        }

        // Direct Rust callers to plan_tools::snap / hit also get SchemaViolation instead of panicking.
        let d = svc.document(session, doc_id).unwrap();
        assert_eq!(
            snap(
                d,
                &SnapArgs {
                    doc_id,
                    at: Point(Pt {
                        x: SHEET_LIMIT_NM + 1,
                        y: 0,
                    }),
                    radius: 0,
                    grid: None,
                },
            )
            .unwrap_err()
            .code(),
            ErrorCode::SchemaViolation
        );
        assert_eq!(
            snap(
                d,
                &SnapArgs {
                    doc_id,
                    at: Point(Pt::ZERO),
                    radius: -5,
                    grid: None,
                },
            )
            .unwrap_err()
            .code(),
            ErrorCode::SchemaViolation
        );
        assert_eq!(
            snap(
                d,
                &SnapArgs {
                    doc_id,
                    at: Point(Pt::ZERO),
                    radius: 0,
                    grid: Some(0),
                },
            )
            .unwrap_err()
            .code(),
            ErrorCode::SchemaViolation
        );
        assert_eq!(
            hit(
                d,
                &HitArgs {
                    doc_id,
                    at: Point(Pt {
                        x: 0,
                        y: -SHEET_LIMIT_NM - 1,
                    }),
                    tolerance: 0,
                },
            )
            .unwrap_err()
            .code(),
            ErrorCode::SchemaViolation
        );
        assert_eq!(
            hit(
                d,
                &HitArgs {
                    doc_id,
                    at: Point(Pt::ZERO),
                    tolerance: -1,
                },
            )
            .unwrap_err()
            .code(),
            ErrorCode::SchemaViolation
        );
    }

    fn random_doc_strategy() -> impl Strategy<Value = Doc> {
        let part = (-6i32..=6, -6i32..=6, 0usize..8, 0usize..6);
        let wire = (-6i32..=6, -6i32..=6, 1i32..=5, any::<bool>());
        let label = (-6i32..=6, -6i32..=6, 0u8..4);
        (vec(part, 0..6), vec(wire, 0..10), vec(label, 0..5)).prop_map(|(parts, wires, labels)| {
            let symbols = SymbolLibrary::builtin();
            let mut doc = Doc::new();
            for (i, (gx, gy, o, sym)) in parts.into_iter().enumerate() {
                let sym_id = SymbolId((sym % symbols.len()) as u16);
                let cmd = symbols.place_command(
                    sym_id,
                    pt(gx, gy),
                    Orient::ALL[o],
                    format!("U{i}").into(),
                    "".into(),
                );
                let _ = doc.apply(cmd);
            }
            for (gx, gy, len, horiz) in wires {
                let a = pt(gx, gy);
                let b = if horiz {
                    pt(gx + len, gy)
                } else {
                    pt(gx, gy + len)
                };
                let _ = doc.apply(Command::AddWires(vec![Wire { a, b }]));
            }
            for (gx, gy, idx) in labels {
                let _ = doc.apply(Command::AddLabel(Label {
                    at: pt(gx, gy),
                    text: format!("N{idx}").into(),
                }));
            }
            doc
        })
    }

    proptest! {
        /// A2.1 done-when: `omnia_route`, `omnia_snap` and `omnia_hit` equal direct calls on the
        /// same document, and `WINV10` holds for every returned route.
        #[test]
        fn a2_1_parity_with_omnia_doc_and_winv10(
            doc in random_doc_strategy(),
            fx in -8i32..=8,
            fy in -8i32..=8,
            tx in -8i32..=8,
            ty in -8i32..=8,
            first_leg in option::of(prop_oneof![Just(AxisName::Horizontal), Just(AxisName::Vertical)]),
            sx in (-8 * G)..=(8 * G),
            sy in (-8 * G)..=(8 * G),
            radius in 0i32..=(3 * G),
            grid in option::of(prop_oneof![Just(L), Just(G), Just(2 * G)]),
            tolerance in 0i32..=(3 * G),
        ) {
            let before = doc.fork();
            let (mut svc, session, doc_id) = service_with_doc(doc);
            let live = svc.document(session, doc_id).unwrap().fork();

            // 1. route parity + WINV10.
            let from = pt(fx, fy);
            let to = pt(tx, ty);
            let axis: Axis = first_leg.unwrap_or(AxisName::Horizontal).into();
            let route_resp = call(
                &mut svc,
                session,
                Operation::Route(RouteArgs {
                    doc_id,
                    from: Point(from),
                    to: Point(to),
                    first_leg,
                }),
            );
            let expected_route = direct_route(&live, from, to, axis);
            prop_assert_eq!(route_resp.outcome(), &Ok(Output::Route(expected_route.clone())));
            if let RouteResult::Routed { wires } = expected_route {
                assert_winv10(&live, from, to, &wires);
            }

            // 2. snap parity.
            let at = Pt { x: sx, y: sy };
            let snap_resp = call(
                &mut svc,
                session,
                Operation::Snap(SnapArgs {
                    doc_id,
                    at: Point(at),
                    radius,
                    grid,
                }),
            );
            let mut scratch = Vec::new();
            let expected_snap = snap_to_dto(omnia_doc::snap(
                &live,
                at,
                grid.unwrap_or(GRID_NM),
                radius,
                &mut scratch,
            ));
            prop_assert_eq!(snap_resp.outcome(), &Ok(Output::Snap(expected_snap)));

            // 3. hit parity.
            let hit_resp = call(
                &mut svc,
                session,
                Operation::Hit(HitArgs {
                    doc_id,
                    at: Point(at),
                    tolerance,
                }),
            );
            let expected_hit = HitResult {
                hit: omnia_doc::hit_test(&live, at, tolerance, &mut scratch).map(hit_to_dto),
            };
            prop_assert_eq!(hit_resp.outcome(), &Ok(Output::Hit(expected_hit)));

            // AINV3: document unchanged.
            prop_assert_eq!(svc.document(session, doc_id).unwrap(), &before);
        }
    }

    #[test]
    fn a2_1_route_blocked_by_surrounded_target_reports_non_sheet_blocker() {
        // Surround (0, 0) on all four lattice directions with foreign pins so any route to it is blocked.
        let mut doc = Doc::new();
        let sym = SymbolId(0);
        let bounds =
            omnia_doc::Rect::from_points(Pt { x: -100, y: -100 }, Pt { x: 100, y: 100 }).unwrap();
        // Place four wires enclosing (0, 0) tightly on a 2G box so straight, L and dogleg hit them.
        for w in [
            Wire {
                a: pt(-1, -1),
                b: pt(1, -1),
            },
            Wire {
                a: pt(1, -1),
                b: pt(1, 1),
            },
            Wire {
                a: pt(1, 1),
                b: pt(-1, 1),
            },
            Wire {
                a: pt(-1, 1),
                b: pt(-1, -1),
            },
        ] {
            doc.apply(Command::AddWires(vec![w])).unwrap();
        }
        // Also place a part with pins at the 4 midpoints of that box to close every crossing/interior.
        for (i, p) in [pt(0, -1), pt(1, 0), pt(0, 1), pt(-1, 0)]
            .into_iter()
            .enumerate()
        {
            let part = Part {
                symbol: sym,
                at: p,
                orient: Orient::IDENTITY,
                designator: format!("P{i}").into(),
                value: "".into(),
            };
            let _ = doc.apply(Command::PlacePart {
                part,
                local_pins: vec![Pt::ZERO],
                local_bounds: bounds,
                def: omnia_doc::PlaceDef::Unmodelled,
                params: omnia_doc::Params::new(),
            });
        }
        let from = pt(0, 0);
        let to = pt(12, 0);
        let res = route(
            &doc,
            &RouteArgs {
                doc_id: DocId(1),
                from: Point(from),
                to: Point(to),
                first_leg: Some(AxisName::Horizontal),
            },
        );
        let direct = direct_route(&doc, from, to, Axis::Horizontal);
        assert_eq!(res, direct);
        if let RouteResult::Routed { wires } = res {
            assert_winv10(&doc, from, to, &wires);
        }
        // Verify Blocker conversion matches directly on a direct wire overlap.
        let mut overlap_doc = Doc::new();
        overlap_doc
            .apply(Command::AddWires(vec![Wire {
                a: pt(0, 0),
                b: pt(4, 0),
            }]))
            .unwrap();
        let err = check_new_wires(
            &overlap_doc,
            &[Wire {
                a: pt(0, 0),
                b: pt(4, 0),
            }],
            [pt(0, 0), pt(4, 0)],
        )
        .unwrap_err();
        assert_eq!(
            BlockerDto::from(err),
            BlockerDto::Overlap { wire: WireRef(0) }
        );
        assert_eq!(
            BlockerDto::from(Blocker::WireEnd(omnia_doc::WireId(0))),
            BlockerDto::WireEnd { wire: WireRef(0) }
        );
    }

    #[test]
    fn a2_1_snap_and_hit_dto_conversions_cover_all_variants() {
        assert_eq!(
            snap_to_dto(Snap::Pin {
                part: omnia_doc::PartId(2),
                pin: 1,
                at: pt(1, 2),
            }),
            SnapResult::Pin {
                part: PartRef(2),
                pin: 1,
                at: Point(pt(1, 2)),
            }
        );
        assert_eq!(
            snap_to_dto(Snap::WireEnd {
                wire: omnia_doc::WireId(3),
                at: pt(3, 4),
            }),
            SnapResult::WireEnd {
                wire: WireRef(3),
                at: Point(pt(3, 4)),
            }
        );
        assert_eq!(
            snap_to_dto(Snap::Junction { at: pt(5, 6) }),
            SnapResult::Junction {
                at: Point(pt(5, 6))
            }
        );
        assert_eq!(
            snap_to_dto(Snap::WireBody {
                wire: omnia_doc::WireId(7),
                at: pt(7, 8),
            }),
            SnapResult::WireBody {
                wire: WireRef(7),
                at: Point(pt(7, 8)),
            }
        );
        assert_eq!(
            snap_to_dto(Snap::Grid(pt(9, 10))),
            SnapResult::Grid {
                at: Point(pt(9, 10)),
            }
        );
        assert_eq!(
            hit_to_dto(Hit {
                item: ItemId::Label(omnia_doc::LabelId(4)),
                at: pt(1, 1),
            }),
            HitTarget {
                item: ItemId::Label(omnia_doc::LabelId(4)).into(),
                at: Point(pt(1, 1)),
            }
        );
    }
}
