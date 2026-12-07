//! W2.1: the empty-boundary path allocates nothing, even with selected wires.
//! W2.5 (`B10`): warm `plan_follow_in` allocates nothing across accepted, detached and refused
//! plans, and always equals cold `plan_follow`.
use omnia_doc::prefs::FollowPolicy;
use omnia_doc::{
    Doc, FollowError, FollowPlan, FollowScratch, GRID_NM, Isometry, ItemId, Label, Orient,
    PIN_LATTICE_NM, Part, Pt, Rect, RunFate, SymbolId, Wire, plan_follow, plan_follow_in,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
struct Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
}

fn record() {
    if COUNTING.try_with(Cell::get).unwrap_or(false) {
        let _ = ALLOCS.try_with(|n| n.set(n.get() + 1));
    }
}

// SAFETY: every method forwards to `System` unchanged; the counters never allocate.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record();
        // SAFETY: forwarded contract.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record();
        // SAFETY: forwarded contract.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded contract.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record();
        // SAFETY: forwarded contract.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn count_allocs<R>(f: impl FnOnce() -> R) -> (R, u64) {
    ALLOCS.with(|n| n.set(0));
    COUNTING.with(|c| c.set(true));
    let r = f();
    COUNTING.with(|c| c.set(false));
    (r, ALLOCS.with(Cell::get))
}

#[test]
fn empty_boundary_zero_allocations_cold_and_reused() {
    let doc = Doc::from_items(
        [(
            Part {
                symbol: SymbolId(0),
                at: Pt::ZERO,
                orient: Orient::IDENTITY,
                designator: "R".into(),
                value: "".into(),
            },
            vec![Pt::ZERO],
            Rect::from_points(Pt::ZERO, Pt::ZERO).unwrap(),
        )],
        [Wire {
            a: Pt { x: 2540000, y: 0 },
            b: Pt { x: 5080000, y: 0 },
        }],
        std::iter::empty::<Label>(),
    )
    .unwrap();
    let items: Vec<_> = doc
        .parts()
        .map(|(id, _)| ItemId::Part(id))
        .chain(doc.wires().map(|(id, _)| ItemId::Wire(id)))
        .collect();
    let mut out = FollowPlan::default();
    let policy = FollowPolicy::new(true, 10, false).unwrap();
    for _ in 0..3 {
        let (result, allocs) = count_allocs(|| {
            plan_follow(
                &doc,
                &items,
                Isometry::Translate(Pt { x: 2540000, y: 0 }),
                policy,
                &mut out,
            )
        });
        assert_eq!(result, Ok(()));
        assert_eq!(allocs, 0);
        assert_eq!(out, FollowPlan::default());
    }
    let (_, allocs) = count_allocs(|| std::hint::black_box(vec![0u8; 512]));
    assert!(allocs > 0);
}

fn g(x: i32, y: i32) -> Pt {
    Pt {
        x: x * GRID_NM,
        y: y * GRID_NM,
    }
}

/// A part with zero-area body at `at` and pins at the given absolute grid points.
fn part_at(at: Pt, pins: &[Pt]) -> (Part, Vec<Pt>, Rect) {
    (
        Part {
            symbol: SymbolId(0),
            at,
            orient: Orient::IDENTITY,
            designator: "U".into(),
            value: "".into(),
        },
        pins.iter()
            .map(|p| Pt {
                x: p.x - at.x,
                y: p.y - at.y,
            })
            .collect(),
        Rect::from_points(Pt::ZERO, Pt::ZERO).unwrap(),
    )
}

fn chain(points: &[Pt]) -> impl Iterator<Item = Wire> + '_ {
    points.windows(2).map(|w| Wire { a: w[0], b: w[1] })
}

