//! Standalone `C5.2` connectivity refinements measurement runner (`CQ7`, `CB1`, `context-plan.md` §11.1).
//!
//! Uses only public APIs of `omnia-doc`, `omnia-symbols`, `omnia-parts`, and `omnia-circuit`
//! (zero GPUI, zero external dependencies). Supports single-case invocation (`--case <name>`)
//! so `run.sh` drives paired `canvas-plan.md` §2.1 10-pass interleaved rotating repetitions
//! comparing pre-C5.2 baseline (`main`) against the C5.2 candidate.

mod generate;

use std::fs::{self, File};
use std::hint::black_box;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::Instant;

use generate::{StressSheet, generate};
use omnia_circuit::{Circuit, Journal, NetRow, OutlineCache};
use omnia_doc::{
    Command, Doc, ItemId, Label, Orient, PIN_LATTICE_NM, Part, Pt, Wire, WireId,
};
use omnia_symbols::{SymbolId, SymbolLibrary};

const SEED: u64 = 42;

#[derive(Clone, Copy)]
enum CaseKind {
    Cb1DocWireAdd,
    Cb1DocWireDelete,
    Cb1DocChain20kAdd,
    Cb1DocChain20kDelete,
    Cb1DocLabelBridgeAdd,
    Cb1DocLabelBridgeDelete,
    Cq7LargestNet10kSplit,
    Cq7LargeHubSplit10k,
    Cq7WireOnly20kSplit,
    C52Cycle20kNonTreeDelete,
    C52BatchDelete50Chain20k,
    C52BatchDelete50Cycle20k,
}

struct CaseDef {
    name: &'static str,
    group: &'static str,
    default_obs: usize,
    kind: CaseKind,
}

const CASES: &[CaseDef] = &[
    CaseDef {
        name: "cb1_doc_10k_wire_add",
        group: "CB1",
        default_obs: 1000,
        kind: CaseKind::Cb1DocWireAdd,
    },
    CaseDef {
        name: "cb1_doc_10k_wire_delete",
        group: "CB1",
        default_obs: 1000,
        kind: CaseKind::Cb1DocWireDelete,
    },
    CaseDef {
        name: "cb1_doc_chain_20k_add",
        group: "CB1",
        default_obs: 1000,
        kind: CaseKind::Cb1DocChain20kAdd,
    },
    CaseDef {
        name: "cb1_doc_chain_20k_delete",
        group: "CB1",
        default_obs: 1000,
        kind: CaseKind::Cb1DocChain20kDelete,
    },
    CaseDef {
        name: "cb1_doc_label_bridge_add",
        group: "CB1",
        default_obs: 1000,
        kind: CaseKind::Cb1DocLabelBridgeAdd,
    },
    CaseDef {
        name: "cb1_doc_label_bridge_delete",
        group: "CB1",
        default_obs: 1000,
        kind: CaseKind::Cb1DocLabelBridgeDelete,
    },
    CaseDef {
        name: "cq7_largest_net_10k_split",
        group: "CQ7",
        default_obs: 100,
        kind: CaseKind::Cq7LargestNet10kSplit,
    },
    CaseDef {
        name: "cq7_large_hub_split_10k",
        group: "CQ7",
        default_obs: 100,
        kind: CaseKind::Cq7LargeHubSplit10k,
    },
    CaseDef {
        name: "cq7_wire_only_20k_split",
        group: "CQ7",
        default_obs: 100,
        kind: CaseKind::Cq7WireOnly20kSplit,
    },
    CaseDef {
        name: "c52_cycle_20k_nontree_delete",
        group: "C5.2",
        default_obs: 1000,
        kind: CaseKind::C52Cycle20kNonTreeDelete,
    },
    CaseDef {
        name: "c52_batch_delete_50_chain_20k",
        group: "C5.2",
        default_obs: 200,
        kind: CaseKind::C52BatchDelete50Chain20k,
    },
    CaseDef {
        name: "c52_batch_delete_50_cycle_20k",
        group: "C5.2",
        default_obs: 200,
        kind: CaseKind::C52BatchDelete50Cycle20k,
    },
];

