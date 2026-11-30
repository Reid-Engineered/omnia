//! Paired command-boundary timing runner for C1.1 (`CD2`, `CB1`).
//!
//! Runs the 8 frozen public `Doc::apply` command-boundary cases from
//! `docs/measurements/command-boundary/runner/main.rs` (updated mechanically for `W2.2`'s
//! `FollowPolicy` on `Command::Move` with `follow = false` matching pre-W2.2 detach semantics,
//! and `P2.5`'s `StressSheet::ALL.len() == 6`). Compiled twice before rep 1: once against
//! `origin/main` (`cb27408`, delta off) and once against `task/C1.1-net-delta` (delta on).

mod generate;
use generate::{StressSheet, generate};
use omnia_doc::{
    Command, Doc, GRID_NM, ItemId, Label, PartId, Pt, Wire, WireId, prefs::FollowPolicy,
};
use std::{hint::black_box, time::Instant};

const N: usize = 1000;

fn detach_follow() -> FollowPolicy {
    FollowPolicy::new(false, 10, false).unwrap()
}

enum Expect {
    Move,
    Delete(Vec<WireId>),
    Insert {
        first_id: u32,
        n: u32,
    },
    Merge {
        removed: Vec<WireId>,
        survivor: (WireId, Wire),
    },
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

fn sorted(ids: &[WireId]) -> Vec<u32> {
    let mut ids: Vec<u32> = ids.iter().map(|id| id.0).collect();
    ids.sort_unstable();
    ids
}

fn apply_case(
    doc: &mut Doc,
    reference: &Doc,
    mut build: impl FnMut() -> Command,
    expect: Expect,
    check: impl Fn(&Doc, bool),
) {
    let mut samples = Vec::with_capacity(N);
    for observation in 0..N {
        check(doc, false);
        let cmd = build();
        let wires_before = doc.wires().count();
        let start = Instant::now();
        let result = doc.apply(black_box(cmd));
        let elapsed = start.elapsed().as_nanos();
        let change = black_box(result).expect("frozen case command must validate");
        let wires_after = doc.wires().count();
        match &expect {
            Expect::Move => {
                // W2.2 (WINV3) normalises wires at vacated/landed pin positions even when
                // `follow = false`, so wire counts may change; verify the move committed.
                assert!(change.dirty.is_some(), "frozen move must be effective");
            }
            Expect::Delete(ids) => {
                assert_eq!(
                    wire_ids(&change.removed),
                    sorted(ids),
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
                let first = first_id + observation as u32 * n;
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
                    sorted(removed),
                    "frozen merge must absorb exactly these wires"
                );
                assert_eq!(
                    doc.wire(survivor.0),
                    Some(&survivor.1),
                    "frozen merge survivor geometry"
                );
                assert_eq!(wires_after, wires_before - removed.len());
            }
        }
        check(doc, true);
        samples.push(elapsed);
        black_box(doc.undo()).expect("undo must restore the starting workload");
        check(doc, false);
    }
    assert!(
        doc.content_eq(reference),
        "INV4: exact live content and IDs restored"
    );
    println!("sample,apply_ns");
    for (i, ns) in samples.into_iter().enumerate() {
        println!("{i},{ns}");
    }
}

fn chain_doc(with_middle: bool) -> Doc {
    let wires: Vec<Wire> = (0..20_000i32)
        .filter(|&i| with_middle || i != 10_000)
        .map(|i| Wire {
            a: Pt { x: i, y: 0 },
            b: Pt { x: i + 1, y: 0 },
        })
        .collect();
    let doc = Doc::from_items([], wires, []).expect("chain geometry fits K1 and INV1");
    assert_eq!(
        doc.wires().count(),
        if with_middle { 20_000 } else { 19_999 }
    );
    doc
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
    let doc = Doc::from_items([], wires, labels).expect("bridge geometry fits K1 and INV1");
    assert_eq!(doc.wires().count(), 5_000);
    assert_eq!(doc.labels().count(), 5_000);
    doc
}

fn joined(doc: &Doc, a: Pt, b: Pt, expected: bool) {
    let a = doc.net_at(a).expect("first probe must remain present");
    let b = doc.net_at(b).expect("second probe must remain present");
    assert_eq!(a == b, expected);
}

fn check_move(doc: &Doc, items: &[ItemId], delta: Pt, orig_at: &[Pt], moved: bool) {
    for (item, &orig) in items.iter().zip(orig_at.iter()) {
        let ItemId::Part(id) = *item else {
            panic!("parts only")
        };
        let expected = if moved { orig + delta } else { orig };
        assert_eq!(doc.part(id).unwrap().at, expected);
    }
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

fn main() {
    assert_eq!(StressSheet::ALL.len(), 6);
    match std::env::args().nth(1).as_deref().expect("case required") {
        "doc_10k_wire_add" => {
            let reference = generate(StressSheet::Parts10k, 42);
            let mut doc = generate(StressSheet::Parts10k, 42);
            let a = doc.wire(WireId(0)).unwrap().b;
            let wire = Wire {
                a,
                b: Pt { x: a.x, y: a.y + 1 },
            };
            apply_case(
                &mut doc,
                &reference,
                move || Command::AddWires(vec![wire]),
                Expect::Insert {
                    first_id: 20000,
                    n: 1,
                },
                |doc, applied| {
                    let anchor = doc.net_of(WireId(0)).unwrap();
                    if applied {
                        assert_eq!(doc.net_at(wire.b), Some(anchor));
                    } else {
                        assert_eq!(doc.net_at(wire.b), None);
                    }
                },
            );
        }
        "doc_10k_wire_delete" => {
            let reference = generate(StressSheet::Parts10k, 42);
            let mut doc = generate(StressSheet::Parts10k, 42);
            let wire = *doc.wire(WireId(0)).unwrap();
            apply_case(
                &mut doc,
                &reference,
                || Command::Delete {
                    items: vec![ItemId::Wire(WireId(0))],
                    with_wires: false,
                },
                Expect::Delete(vec![WireId(0)]),
                |doc, applied| {
                    if applied {
                        assert_eq!(doc.net_at(wire.b), None);
                        assert_eq!(doc.net_of(WireId(0)), None);
                    } else {
                        assert_eq!(doc.net_at(wire.b), Some(doc.net_of(WireId(0)).unwrap()));
                    }
                },
            );
        }
        "doc_10k_move_100" => {
            let reference = generate(StressSheet::Parts10k, 42);
            let mut doc = generate(StressSheet::Parts10k, 42);
            let items: Vec<ItemId> = (0..100).map(|i| ItemId::Part(PartId(i))).collect();
            let orig_at: Vec<Pt> = (0..100).map(|i| doc.part(PartId(i)).unwrap().at).collect();
            let delta = Pt {
                x: GRID_NM,
                y: GRID_NM,
            };
            apply_case(
                &mut doc,
                &reference,
                || Command::Move {
                    items: items.clone(),
                    delta,
                    follow: detach_follow(),
                },
                Expect::Move,
                |doc, applied| check_move(doc, &items, delta, &orig_at, applied),
            );
        }
        "doc_10k_move_100_connected" => {
            let reference = generate(StressSheet::Parts10k, 42);
            let mut doc = generate(StressSheet::Parts10k, 42);
            let mut ranked: Vec<_> = doc
                .parts()
                .map(|(id, _)| (std::cmp::Reverse(doc.pins(id).unwrap().len()), id.0))
                .collect();
            ranked.sort_unstable();
            let items: Vec<_> = ranked
                .into_iter()
                .take(100)
                .map(|(_, id)| ItemId::Part(PartId(id)))
                .collect();
            let orig_at: Vec<Pt> = items
                .iter()
                .map(|&item| match item {
                    ItemId::Part(id) => doc.part(id).unwrap().at,
                    _ => unreachable!(),
                })
                .collect();
            let delta = Pt {
                x: GRID_NM,
                y: GRID_NM,
            };
            apply_case(
                &mut doc,
                &reference,
                || Command::Move {
                    items: items.clone(),
                    delta,
                    follow: detach_follow(),
                },
                Expect::Move,
                |doc, applied| check_move(doc, &items, delta, &orig_at, applied),
            );
        }
        "doc_chain_20k_add" => {
            let reference = chain_doc(false);
            let mut doc = chain_doc(false);
            let middle = Wire {
                a: Pt { x: 10000, y: 0 },
                b: Pt { x: 10001, y: 0 },
            };
            apply_case(
                &mut doc,
                &reference,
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
                |doc, applied| joined(doc, Pt { x: 0, y: 0 }, Pt { x: 20000, y: 0 }, applied),
            );
        }
        "doc_chain_20k_delete" => {
            let reference = chain_doc(true);
            let mut doc = chain_doc(true);
            apply_case(
                &mut doc,
                &reference,
                || Command::Delete {
                    items: vec![ItemId::Wire(WireId(10000))],
                    with_wires: false,
                },
                Expect::Delete(vec![WireId(10000)]),
                |doc, applied| joined(doc, Pt { x: 10000, y: 0 }, Pt { x: 10001, y: 0 }, !applied),
            );
        }
        "doc_label_bridge_add" => {
            let reference = bridge_doc();
            let mut doc = bridge_doc();
            let bridge = bridge_route();
            apply_case(
                &mut doc,
                &reference,
                move || Command::AddWires(bridge.clone()),
                Expect::Insert {
                    first_id: 5000,
                    n: 3,
                },
                |doc, applied| joined(doc, Pt { x: 0, y: 0 }, Pt { x: 10, y: 0 }, applied),
            );
        }
        "doc_label_bridge_delete" => {
            let mut reference = bridge_doc();
            let mut doc = bridge_doc();
            let bridge = bridge_route();
            reference.apply(Command::AddWires(bridge.clone())).unwrap();
            let setup = doc
                .apply(Command::AddWires(bridge.clone()))
                .expect("bridge setup must validate");
            let bridge_id = setup
                .added
                .iter()
                .find_map(|item| match item {
                    ItemId::Wire(id) if doc.wire(*id) == Some(&bridge[1]) => Some(*id),
                    _ => None,
                })
                .expect("bridge setup must add the middle wire");
            apply_case(
                &mut doc,
                &reference,
                move || Command::Delete {
                    items: vec![ItemId::Wire(bridge_id)],
                    with_wires: false,
                },
                Expect::Delete(vec![bridge_id]),
                |doc, applied| joined(doc, Pt { x: 0, y: 0 }, Pt { x: 10, y: 0 }, !applied),
            );
        }
        other => panic!("unknown case: {other}"),
    }
}