#[test]
fn b10_warm_plan_follow_in_zero_allocations_across_fates_and_refusals() {
    // Parts in id order: A, B (bent run with a corner label), C (pin label, a straight run to
    // D, and a six-segment zigzag with two corner labels, so the run's wire and label buffers
    // spill), D, E (pin label, no wires), F (bare), G (a run to a free end inside a cage of
    // foreign pins, so every route of a one-step move is refused), then the cage.
    let parts = vec![
        part_at(g(0, 0), &[g(0, 0)]),
        part_at(g(4, 0), &[g(4, 0)]),
        part_at(g(20, 0), &[g(20, 0), g(20, 10)]),
        part_at(g(26, 0), &[g(26, 0)]),
        part_at(g(40, 0), &[g(40, 0)]),
        part_at(g(50, 0), &[g(50, 0)]),
        part_at(g(100, 0), &[g(100, 0)]),
    ];
    let cage = |x: i32, y: i32| Pt {
        x: 100 * GRID_NM + x * PIN_LATTICE_NM,
        y: y * PIN_LATTICE_NM,
    };
    let mut parts = parts;
    for x in -12_i32..=12 {
        for y in -12_i32..=12 {
            if (x, y) != (4, 0) && (x.abs() > 1 || y.abs() > 1) {
                parts.push(part_at(cage(x, y), &[cage(x, y)]));
            }
        }
    }
    let mut wires: Vec<Wire> = chain(&[g(0, 0), g(0, 2), g(4, 2), g(4, 0)]).collect();
    wires.extend(chain(&[g(20, 0), g(26, 0)]));
    wires.extend(chain(&[
        g(20, 10),
        g(21, 10),
        g(21, 11),
        g(22, 11),
        g(22, 12),
        g(23, 12),
        g(23, 13),
    ]));
    wires.extend(chain(&[g(100, 0), g(102, 0)]));
    let labels = [g(0, 2), g(20, 0), g(21, 10), g(22, 11), g(40, 0)].map(|at| Label {
        at,
        text: "N".into(),
    });
    let doc = Doc::from_items(parts, wires, labels).unwrap();
    let ids: Vec<_> = doc.parts().map(|(id, _)| ItemId::Part(id)).collect();
    let [a, b, c, _d, e, f, gp, ..] = ids[..] else {
        panic!("seven parts and a cage");
    };

    let follow = FollowPolicy::new(true, 10, false).unwrap();
    let detach = FollowPolicy::new(true, 10, true).unwrap();
    let right = Isometry::Translate(g(1, 0));
    let up = Isometry::Translate(g(0, -1));
    let cases: Vec<(&str, Vec<ItemId>, Isometry, FollowPolicy)> = vec![
        ("empty boundary", vec![f], right, follow),
        ("pin label only", vec![e], up, follow),
        ("rigid with corner label", vec![a, b], right, follow),
        ("rerouted with riding label", vec![a], right, follow),
        ("spilled run and pin label", vec![c], up, follow),
        ("detach restart", vec![a], right, detach),
        ("refused", vec![gp], right, follow),
        (
            "reorient",
            vec![a, b, c],
            Isometry::Reorient {
                pivot: g(2, 0),
                by: Orient::ALL[1],
            },
            follow,
        ),
    ];

    let expected: Vec<_> = cases
        .iter()
        .map(|(_, items, t, policy)| {
            let mut plan = FollowPlan::default();
            let result = plan_follow(&doc, items, *t, *policy, &mut plan);
            (result, plan)
        })
        .collect();
    let fates = |i: usize| -> Vec<RunFate> { expected[i].1.fates.iter().map(|f| f.1).collect() };
    assert_eq!(expected[0], (Ok(()), FollowPlan::default()));
    assert!(expected[1].0.is_ok() && expected[1].1.labels.len() == 1);
    assert_eq!(fates(2), [RunFate::Translated]);
    assert_eq!(
        expected[2].1.labels,
        [(doc.labels().next().unwrap().0, g(1, 2))]
    );
    assert!(fates(3).contains(&RunFate::Rerouted) && !expected[3].1.labels.is_empty());
    assert!(fates(4).contains(&RunFate::Rerouted) && expected[4].1.labels.len() == 3);
    assert!(fates(5).iter().all(|f| *f == RunFate::Detached));
    assert!(matches!(expected[6].0, Err(FollowError::NoRoute { .. })));
    assert_eq!(expected[6].1, FollowPlan::default());

    let mut plan = FollowPlan::default();
    let mut scratch = FollowScratch::new();
    let run_all = |plan: &mut FollowPlan, scratch: &mut FollowScratch| {
        for ((name, items, t, policy), (result, want)) in cases.iter().zip(&expected) {
            let got = plan_follow_in(&doc, items, *t, *policy, plan, scratch);
            assert!(got == *result && plan == want, "{name}: warm plan differs");
        }
    };
    // Warm every case, in two different orders, so no buffer depends on a lucky order.
    run_all(&mut plan, &mut scratch);
    for ((_, items, t, policy), _) in cases.iter().zip(&expected).rev() {
        let _ = plan_follow_in(&doc, items, *t, *policy, &mut plan, &mut scratch);
    }
    let ((), allocs) = count_allocs(|| {
        for _ in 0..3 {
            run_all(&mut plan, &mut scratch);
        }
    });
    assert_eq!(allocs, 0, "B10: warm plan_follow_in must not allocate");

    // Control: a cold scratch allocates on a non-trivial plan, so the counter is live.
    let (_, cold) = count_allocs(|| {
        let mut plan = FollowPlan::default();
        plan_follow_in(
            &doc,
            &cases[4].1,
            cases[4].2,
            follow,
            &mut plan,
            &mut FollowScratch::new(),
        )
    });
    assert!(cold > 0);
}