#[inline]
fn duration_ns(elapsed: std::time::Duration) -> u64 {
    u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX).max(1)
}

fn chain_doc(with_middle: bool) -> Doc {
    let wires: Vec<Wire> = (0..20_000i32)
        .filter(|&i| with_middle || i != 10_000)
        .map(|i| Wire {
            a: Pt { x: i, y: 0 },
            b: Pt { x: i + 1, y: 0 },
        })
        .collect();
    Doc::from_items([], wires, []).expect("chain geometry fits K1 and INV1")
}

fn bridge_doc() -> Doc {
    let wires: Vec<Wire> = (0..5_000i32)
        .map(|i| Wire {
            a: Pt { x: i * 10, y: 0 },
            b: Pt {
                x: i * 10 + 1,
                y: 0,
            },
        })
        .collect();
    let labels: Vec<Label> = (0..5_000i32)
        .map(|i| Label {
            at: Pt { x: i * 10, y: 0 },
            text: if i % 2 == 0 { "GND" } else { "VCC" }.into(),
        })
        .collect();
    Doc::from_items([], wires, labels).expect("bridge geometry fits K1 and INV1")
}

fn bridge_route() -> Vec<Wire> {
    vec![
        Wire {
            a: Pt { x: 1, y: 0 },
            b: Pt { x: 1, y: 5 },
        },
        Wire {
            a: Pt { x: 1, y: 5 },
            b: Pt { x: 10, y: 5 },
        },
        Wire {
            a: Pt { x: 10, y: 5 },
            b: Pt { x: 10, y: 0 },
        },
    ]
}

enum Expect {
    Delete(Vec<WireId>),
    Insert {
        first_id: u32,
        n: u32,
    },
    Merge {
        removed: Vec<WireId>,
        survivor: (WireId, Wire),
    },
    DeleteBatchCount(usize),
}

fn wire_ids(items: &[ItemId]) -> Vec<u32> {
    let mut ids: Vec<u32> = items
        .iter()
        .map(|item| match item {
            ItemId::Wire(id) => id.0,
            other => panic!("expected wire IDs only, got {other:?}"),
        })
        .collect();
    ids.sort_unstable();
    ids
}

fn sorted_wire_ids(ids: &[WireId]) -> Vec<u32> {
    let mut ids: Vec<u32> = ids.iter().map(|id| id.0).collect();
    ids.sort_unstable();
    ids
}

fn joined(doc: &Doc, a: Pt, b: Pt, expected: bool) {
    let a = doc.net_at(a).expect("first probe must remain present");
    let b = doc.net_at(b).expect("second probe must remain present");
    assert_eq!(a == b, expected);
}

fn verify_expect(
    doc: &Doc,
    change: &omnia_doc::Change,
    expect: &Expect,
    wires_before: usize,
    wires_after: usize,
    apply_index: usize,
) {
    match expect {
        Expect::Delete(ids) => {
            assert_eq!(
                wire_ids(&change.removed),
                sorted_wire_ids(ids),
                "frozen delete must remove exactly the deleted wires"
            );
            assert!(
                change.added.is_empty(),
                "frozen delete must not merge or split remaining wires"
            );
            assert_eq!(wires_after, wires_before - ids.len());
        }
        Expect::Insert { first_id, n } => {
            assert!(
                change.removed.is_empty(),
                "frozen add must not merge or replace wires"
            );
            let first = first_id + apply_index as u32 * n;
            assert_eq!(
                wire_ids(&change.added),
                (first..first + n).collect::<Vec<_>>(),
                "frozen add must insert exactly its wires under fresh consecutive IDs"
            );
            assert_eq!(wires_after, wires_before + *n as usize);
        }
        Expect::Merge { removed, survivor } => {
            assert!(change.added.is_empty(), "frozen merge adds no new IDs");
            assert_eq!(
                wire_ids(&change.removed),
                sorted_wire_ids(removed),
                "frozen merge must absorb exactly these wires"
            );
            assert_eq!(
                doc.wire(survivor.0),
                Some(&survivor.1),
                "frozen merge survivor geometry"
            );
            assert_eq!(wires_after, wires_before - removed.len());
        }
        Expect::DeleteBatchCount(n) => {
            assert_eq!(change.removed.len(), *n, "batch delete removed count");
            assert!(change.added.is_empty());
            assert_eq!(wires_after, wires_before - *n);
        }
    }
}

