//! W2.4 follow-planner benchmarks (`WB1`, `WB2`, `WB7`; `wiring-plan.md` sections 2 and 10).
//!
//! Measures `omnia_doc::plan_follow` latency over seeded selections and one-grid-step moves,
//! and measures single-part one-grid-step refusal rates with `Blocker` kind breakdowns.

use crate::{
    compare::SCHEMA,
    generate::{StressSheet, generate},
    scene::Sheet,
    stats::{Summary, round},
};
use omnia_doc::{
    Boundary, Doc, FollowError, FollowPlan, GRID_NM, Isometry, ItemId, PartId, Pt, Run,
    SHEET_LIMIT_NM, plan_follow, prefs::WiringPrefs, route::Blocker,
};
use serde_json::{Map, Value, json};
use std::{hint::black_box, time::Instant};

const ONE_STEP_DELTAS: [Pt; 4] = [
    Pt { x: GRID_NM, y: 0 },
    Pt { x: -GRID_NM, y: 0 },
    Pt { x: 0, y: GRID_NM },
    Pt { x: 0, y: -GRID_NM },
];

/// Blocker kind names in fixed report order (matching `omnia_doc::route::Blocker`).
const BLOCKER_KINDS: [&str; 7] = [
    "pin",
    "wire_end",
    "wire_body",
    "label",
    "overlap",
    "sheet",
    "body",
];

struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FollowMode {
    Parts(usize),
    Refusals,
}

impl FollowMode {
    const fn name(self) -> &'static str {
        match self {
            Self::Parts(_) => "parts",
            Self::Refusals => "refusals",
        }
    }

    const fn parts_per_move(self) -> usize {
        match self {
            Self::Parts(n) => n,
            Self::Refusals => 1,
        }
    }
}

/// Parses a stress-sheet name accepted by `bench follow`.
pub fn parse_stress_sheet(sheet: &str) -> Result<StressSheet, String> {
    match Sheet::parse(sheet)? {
        Sheet::Stress(stress) => Ok(stress),
        _ => Err(format!(
            "follow needs a generated stress sheet (got `{sheet}`)"
        )),
    }
}

/// Returns true when `part` has at least one attached run (`Doc::affected_runs` non-empty).
pub(crate) fn part_has_attached_run(
    doc: &Doc,
    part: PartId,
    boundary: &mut Boundary,
    runs: &mut Vec<Run>,
) -> bool {
    doc.boundary_points(&[ItemId::Part(part)], boundary);
    if boundary.is_empty() {
        return false;
    }
    doc.affected_runs(boundary, runs);
    !runs.is_empty()
}

/// Returns all live `PartId`s with at least one attached run, in ascending `PartId` order.
pub fn wired_parts(doc: &Doc) -> Vec<PartId> {
    let mut boundary = Boundary::default();
    let mut runs = Vec::new();
    let mut out = Vec::new();
    for (id, _) in doc.parts() {
        if part_has_attached_run(doc, id, &mut boundary, &mut runs) {
            out.push(id);
        }
    }
    out
}

fn blocker_index(blocker: Blocker) -> usize {
    match blocker {
        Blocker::Pin { .. } => 0,
        Blocker::WireEnd(_) => 1,
        Blocker::WireBody(_) => 2,
        Blocker::Label(_) => 3,
        Blocker::Overlap(_) => 4,
        Blocker::Sheet => 5,
        Blocker::Body(_) => 6,
    }
}

fn blocker_counts_json(counts: [u64; 7]) -> Value {
    let mut map = Map::new();
    for (name, count) in BLOCKER_KINDS.into_iter().zip(counts) {
        map.insert(name.into(), json!(count));
    }
    Value::Object(map)
}

fn pt_in_bounds(x: i64, y: i64) -> bool {
    let limit = i64::from(SHEET_LIMIT_NM);
    (-limit..=limit).contains(&x) && (-limit..=limit).contains(&y)
}