#[test]
fn b10_first_repeat_zero_alloc_when_sort_swaps_short_and_spilled_run() {
    // Regression: a 1-segment run is inserted first (walks first at the boundary pin) and a
    // 5-segment labelled run is inserted second, whose far end (-5, 0) sorts before (5, 0).
    // Even on the very first identical repeat (call #2), `AffectedRunsBuf` must allocate 0.
    let doc = Doc::from_items(
        [
            part_at(g(0, 0), &[g(0, 0)]),
            part_at(g(5, 0), &[g(5, 0)]),
            part_at(g(-5, 0), &[g(-5, 0)]),
        ],
        [
            // Short 1-segment run inserted first -> visited first from (0, 0).
            Wire {
                a: g(0, 0),
                b: g(5, 0),
            },
            // Spilled 5-segment run inserted second -> far end (-5, 0) sorts first.
            Wire {
                a: g(0, 0),
                b: g(0, 1),
            },
            Wire {
                a: g(0, 1),
                b: g(-2, 1),
            },
            Wire {
                a: g(-2, 1),
                b: g(-2, 2),
            },
            Wire {
                a: g(-2, 2),
                b: g(-5, 2),
            },
            Wire {
                a: g(-5, 2),
                b: g(-5, 0),
            },
        ],
        [
            Label {
                at: g(0, 1),
                text: "L1".into(),
            },
            Label {
                at: g(-2, 1),
                text: "L2".into(),
            },
        ],
    )
    .unwrap();
    let sel = [ItemId::Part(doc.parts().next().unwrap().0)];
    let policy = FollowPolicy::new(true, 10, false).unwrap();
    let t = Isometry::Translate(g(0, -1));

    let mut want = FollowPlan::default();
    let want_res = plan_follow(&doc, &sel, t, policy, &mut want);
    assert!(want_res.is_ok());

    let mut plan = FollowPlan::default();
    let mut scratch = FollowScratch::new();
    // Call #1 warms both `plan` and `scratch` (even though sorting swaps run 0 and run 1).
    let res1 = plan_follow_in(&doc, &sel, t, policy, &mut plan, &mut scratch);
    assert!(res1 == want_res && plan == want);

    // Call #2 (the very first repeat) and Call #3 must allocate nothing.
    for call in 2..=3 {
        let (res, allocs) =
            count_allocs(|| plan_follow_in(&doc, &sel, t, policy, &mut plan, &mut scratch));
        assert!(res == want_res && plan == want, "call #{call} plan differs");
        assert_eq!(
            allocs, 0,
            "call #{call} allocated {allocs} times after output sort reordered runs"
        );
    }
}

#[test]
fn b10_first_repeat_zero_alloc_on_label_heavy_split() {
    // Regression (B10): when `split_wires_at_points` expands a short rerouted wire list at many
    // riding label positions (e.g. 19 labels -> 21 segments), `out` and `wires` must both keep
    // their grown capacities across calls so the very first identical repeat allocates zero.
    let mut run_pts: Vec<Pt> = (0..=20).map(|x| g(x, 0)).collect();
    run_pts.push(g(20, 2));
    let doc = Doc::from_items(
        [part_at(g(0, 0), &[g(0, 0)]), part_at(g(20, 2), &[g(20, 2)])],
        chain(&run_pts),
        (1..=19).map(|x| Label {
            at: g(x, 0),
            text: "L".into(),
        }),
    )
    .unwrap();
    let sel = [ItemId::Part(doc.parts().next().unwrap().0)];
    let policy = FollowPolicy::new(true, 10, false).unwrap();
    let t = Isometry::Translate(g(0, 1));

    let mut want = FollowPlan::default();
    let want_res = plan_follow(&doc, &sel, t, policy, &mut want);
    assert!(want_res.is_ok());
    assert!(
        want.add.len() >= 20,
        "expected >= 20 split segments, got {}",
        want.add.len()
    );

    let mut plan = FollowPlan::default();
    let mut scratch = FollowScratch::new();
    let res1 = plan_follow_in(&doc, &sel, t, policy, &mut plan, &mut scratch);
    assert!(res1 == want_res && plan == want);

    for call in 2..=3 {
        let (res, allocs) =
            count_allocs(|| plan_follow_in(&doc, &sel, t, policy, &mut plan, &mut scratch));
        assert!(res == want_res && plan == want, "call #{call} plan differs");
        assert_eq!(
            allocs, 0,
            "call #{call} allocated {allocs} times after label-heavy split"
        );
    }
}