fn run_doc_case(
    mut doc: Doc,
    reference: &Doc,
    n_obs: usize,
    mut build: impl FnMut() -> Command,
    expect: Expect,
    check: impl Fn(&Doc, bool),
) -> (Vec<u64>, Vec<u64>) {
    let symbols = SymbolLibrary::builtin();
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut journal = Journal::open(&circuit, &doc);
    let mut outline_cache = OutlineCache::build(&circuit, &doc, &symbols);

    // Warm-up cycle (CINV6) so scratch/ring/cache capacities settle before measurement.
    {
        check(&doc, false);
        let wires_before = doc.wires().count();
        let warm_a = doc.apply(build()).expect("warm apply");
        let wires_after = doc.wires().count();
        verify_expect(&doc, &warm_a, &expect, wires_before, wires_after, 0);
        circuit.update(&doc, &symbols, &warm_a);
        journal.record(&circuit, &doc, &warm_a);
        outline_cache.update(&circuit, &doc, &symbols, &warm_a);
        check(&doc, true);
        let warm_u = doc.undo().expect("warm undo");
        circuit.update(&doc, &symbols, &warm_u);
        journal.record(&circuit, &doc, &warm_u);
        outline_cache.update(&circuit, &doc, &symbols, &warm_u);
        check(&doc, false);
        assert!(doc.content_eq(reference), "warm undo must restore doc");
    }

    let mut circuit_ns = Vec::with_capacity(n_obs);
    let mut apply_ns = Vec::with_capacity(n_obs);
    for obs in 0..n_obs {
        check(&doc, false);
        let cmd = build();
        let wires_before = doc.wires().count();
        let t_apply = Instant::now();
        let change = black_box(doc.apply(black_box(cmd))).expect("frozen command validates");
        let a_ns = duration_ns(t_apply.elapsed());
        let wires_after = doc.wires().count();
        verify_expect(&doc, &change, &expect, wires_before, wires_after, obs + 1);

        let t_circ = Instant::now();
        circuit.update(&doc, &symbols, &change);
        journal.record(&circuit, &doc, &change);
        outline_cache.update(&circuit, &doc, &symbols, &change);
        let c_ns = duration_ns(t_circ.elapsed());
        black_box(circuit.revision());

        check(&doc, true);
        apply_ns.push(a_ns);
        circuit_ns.push(c_ns);

        let undo_change = black_box(doc.undo()).expect("undo restores starting state");
        circuit.update(&doc, &symbols, &undo_change);
        journal.record(&circuit, &doc, &undo_change);
        outline_cache.update(&circuit, &doc, &symbols, &undo_change);
        check(&doc, false);
    }
    assert!(doc.content_eq(reference), "INV4: content restored");
    (circuit_ns, apply_ns)
}