fn selection_fits_delta(doc: &Doc, items: &[ItemId], delta: Pt) -> bool {
    items.iter().all(|&item| {
        let ItemId::Part(id) = item else {
            return true;
        };
        let Some(part) = doc.part(id) else {
            return false;
        };
        if !pt_in_bounds(
            i64::from(part.at.x) + i64::from(delta.x),
            i64::from(part.at.y) + i64::from(delta.y),
        ) {
            return false;
        }
        doc.pins(id).is_some_and(|pins| {
            pins.iter().all(|pin| {
                pt_in_bounds(
                    i64::from(pin.x) + i64::from(delta.x),
                    i64::from(pin.y) + i64::from(delta.y),
                )
            })
        })
    })
}

fn sample_moves(
    doc: &Doc,
    wired: &[PartId],
    parts_per_move: usize,
    count: usize,
    seed: u64,
) -> Result<Vec<(Vec<ItemId>, Pt)>, String> {
    if parts_per_move == 0 {
        return Err("--parts must be at least 1".into());
    }
    if count == 0 {
        return Err("--moves must be at least 1".into());
    }
    if wired.len() < parts_per_move {
        return Err(format!(
            "requested {parts_per_move} wired parts per move, but sheet only has {}",
            wired.len()
        ));
    }

    let mut rng = SplitMix64(seed);
    let mut pool = wired.to_vec();
    let mut swaps = Vec::with_capacity(parts_per_move);
    let mut cases = Vec::with_capacity(count);

    for _ in 0..count {
        let mut items = Vec::with_capacity(parts_per_move);
        if parts_per_move == 1 {
            let idx = (rng.next() as usize) % pool.len();
            items.push(ItemId::Part(pool[idx]));
        } else {
            swaps.clear();
            for k in 0..parts_per_move {
                let rem = pool.len() - k;
                let pick = k + (rng.next() as usize) % rem;
                pool.swap(k, pick);
                swaps.push((k, pick));
                items.push(ItemId::Part(pool[k]));
            }
            for &(k, pick) in swaps.iter().rev() {
                pool.swap(k, pick);
            }
            items.sort_unstable_by_key(|item| match *item {
                ItemId::Part(id) => id.0,
                _ => u32::MAX,
            });
        }

        let start_dir = (rng.next() % 4) as usize;
        let delta = (0..4)
            .map(|k| ONE_STEP_DELTAS[(start_dir + k) % 4])
            .find(|&d| selection_fits_delta(doc, &items, d))
            .unwrap_or(ONE_STEP_DELTAS[start_dir]);
        cases.push((items, delta));
    }

    Ok(cases)
}