fn run_cq7_largest_net_10k_split(n_obs: usize) -> (Vec<u64>, Vec<u64>) {
    let symbols = SymbolLibrary::builtin();
    let mut doc = generate(StressSheet::Parts10k, SEED);
    let init_circuit = Circuit::build(&doc, &symbols);

    let mut wire_counts: std::collections::BTreeMap<u32, usize> = std::collections::BTreeMap::new();
    for (wid, _) in doc.wires() {
        if let Some(nid) = doc.net_of(wid) {
            *wire_counts.entry(nid.0).or_default() += 1;
        }
    }
    let mut net_rows: Vec<NetRow> = init_circuit.net_rows().collect();
    net_rows.sort_by_key(|&r| {
        let doc_id = init_circuit.net_doc_id(r);
        let wire_cnt = wire_counts.get(&doc_id.0).copied().unwrap_or(0);
        (
            std::cmp::Reverse(init_circuit.net_pins(r).len()),
            std::cmp::Reverse(wire_cnt),
            r.index(),
        )
    });
    let largest = net_rows[0];
    let largest_doc_id = init_circuit.net_doc_id(largest);
    let largest_wire_ids: Vec<WireId> = doc
        .wires()
        .filter_map(|(wid, _)| (doc.net_of(wid) == Some(largest_doc_id)).then_some(wid))
        .collect();

    let mut split_wire: Option<WireId> = None;
    let base_net_count = init_circuit.net_count();
    for &wid in &largest_wire_ids {
        let mut probe = doc.fork();
        if probe
            .apply(Command::Delete {
                items: vec![ItemId::Wire(wid)],
                with_wires: false,
            })
            .is_ok()
        {
            let c_probe = Circuit::build(&probe, &symbols);
            if c_probe.net_count() == base_net_count + 1 {
                split_wire = Some(wid);
                break;
            }
        }
    }

    if split_wire.is_none() {
        let nr0 = net_rows[0];
        let nr1 = net_rows[1];
        let (p0, pi0) = init_circuit.net_pins(nr0)[0];
        let (p1, pi1) = init_circuit.net_pins(nr1)[0];
        let pt0 = doc.pins(p0).unwrap()[pi0 as usize];
        let pt1 = doc.pins(p1).unwrap()[pi1 as usize];
        let step = PIN_LATTICE_NM;
        let x0 = pt0.x + step;
        let x1 = pt1.x + step * 2;
        let y_lane = 800_000_000i32;
        let bridge = vec![
            Wire {
                a: pt0,
                b: Pt { x: x0, y: pt0.y },
            },
            Wire {
                a: Pt { x: x0, y: pt0.y },
                b: Pt { x: x0, y: y_lane },
            },
            Wire {
                a: Pt { x: x0, y: y_lane },
                b: Pt { x: x1, y: y_lane },
            },
            Wire {
                a: Pt { x: x1, y: y_lane },
                b: Pt { x: x1, y: pt1.y },
            },
            Wire {
                a: Pt { x: x1, y: pt1.y },
                b: pt1,
            },
        ];
        let target_mid = bridge[2];
        let setup = doc
            .apply(Command::AddWires(bridge))
            .expect("largest-net bridge route must validate");
        split_wire = setup.added.iter().find_map(|item| match item {
            ItemId::Wire(wid) if doc.wire(*wid) == Some(&target_mid) => Some(*wid),
            _ => None,
        });
    }

    let bridge_wid = split_wire.expect("largest net split wire identified");
    let reference = doc.fork();
    let nets_before = doc.net_count();
    run_doc_case(
        doc,
        &reference,
        n_obs,
        || Command::Delete {
            items: vec![ItemId::Wire(bridge_wid)],
            with_wires: false,
        },
        Expect::Delete(vec![bridge_wid]),
        move |d, applied| {
            let want = if applied {
                nets_before + 1
            } else {
                nets_before
            };
            assert_eq!(d.net_count(), want);
        },
    )
}

fn run_cq7_large_hub_split_10k(n_obs: usize) -> (Vec<u64>, Vec<u64>) {
    let symbols = SymbolLibrary::builtin();
    let def0 = symbols.get(SymbolId(0));
    let pitch = 2 * PIN_LATTICE_NM;
    let hub_pins = 512usize;
    let hub_wires_expected = hub_pins + (hub_pins - 1) + hub_pins;
    let total_parts = 10_000usize;
    let hub_y = -880_000_000i32;

    let mut parts = Vec::with_capacity(total_parts);
    let mut wires = Vec::with_capacity(hub_wires_expected + (total_parts - hub_pins));

    let up_orient = *Orient::ALL
        .iter()
        .find(|&&o| {
            let d = o.apply(def0.pins[1].at) - o.apply(def0.pins[0].at);
            d.x == 0 && d.y > 0
        })
        .expect("vertical orientation exists");

    for i in 0..hub_pins {
        let pin_x = (i as i32 - 256) * pitch;
        let at = Pt { x: pin_x, y: hub_y } - up_orient.apply(def0.pins[0].at);
        parts.push((
            Part {
                symbol: def0.id,
                at,
                orient: up_orient,
                designator: format!("H{}", i + 1).into(),
                value: "10k".into(),
            },
            def0.pins.iter().map(|p| p.at).collect(),
            def0.bounds,
        ));
        wires.push(Wire {
            a: Pt { x: pin_x, y: hub_y },
            b: Pt {
                x: pin_x,
                y: hub_y - PIN_LATTICE_NM,
            },
        });
        if i + 1 < hub_pins {
            let next_x = ((i + 1) as i32 - 256) * pitch;
            wires.push(Wire {
                a: Pt {
                    x: pin_x,
                    y: hub_y - PIN_LATTICE_NM,
                },
                b: Pt {
                    x: next_x,
                    y: hub_y - PIN_LATTICE_NM,
                },
            });
        }
    }
    for i in 0..hub_pins {
        let pin_x = (i as i32 - 256) * pitch;
        wires.push(Wire {
            a: Pt {
                x: pin_x,
                y: hub_y - PIN_LATTICE_NM,
            },
            b: Pt {
                x: pin_x,
                y: hub_y - 2 * PIN_LATTICE_NM,
            },
        });
    }

    let bg_cols = 100usize;
    let bg_pitch = 12 * PIN_LATTICE_NM;
    for idx in hub_pins..total_parts {
        let b = idx - hub_pins;
        let at = Pt {
            x: (b % bg_cols) as i32 * bg_pitch - 600 * PIN_LATTICE_NM,
            y: (b / bg_cols) as i32 * bg_pitch - 600 * PIN_LATTICE_NM,
        };
        parts.push((
            Part {
                symbol: def0.id,
                at,
                orient: Orient::ALL[0],
                designator: format!("U{}", idx + 1).into(),
                value: "10k".into(),
            },
            def0.pins.iter().map(|p| p.at).collect(),
            def0.bounds,
        ));
        let pin = at + def0.pins[0].at;
        wires.push(Wire {
            a: pin,
            b: Pt {
                x: pin.x + PIN_LATTICE_NM,
                y: pin.y,
            },
        });
    }

    let doc = Doc::from_items(parts, wires, std::iter::empty::<Label>())
        .expect("hub 10k fixture validates");
    let mid_a = Pt {
        x: -pitch,
        y: hub_y - PIN_LATTICE_NM,
    };
    let mid_b = Pt {
        x: 0,
        y: hub_y - PIN_LATTICE_NM,
    };
    let bridge_wid = doc
        .wires()
        .find_map(|(wid, w)| {
            ((w.a == mid_a && w.b == mid_b) || (w.a == mid_b && w.b == mid_a)).then_some(wid)
        })
        .expect("middle bridge wire exists");

    let reference = doc.fork();
    let nets_before = doc.net_count();
    run_doc_case(
        doc,
        &reference,
        n_obs,
        || Command::Delete {
            items: vec![ItemId::Wire(bridge_wid)],
            with_wires: false,
        },
        Expect::Delete(vec![bridge_wid]),
        move |d, applied| {
            let want = if applied {
                nets_before + 1
            } else {
                nets_before
            };
            assert_eq!(d.net_count(), want);
        },
    )
}