fn run_follow_workload(
    doc: &Doc,
    sheet: &str,
    mode: FollowMode,
    moves: u32,
    seed: u64,
) -> Result<Value, String> {
    let moves_usize = usize::try_from(moves).map_err(|_| "--moves overflow".to_string())?;
    let total_parts = doc.parts().count();
    let wired = wired_parts(doc);
    let parts_per_move = mode.parts_per_move();
    let cases = sample_moves(doc, &wired, parts_per_move, moves_usize, seed)?;
    let warmup_count = moves_usize.min(64);
    let warmup_cases = sample_moves(
        doc,
        &wired,
        parts_per_move,
        warmup_count,
        seed ^ 0x9e37_79b9_7f4a_7c15,
    )?;

    let policy = WiringPrefs::default().follow_policy(false);
    let mut plan = FollowPlan::default();
    for (items, delta) in &warmup_cases {
        let _ = black_box(plan_follow(
            black_box(doc),
            black_box(items),
            Isometry::Translate(*delta),
            policy,
            &mut plan,
        ));
    }

    let mut times_ms = Vec::with_capacity(moves_usize);
    let mut runs_samples = Vec::with_capacity(moves_usize);
    let mut runs_min = usize::MAX;
    let mut runs_max = 0usize;
    let mut runs_total = 0u64;
    let mut accepted = 0u64;
    let mut refused = 0u64;
    let mut blocker_counts = [0u64; 7];
    let mut boundary = Boundary::default();
    let mut affected_runs = Vec::new();

    for (items, delta) in &cases {
        let start = Instant::now();
        let outcome = black_box(plan_follow(
            black_box(doc),
            black_box(items),
            Isometry::Translate(black_box(*delta)),
            policy,
            &mut plan,
        ));
        let elapsed = start.elapsed();
        times_ms.push(elapsed.as_secs_f64() * 1000.0);

        let run_count = match outcome {
            Ok(()) => {
                accepted += 1;
                plan.fates.len()
            }
            Err(FollowError::NoRoute { blocker, .. }) => {
                refused += 1;
                blocker_counts[blocker_index(blocker)] += 1;
                doc.boundary_points(items, &mut boundary);
                doc.affected_runs(&boundary, &mut affected_runs);
                affected_runs.len()
            }
        };
        runs_min = runs_min.min(run_count);
        runs_max = runs_max.max(run_count);
        runs_total += run_count as u64;
        runs_samples.push(run_count as f64);
    }

    let time_summary = Summary::from_samples(&mut times_ms)
        .ok_or_else(|| "follow workload recorded no timing samples".to_string())?;
    let runs_summary = Summary::from_samples(&mut runs_samples)
        .ok_or_else(|| "follow workload recorded no run counts".to_string())?;
    let wired_share = if total_parts == 0 {
        0.0
    } else {
        round(wired.len() as f64 / total_parts as f64)
    };

    let mut metrics = Map::new();
    metrics.insert("plan_follow_ms".into(), time_summary.to_json());
    if mode == FollowMode::Refusals {
        let refusal_rate = refused as f64 / moves_usize as f64;
        metrics.insert("refusal_rate".into(), json!(refusal_rate));
    }

    let mut report = json!({
        "schema": SCHEMA,
        "kind": "follow",
        "config": {
            "sheet": sheet,
            "mode": mode.name(),
            "seed": seed,
            "parts": parts_per_move,
            "moves": moves,
            "grid_nm": GRID_NM,
        },
        "environment": {
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "window": null,
        },
        "parts": total_parts,
        "wires": doc.wires().count(),
        "wired_parts": wired.len(),
        "wired_part_share": wired_share,
        "moves": moves,
        "accepted": accepted,
        "refused": refused,
        "blocker_kinds": blocker_counts_json(blocker_counts),
        "runs_per_plan": {
            "min": runs_min,
            "max": runs_max,
            "total": runs_total,
            "mean": round(runs_summary.mean),
            "p50": round(runs_summary.p50),
            "p95": round(runs_summary.p95),
            "p99": round(runs_summary.p99),
        },
        "metrics": Value::Object(metrics),
        "reference_machine": false,
        "note": match mode {
            FollowMode::Parts(_) => {
                "WB1/WB2 require the Orion reference machine; this report does not certify the gate"
            }
            FollowMode::Refusals => {
                "WB7 requires the Orion reference machine; this report does not certify the gate"
            }
        },
    });
    if mode == FollowMode::Refusals {
        let refusal_rate = refused as f64 / moves_usize as f64;
        report["refusal_rate"] = json!(refusal_rate);
        report["refusal_percent"] = json!(round(refusal_rate * 100.0));
    }
    Ok(report)
}

/// Runs `bench follow --sheet <sheet> --parts <parts> [--moves <moves>] [--seed <seed>]`.
pub fn run_parts(sheet: &str, parts: usize, moves: u32, seed: u64) -> Result<Value, String> {
    if parts == 0 {
        return Err("--parts must be at least 1".into());
    }
    if moves == 0 {
        return Err("--moves must be at least 1".into());
    }
    let workload = parse_stress_sheet(sheet)?;
    let doc = generate(workload, seed);
    run_follow_workload(&doc, sheet, FollowMode::Parts(parts), moves, seed)
}