/// 20,000-wire rectangular loop (two parallel 9,999-wire rails + 2 end risers).
/// Closing wire added last via `Command::AddWires` so it is a non-tree chord under §11.1.
fn run_c52_cycle_20k_nontree_delete(n_obs: usize) -> (Vec<u64>, Vec<u64>) {
    let mut wires = Vec::with_capacity(20_000);
    // Bottom rail: (0,0)..(9999,0)
    for i in 0..9_999i32 {
        wires.push(Wire {
            a: Pt { x: i, y: 0 },
            b: Pt { x: i + 1, y: 0 },
        });
    }
    // Right riser: (9999,0)..(9999,10)
    wires.push(Wire {
        a: Pt { x: 9_999, y: 0 },
        b: Pt { x: 9_999, y: 10 },
    });
    // Top rail: (9999,10)..(0,10)
    for i in (0..9_999i32).rev() {
        wires.push(Wire {
            a: Pt { x: i + 1, y: 10 },
            b: Pt { x: i, y: 10 },
        });
    }
    let mut doc = Doc::from_items([], wires, []).expect("cycle base validates");
    // Close the cycle at left riser: (0,10)..(0,0) -> non-tree wire!
    let closing = Wire {
        a: Pt { x: 0, y: 10 },
        b: Pt { x: 0, y: 0 },
    };
    let setup = doc
        .apply(Command::AddWires(vec![closing]))
        .expect("closing riser validates");
    let closing_id = match setup.added[..] {
        [ItemId::Wire(id)] => id,
        ref other => panic!("expected single closing wire, got {other:?}"),
    };
    let reference = doc.fork();
    run_doc_case(
        doc,
        &reference,
        n_obs,
        || Command::Delete {
            items: vec![ItemId::Wire(closing_id)],
            with_wires: false,
        },
        Expect::Delete(vec![closing_id]),
        |d, _applied| {
            // Cycle stays one connected net even after deleting the closing chord.
            assert_eq!(d.net_count(), 1);
            joined(d, Pt { x: 0, y: 0 }, Pt { x: 0, y: 10 }, true);
        },
    )
}

/// Multi-wire `Command::Delete` removing 50 evenly spaced wires along a 20k chain
/// (splitting 1 component into 51 components in a single transaction).
fn run_c52_batch_delete_50_chain_20k(n_obs: usize) -> (Vec<u64>, Vec<u64>) {
    let doc = chain_doc(true);
    let reference = doc.fork();
    let targets: Vec<ItemId> = (1..=50)
        .map(|k| ItemId::Wire(WireId((k * 390) as u32)))
        .collect();
    run_doc_case(
        doc,
        &reference,
        n_obs,
        move || Command::Delete {
            items: targets.clone(),
            with_wires: false,
        },
        Expect::DeleteBatchCount(50),
        |d, applied| {
            assert_eq!(d.net_count(), if applied { 51 } else { 1 });
        },
    )
}

/// 20,000-wire two-rail ladder (10,000 top + 10,000 bottom + 200 vertical rungs = 20,200 wires).
/// Multi-wire `Command::Delete` removing 50 top-rail tree wires in one batch (component stays
/// connected via the bottom rail and rungs, exercising batched multi-source replacement promotion).
fn run_c52_batch_delete_50_cycle_20k(n_obs: usize) -> (Vec<u64>, Vec<u64>) {
    let mut wires = Vec::with_capacity(20_200);
    // Bottom rail (0..10_000)
    for i in 0..10_000i32 {
        wires.push(Wire {
            a: Pt { x: i, y: 0 },
            b: Pt { x: i + 1, y: 0 },
        });
    }
    // Top rail (10_000..20_000)
    for i in 0..10_000i32 {
        wires.push(Wire {
            a: Pt { x: i, y: 10 },
            b: Pt { x: i + 1, y: 10 },
        });
    }
    // Vertical rungs every 50 steps (201 rungs at x = 0, 50, 100, ..., 10000)
    for k in 0..=200i32 {
        let x = k * 50;
        wires.push(Wire {
            a: Pt { x, y: 0 },
            b: Pt { x, y: 10 },
        });
    }
    let doc = Doc::from_items([], wires, []).expect("ladder validates");
    let reference = doc.fork();
    assert_eq!(doc.net_count(), 1);
    // Delete 50 top-rail segments strictly between rungs (x = k*200 + 25), leaving no collinear
    // merges at rung vertices and keeping the entire ladder 1 connected component!
    let targets: Vec<ItemId> = (0..50)
        .map(|k| {
            let x = k * 200 + 25;
            let want = Wire {
                a: Pt { x, y: 10 },
                b: Pt { x: x + 1, y: 10 },
            };
            let wid = doc
                .wires()
                .find_map(|(id, &w)| (w == want).then_some(id))
                .expect("target ladder wire exists");
            ItemId::Wire(wid)
        })
        .collect();
    run_doc_case(
        doc,
        &reference,
        n_obs,
        move || Command::Delete {
            items: targets.clone(),
            with_wires: false,
        },
        Expect::DeleteBatchCount(50),
        |d, _applied| {
            assert_eq!(d.net_count(), 1);
            joined(d, Pt { x: 0, y: 0 }, Pt { x: 10_000, y: 10 }, true);
        },
    )
}

fn run_case(case: &CaseDef, n_obs: usize, csv_path: Option<&str>) {
    let (circuit_ns, apply_ns) = match case.kind {
        CaseKind::Cb1DocWireAdd => {
            let reference = generate(StressSheet::Parts10k, SEED);
            let doc = generate(StressSheet::Parts10k, SEED);
            let a = doc.wire(WireId(0)).unwrap().b;
            let wire = Wire {
                a,
                b: Pt { x: a.x, y: a.y + 1 },
            };
            run_doc_case(
                doc,
                &reference,
                n_obs,
                move || Command::AddWires(vec![wire]),
                Expect::Insert {
                    first_id: 20000,
                    n: 1,
                },
                |d, applied| {
                    let anchor = d.net_of(WireId(0)).unwrap();
                    if applied {
                        assert_eq!(d.net_at(wire.b), Some(anchor));
                    } else {
                        assert_eq!(d.net_at(wire.b), None);
                    }
                },
            )
        }
        CaseKind::Cb1DocWireDelete => {
            let reference = generate(StressSheet::Parts10k, SEED);
            let doc = generate(StressSheet::Parts10k, SEED);
            let wire = *doc.wire(WireId(0)).unwrap();
            run_doc_case(
                doc,
                &reference,
                n_obs,
                || Command::Delete {
                    items: vec![ItemId::Wire(WireId(0))],
                    with_wires: false,
                },
                Expect::Delete(vec![WireId(0)]),
                |d, applied| {
                    if applied {
                        assert_eq!(d.net_at(wire.b), None);
                        assert_eq!(d.net_of(WireId(0)), None);
                    } else {
                        assert_eq!(d.net_at(wire.b), Some(d.net_of(WireId(0)).unwrap()));
                    }
                },
            )
        }
        CaseKind::Cb1DocChain20kAdd => {
            let reference = chain_doc(false);
            let doc = chain_doc(false);
            let middle = Wire {
                a: Pt { x: 10000, y: 0 },
                b: Pt { x: 10001, y: 0 },
            };
            run_doc_case(
                doc,
                &reference,
                n_obs,
                move || Command::AddWires(vec![middle]),
                Expect::Merge {
                    removed: vec![WireId(9999), WireId(10000), WireId(10001)],
                    survivor: (
                        WireId(9998),
                        Wire {
                            a: Pt { x: 9998, y: 0 },
                            b: Pt { x: 10003, y: 0 },
                        },
                    ),
                },
                |d, applied| joined(d, Pt { x: 0, y: 0 }, Pt { x: 20000, y: 0 }, applied),
            )
        }
        CaseKind::Cb1DocChain20kDelete | CaseKind::Cq7WireOnly20kSplit => {
            let reference = chain_doc(true);
            let doc = chain_doc(true);
            run_doc_case(
                doc,
                &reference,
                n_obs,
                || Command::Delete {
                    items: vec![ItemId::Wire(WireId(10000))],
                    with_wires: false,
                },
                Expect::Delete(vec![WireId(10000)]),
                |d, applied| joined(d, Pt { x: 10000, y: 0 }, Pt { x: 10001, y: 0 }, !applied),
            )
        }
        CaseKind::Cb1DocLabelBridgeAdd => {
            let reference = bridge_doc();
            let doc = bridge_doc();
            let bridge = bridge_route();
            run_doc_case(
                doc,
                &reference,
                n_obs,
                move || Command::AddWires(bridge.clone()),
                Expect::Insert {
                    first_id: 5000,
                    n: 3,
                },
                |d, applied| joined(d, Pt { x: 0, y: 0 }, Pt { x: 10, y: 0 }, applied),
            )
        }
        CaseKind::Cb1DocLabelBridgeDelete => {
            let mut reference = bridge_doc();
            let mut doc = bridge_doc();
            let bridge = bridge_route();
            reference.apply(Command::AddWires(bridge.clone())).unwrap();
            let setup = doc
                .apply(Command::AddWires(bridge.clone()))
                .expect("bridge setup");
            let bridge_id = setup
                .added
                .iter()
                .find_map(|item| match item {
                    ItemId::Wire(id) if doc.wire(*id) == Some(&bridge[1]) => Some(*id),
                    _ => None,
                })
                .expect("middle bridge wire");
            run_doc_case(
                doc,
                &reference,
                n_obs,
                move || Command::Delete {
                    items: vec![ItemId::Wire(bridge_id)],
                    with_wires: false,
                },
                Expect::Delete(vec![bridge_id]),
                |d, applied| joined(d, Pt { x: 0, y: 0 }, Pt { x: 10, y: 0 }, !applied),
            )
        }
        CaseKind::Cq7LargestNet10kSplit => run_cq7_largest_net_10k_split(n_obs),
        CaseKind::Cq7LargeHubSplit10k => run_cq7_large_hub_split_10k(n_obs),
        CaseKind::C52Cycle20kNonTreeDelete => run_c52_cycle_20k_nontree_delete(n_obs),
        CaseKind::C52BatchDelete50Chain20k => run_c52_batch_delete_50_chain_20k(n_obs),
        CaseKind::C52BatchDelete50Cycle20k => run_c52_batch_delete_50_cycle_20k(n_obs),
    };

    let print_stats = |label: &str, samples: &[u64]| {
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        let rank = |pct: usize| -> f64 {
            let idx = (sorted.len() * pct + 99) / 100 - 1;
            sorted[idx] as f64 / 1e6
        };
        let mean_ms = sorted.iter().map(|&v| v as f64).sum::<f64>() / (sorted.len() as f64 * 1e6);
        println!(
            "observations {label}: group={} n={} mean_ms={:.6} p50_ms={:.6} p95_ms={:.6} p99_ms={:.6} max_ms={:.6}",
            case.group,
            sorted.len(),
            mean_ms,
            rank(50),
            rank(95),
            rank(99),
            sorted[sorted.len() - 1] as f64 / 1e6
        );
    };
    print_stats(&format!("{}_apply", case.name), &apply_ns);
    print_stats(&format!("{}_circuit", case.name), &circuit_ns);

    if let Some(path) = csv_path {
        if let Some(parent) = Path::new(path).parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).expect("create CSV parent dir");
        }
        let file = File::create(path).unwrap_or_else(|e| panic!("failed to create CSV {path}: {e}"));
        let mut w = BufWriter::new(file);
        writeln!(w, "sample,ns,apply_ns").expect("write CSV header");
        for (idx, (&c_ns, &a_ns)) in circuit_ns.iter().zip(apply_ns.iter()).enumerate() {
            writeln!(w, "{idx},{c_ns},{a_ns}").expect("write CSV row");
        }
        w.flush().expect("flush CSV");
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut case_name: Option<String> = None;
    let mut csv_path: Option<String> = None;
    let mut obs_override: Option<usize> = None;
    let mut list_cases = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--case" => case_name = Some(args.next().expect("--case requires a value")),
            "--csv" => csv_path = Some(args.next().expect("--csv requires a value")),
            "--obs" => {
                let parsed: usize = args
                    .next()
                    .expect("--obs requires a value")
                    .parse()
                    .expect("--obs must be a positive integer");
                assert!(parsed > 0, "--obs must be > 0");
                obs_override = Some(parsed);
            }
            "--list-cases" => list_cases = true,
            "--help" | "-h" => {
                println!(
                    "Usage: c5-2-runner --case <name> [--csv <path>] [--obs <n>] | --list-cases"
                );
                return;
            }
            other => panic!("unknown argument: {other}"),
        }
    }

    if list_cases {
        for c in CASES {
            println!("{}\t{}\t{}", c.name, c.group, c.default_obs);
        }
        return;
    }
    let name = case_name.expect("--case <name> required");
    let case = CASES
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("unknown case: {name}"));
    let n_obs = obs_override.unwrap_or(case.default_obs);
    run_case(case, n_obs, csv_path.as_deref());
}