/// Runs `bench follow --sheet <sheet> --refusals [--moves <moves>] [--seed <seed>]`.
pub fn run_refusals(sheet: &str, moves: u32, seed: u64) -> Result<Value, String> {
    if moves == 0 {
        return Err("--moves must be at least 1".into());
    }
    let workload = parse_stress_sheet(sheet)?;
    let doc = generate(workload, seed);
    run_follow_workload(&doc, sheet, FollowMode::Refusals, moves, seed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compare::compare;
    use crate::scene::STRESS_SEED;
    use omnia_doc::{Label, Orient, PIN_LATTICE_NM, Part, Rect, SymbolId, Wire};

    fn test_part(at: Pt) -> (Part, Vec<Pt>, Rect) {
        let local_pins = vec![Pt::ZERO];
        let local_bounds = Rect::from_points(
            Pt {
                x: -PIN_LATTICE_NM,
                y: -PIN_LATTICE_NM,
            },
            Pt {
                x: PIN_LATTICE_NM,
                y: PIN_LATTICE_NM,
            },
        )
        .unwrap();
        (
            Part {
                symbol: SymbolId(0),
                at,
                orient: Orient::IDENTITY,
                designator: "U1".into(),
                value: "10k".into(),
            },
            local_pins,
            local_bounds,
        )
    }

    fn grid_pt(gx: i32, gy: i32) -> Pt {
        Pt {
            x: gx * GRID_NM,
            y: gy * GRID_NM,
        }
    }

    fn pin_pt(px: i32, py: i32) -> Pt {
        Pt {
            x: px * PIN_LATTICE_NM,
            y: py * PIN_LATTICE_NM,
        }
    }

    #[test]
    fn follow_reports_are_deterministic_and_comparable() {
        let a = run_parts("100", 1, 20, STRESS_SEED).unwrap();
        let b = run_parts("100", 1, 20, STRESS_SEED).unwrap();
        assert_eq!(a["config"], b["config"]);
        assert_eq!(a["parts"], b["parts"]);
        assert_eq!(a["wires"], b["wires"]);
        assert_eq!(a["wired_parts"], b["wired_parts"]);
        assert_eq!(a["wired_part_share"], b["wired_part_share"]);
        assert_eq!(a["accepted"], b["accepted"]);
        assert_eq!(a["refused"], b["refused"]);
        assert_eq!(a["blocker_kinds"], b["blocker_kinds"]);
        assert_eq!(a["runs_per_plan"], b["runs_per_plan"]);
        assert!(a["metrics"]["plan_follow_ms"]["p99"].is_number());
        assert!(compare(&a, &a, 10.0, &[]).unwrap().passed());

        let r1 = run_refusals("100", 20, STRESS_SEED).unwrap();
        let r2 = run_refusals("100", 20, STRESS_SEED).unwrap();
        assert_eq!(r1["accepted"], r2["accepted"]);
        assert_eq!(r1["refused"], r2["refused"]);
        assert_eq!(r1["refusal_rate"], r2["refusal_rate"]);
        assert_eq!(r1["blocker_kinds"], r2["blocker_kinds"]);
        assert_eq!(r1["runs_per_plan"], r2["runs_per_plan"]);
        assert!(compare(&r1, &r1, 10.0, &[]).unwrap().passed());
    }

    #[test]
    fn sample_moves_is_seed_deterministic_and_selects_distinct_wired_parts() {
        let doc = generate(StressSheet::Parts100, STRESS_SEED);
        let wired = wired_parts(&doc);
        assert_eq!(wired.len(), 100);

        let a = sample_moves(&doc, &wired, 10, 12, STRESS_SEED).unwrap();
        let b = sample_moves(&doc, &wired, 10, 12, STRESS_SEED).unwrap();
        assert_eq!(a, b);
        for (items, delta) in &a {
            assert_eq!(items.len(), 10);
            assert!(ONE_STEP_DELTAS.contains(delta));
            assert!(items.windows(2).all(|w| w[0] != w[1]));
        }

        let c = sample_moves(&doc, &wired, 10, 12, STRESS_SEED + 1).unwrap();
        assert_ne!(a, c);
    }

    #[test]
    fn generator_wired_part_share_is_full_on_1k_10k_and_dense() {
        for (sheet, expected_parts, expected_runs_per_part) in [
            (StressSheet::Parts1k, 1_000, 2),
            (StressSheet::Parts10k, 10_000, 2),
            (StressSheet::DenseWiring, 1_000, 4),
        ] {
            let doc = generate(sheet, STRESS_SEED);
            let wired = wired_parts(&doc);
            assert_eq!(doc.parts().count(), expected_parts);
            assert_eq!(wired.len(), expected_parts);

            let mut boundary = Boundary::default();
            let mut runs = Vec::new();
            doc.boundary_points(&[ItemId::Part(wired[0])], &mut boundary);
            doc.affected_runs(&boundary, &mut runs);
            assert_eq!(runs.len(), expected_runs_per_part);
        }
    }

    #[test]
    fn refusal_report_lists_blocker_kinds_when_moves_are_blocked() {
        // Construct a single wired part at (0, 0) with a run to (4*GRID_NM, 0), surrounded by a
        // solid ring of foreign pins blocking every candidate route when it moves by ±1 grid step
        // in any cardinal direction, plus a separate test verifying label/sheet blockers map to
        // their exact keys.
        let mut parts = vec![test_part(grid_pt(0, 0))];
        // Cage around the moving pin's 1-step destinations and all nearby dogleg lanes.
        for x in -12_i32..=12_i32 {
            for y in -12_i32..=12_i32 {
                if (x, y) == (0, 0) || (x, y) == (4, 0) {
                    continue;
                }
                if x.abs() <= 1 && y.abs() <= 1 {
                    continue;
                }
                parts.push(test_part(pin_pt(x, y)));
            }
        }
        let wires = vec![Wire {
            a: grid_pt(0, 0),
            b: grid_pt(2, 0),
        }];
        let doc = Doc::from_items(parts, wires, std::iter::empty::<Label>()).unwrap();
        let wired = wired_parts(&doc);
        assert_eq!(wired, vec![PartId(0)]);

        let report = run_follow_workload(&doc, "caged", FollowMode::Refusals, 16, 42).unwrap();
        assert_eq!(report["moves"], 16);
        assert_eq!(report["refused"], 16);
        assert_eq!(report["accepted"], 0);
        assert_eq!(report["refusal_rate"], 1.0);
        assert_eq!(report["refusal_percent"], 100.0);
        assert_eq!(report["blocker_kinds"]["pin"], 16);
        for kind in BLOCKER_KINDS {
            assert!(
                report["blocker_kinds"].get(kind).is_some(),
                "missing blocker kind {kind}"
            );
        }

        assert_eq!(
            blocker_index(Blocker::Pin {
                part: PartId(0),
                pin: 0
            }),
            0
        );
        assert_eq!(blocker_index(Blocker::WireEnd(omnia_doc::WireId(0))), 1);
        assert_eq!(blocker_index(Blocker::WireBody(omnia_doc::WireId(0))), 2);
        assert_eq!(blocker_index(Blocker::Label(omnia_doc::LabelId(0))), 3);
        assert_eq!(blocker_index(Blocker::Overlap(omnia_doc::WireId(0))), 4);
        assert_eq!(blocker_index(Blocker::Sheet), 5);
        assert_eq!(blocker_index(Blocker::Body(PartId(0))), 6);
    }

    #[test]
    fn follow_validation_rejects_invalid_inputs() {
        assert!(run_parts("empty", 1, 10, 42).is_err());
        assert!(run_parts("100", 0, 10, 42).is_err());
        assert!(run_parts("100", 1, 0, 42).is_err());
        assert!(run_parts("100", 101, 10, 42).is_err());
        assert!(run_refusals("100", 0, 42).is_err());
    }
}
