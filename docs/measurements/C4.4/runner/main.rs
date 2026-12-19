//! Standalone `C4.4` (`HC5`) measurement runner and precision/recall audit harness for
//! `omnia-circuit` (`CB1` with recognition active, `CB8` incremental rematch + full pass on
//! `recognition_sheet_10k`, `C4.2` `Channels::build`, `C4.3` `PowerGraph::build`, and the
//! `hb01`–`hb20` + regulator/`CQ12` evaluation audit).
//!
//! Uses only public APIs of `omnia-doc`, `omnia-symbols`, `omnia-parts`, and `omnia-circuit`
//! (zero GPUI, zero external dependencies, standard uninstrumented system allocator). Supports
//! single-case invocation (`--case <name>`) so `run.sh` drives genuine `canvas-plan.md` §2.1
//! 10-pass interleaved rotating repetitions.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::hint::black_box;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use c4_4_generate::{StressSheet, generate};

#[path = "sheets.rs"]
mod c4_4_sheets;
use omnia_circuit::channels::Channels;
use omnia_circuit::rails::{PowerGraph, RailEvidence};
use omnia_circuit::{
    Circuit, EvidenceTier, Journal, NetKind, OutlineCache, PinRole as CircuitPinRole, Recognition,
    RematchOutcome,
};
use omnia_doc::prefs::FollowPolicy;
use omnia_doc::{
    Command, Doc, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding, GRID_NM, ItemId, Label, Orient,
    PIN_LATTICE_NM, Params, Part, PartId, PinRole, PlaceDef, PrimitiveKind, Pt, Rect, Wire, WireId,
};
use omnia_parts::Catalog;
use omnia_symbols::SymbolLibrary;

const SEED: u64 = 42;
const TARGET_POOL_LEN: usize = 128;

#[derive(Clone, Copy)]
enum CaseKind {
    // CB1 with recognition active: Circuit::update + Journal::record + OutlineCache::update +
    // Recognition::update on Parts10k / 20k-chain / 5k-bridge.
    Cb1DocWireAdd,
    Cb1DocWireDelete,
    Cb1DocMove100,
    Cb1DocMove100Connected,
    Cb1DocChain20kAdd,
    Cb1DocChain20kDelete,
    Cb1DocLabelBridgeAdd,
    Cb1DocLabelBridgeDelete,
    Cb1Move100PartsApply,
    Cb1Move100PartsUndo,
    Cb1Move100WiresApply,
    Cb1Move100WiresUndo,
    Cb1Move100MixedApply,
    Cb1Move100MixedUndo,
    // CB1 with recognition active on role-bearing Modelled10k.
    Cb1Modelled10kWireAdd,
    Cb1Modelled10kWireDelete,
    Cb1Modelled10kTier1Toggle,
    Cb1Modelled10kMove100PartsApply,
    Cb1Modelled10kMove100PartsUndo,
    // CB1 with recognition active on connected role-bearing multi-pin nets.
    Cb1ConnectedRoles10kWireAdd,
    Cb1ConnectedRoles10kWireDelete,
    // CB8 on recognition_sheet_10k (10,000 parts, 5,000 structures, 0 truncated).
    Cb8RematchApply,
    Cb8RematchUndo,
    Cb8FullPass,
    Cb8ChannelsBuild,
    Cb8PowerGraphBuild,
    // Non-rotating post-timing diagnostic probes.
    C4Rec10kCounts,
    C4EvalAudit,
}

struct CaseDef {
    name: &'static str,
    budget: &'static str,
    default_obs: usize,
    kind: CaseKind,
}

const CASES: &[CaseDef] = &[
    // CB1 (recognition active): 8 frozen command-boundary cases
    CaseDef {
        name: "cb1_doc_10k_wire_add",
        budget: "CB1-standard",
        default_obs: 1000,
        kind: CaseKind::Cb1DocWireAdd,
    },
    CaseDef {
        name: "cb1_doc_10k_wire_delete",
        budget: "CB1-standard",
        default_obs: 1000,
        kind: CaseKind::Cb1DocWireDelete,
    },
    CaseDef {
        name: "cb1_doc_10k_move_100",
        budget: "CB1-bulk",
        default_obs: 1000,
        kind: CaseKind::Cb1DocMove100,
    },
    CaseDef {
        name: "cb1_doc_10k_move_100_connected",
        budget: "CB1-bulk",
        default_obs: 1000,
        kind: CaseKind::Cb1DocMove100Connected,
    },
    CaseDef {
        name: "cb1_doc_chain_20k_add",
        budget: "CB1-standard",
        default_obs: 1000,
        kind: CaseKind::Cb1DocChain20kAdd,
    },
    CaseDef {
        name: "cb1_doc_chain_20k_delete",
        budget: "CB1-standard",
        default_obs: 1000,
        kind: CaseKind::Cb1DocChain20kDelete,
    },
    CaseDef {
        name: "cb1_doc_label_bridge_add",
        budget: "CB1-bulk",
        default_obs: 1000,
        kind: CaseKind::Cb1DocLabelBridgeAdd,
    },
    CaseDef {
        name: "cb1_doc_label_bridge_delete",
        budget: "CB1-bulk",
        default_obs: 1000,
        kind: CaseKind::Cb1DocLabelBridgeDelete,
    },
    // CB1 (recognition active): C1.7/C1.8/C3.3 apply/undo comparability cases on Parts10k
    CaseDef {
        name: "cb1_move_100_parts_10k_apply",
        budget: "CB1-bulk",
        default_obs: 100,
        kind: CaseKind::Cb1Move100PartsApply,
    },
    CaseDef {
        name: "cb1_move_100_parts_10k_undo",
        budget: "CB1-bulk",
        default_obs: 100,
        kind: CaseKind::Cb1Move100PartsUndo,
    },
    CaseDef {
        name: "cb1_move_100_wires_10k_apply",
        budget: "CB1-standard",
        default_obs: 100,
        kind: CaseKind::Cb1Move100WiresApply,
    },
    CaseDef {
        name: "cb1_move_100_wires_10k_undo",
        budget: "CB1-standard",
        default_obs: 100,
        kind: CaseKind::Cb1Move100WiresUndo,
    },
    CaseDef {
        name: "cb1_move_100_mixed_10k_apply",
        budget: "CB1-bulk",
        default_obs: 100,
        kind: CaseKind::Cb1Move100MixedApply,
    },
    CaseDef {
        name: "cb1_move_100_mixed_10k_undo",
        budget: "CB1-standard",
        default_obs: 100,
        kind: CaseKind::Cb1Move100MixedUndo,
    },
    // CB1 (recognition active): Modelled10k
    CaseDef {
        name: "cb1_modelled_10k_wire_add",
        budget: "CB1-standard",
        default_obs: 1000,
        kind: CaseKind::Cb1Modelled10kWireAdd,
    },
    CaseDef {
        name: "cb1_modelled_10k_wire_delete",
        budget: "CB1-standard",
        default_obs: 1000,
        kind: CaseKind::Cb1Modelled10kWireDelete,
    },
    CaseDef {
        name: "cb1_modelled_10k_tier1_toggle",
        budget: "CB1-standard",
        default_obs: 1000,
        kind: CaseKind::Cb1Modelled10kTier1Toggle,
    },
    CaseDef {
        name: "cb1_modelled_10k_move_100_parts_apply",
        budget: "CB1-bulk",
        default_obs: 100,
        kind: CaseKind::Cb1Modelled10kMove100PartsApply,
    },
    CaseDef {
        name: "cb1_modelled_10k_move_100_parts_undo",
        budget: "CB1-bulk",
        default_obs: 100,
        kind: CaseKind::Cb1Modelled10kMove100PartsUndo,
    },
    // CB1 (recognition active): connected_roles_10k
    CaseDef {
        name: "cb1_connected_roles_10k_wire_add",
        budget: "CB1-standard",
        default_obs: 1000,
        kind: CaseKind::Cb1ConnectedRoles10kWireAdd,
    },
    CaseDef {
        name: "cb1_connected_roles_10k_wire_delete",
        budget: "CB1-standard",
        default_obs: 1000,
        kind: CaseKind::Cb1ConnectedRoles10kWireDelete,
    },
    // CB8: recognition_sheet_10k
    CaseDef {
        name: "cb8_rematch_one_part_rec10k_apply",
        budget: "CB8",
        default_obs: 200,
        kind: CaseKind::Cb8RematchApply,
    },
    CaseDef {
        name: "cb8_rematch_one_part_rec10k_undo",
        budget: "CB8",
        default_obs: 200,
        kind: CaseKind::Cb8RematchUndo,
    },
    CaseDef {
        name: "cb8_full_pass_rec10k",
        budget: "CB8-record",
        default_obs: 20,
        kind: CaseKind::Cb8FullPass,
    },
    CaseDef {
        name: "cb8_channels_build_rec10k",
        budget: "C4.2-record",
        default_obs: 20,
        kind: CaseKind::Cb8ChannelsBuild,
    },
    CaseDef {
        name: "cb8_power_graph_build_rec10k",
        budget: "C4.3-record",
        default_obs: 20,
        kind: CaseKind::Cb8PowerGraphBuild,
    },
    // Non-rotating diagnostics
    CaseDef {
        name: "c4_rec10k_counts",
        budget: "C4-check",
        default_obs: 1,
        kind: CaseKind::C4Rec10kCounts,
    },
    CaseDef {
        name: "c4_eval_audit",
        budget: "C4-audit",
        default_obs: 1,
        kind: CaseKind::C4EvalAudit,
    },
];

struct Samples {
    elapsed_ns: Vec<u64>,
    circuit_ns: Option<Vec<u64>>,
    rec_ns: Option<Vec<u64>>,
    apply_ns: Option<Vec<u64>>,
}

impl Samples {
    fn plain(elapsed_ns: Vec<u64>) -> Self {
        Self {
            elapsed_ns,
            circuit_ns: None,
            rec_ns: None,
            apply_ns: None,
        }
    }

    fn cb1(
        elapsed_ns: Vec<u64>,
        circuit_ns: Vec<u64>,
        rec_ns: Vec<u64>,
        apply_ns: Option<Vec<u64>>,
    ) -> Self {
        Self {
            elapsed_ns,
            circuit_ns: Some(circuit_ns),
            rec_ns: Some(rec_ns),
            apply_ns,
        }
    }
}

#[inline]
fn duration_ns(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX).max(1)
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn detach_follow() -> FollowPolicy {
    FollowPolicy::new(false, 10, false).expect("valid follow policy")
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

fn make_two_pin_def(
    symbols: &SymbolLibrary,
    source_id: &str,
    hash_byte: u8,
    roles: [PinRole; 2],
    prim: PrimitiveKind,
) -> Arc<EmbeddedPartDef> {
    let sym_id = symbols.by_name("Resistor-IEEE-Standard").expect("resistor");
    let local_pins = vec![
        Pt { x: 0, y: 0 },
        Pt {
            x: 0,
            y: 2 * PIN_LATTICE_NM,
        },
    ];
    let local_bounds = Rect::new(
        Pt {
            x: -PIN_LATTICE_NM,
            y: -PIN_LATTICE_NM,
        },
        Pt {
            x: PIN_LATTICE_NM,
            y: 3 * PIN_LATTICE_NM,
        },
    )
    .expect("valid bounds");
    Arc::new(EmbeddedPartDef {
        source_id: Arc::from(source_id),
        content_hash: Some([hash_byte; 32]),
        name: Arc::from(source_id),
        category: Arc::from("Bench"),
        description: Arc::from("C4.4 connected role fixture part"),
        designator_prefix: Arc::from("CR"),
        symbol: sym_id,
        local_pins,
        local_bounds,
        pins: vec![
            EmbeddedPin {
                number: Arc::from("1"),
                name: Arc::from("p1"),
                role: roles[0],
            },
            EmbeddedPin {
                number: Arc::from("2"),
                name: Arc::from("p2"),
                role: roles[1],
            },
        ],
        params: Vec::new(),
        primary_param: None,
        sim: EmbeddedSimBinding::Primitive {
            kind: prim,
            terminals: vec![0, 1],
        },
    })
}

/// Deterministic 10,000-part connected role-bearing sheet (`C3.3` continuity).
fn connected_roles_10k() -> (Doc, Wire, WireId) {
    let symbols = SymbolLibrary::builtin();
    let def_drv = make_two_pin_def(
        &symbols,
        "bench:c44-role-drv",
        0x41,
        [PinRole::Output, PinRole::Ground],
        PrimitiveKind::Resistor,
    );
    let def_load = make_two_pin_def(
        &symbols,
        "bench:c44-role-load",
        0x42,
        [PinRole::Input, PinRole::Ground],
        PrimitiveKind::Resistor,
    );
    let def_pass = make_two_pin_def(
        &symbols,
        "bench:c44-role-pass",
        0x43,
        [PinRole::Passive, PinRole::Ground],
        PrimitiveKind::Resistor,
    );

    let pitch = 4 * PIN_LATTICE_NM;
    let row_pitch = 8 * PIN_LATTICE_NM;
    let mut doc = Doc::new();
    let mut wires: Vec<Wire> = Vec::with_capacity(15_000);
    let mut add_wire_candidate: Option<Wire> = None;
    let mut delete_wire_target: Option<Wire> = None;
    let mut idx = 0usize;

    for b in 0..2_500usize {
        let b_col = (b % 25) as i32;
        let b_row = (b / 25) as i32;
        let bx = (b_col * 4 - 50) * pitch;
        let by = (b_row - 50) * row_pitch;

        let defs: [&Arc<EmbeddedPartDef>; 4] = if b == 0 {
            [&def_drv, &def_load, &def_drv, &def_load]
        } else if b == 1 {
            [&def_drv, &def_pass, &def_load, &def_load]
        } else if b % 10 == 2 {
            [&def_load, &def_load, &def_drv, &def_pass]
        } else if b % 10 == 3 {
            [&def_drv, &def_drv, &def_load, &def_pass]
        } else {
            [&def_drv, &def_load, &def_pass, &def_load]
        };

        let mut pin0_pts = [Pt { x: 0, y: 0 }; 4];
        let mut pin1_pts = [Pt { x: 0, y: 0 }; 4];
        for (slot, def) in defs.iter().enumerate() {
            idx += 1;
            let at = Pt {
                x: bx + (slot as i32) * pitch,
                y: by,
            };
            let change = doc
                .apply(Command::PlacePart {
                    part: Part {
                        symbol: def.symbol,
                        at,
                        orient: Orient::IDENTITY,
                        designator: Arc::from(format!("CR{idx}")),
                        value: Arc::from("1k"),
                    },
                    local_pins: def.local_pins.clone(),
                    local_bounds: def.local_bounds,
                    def: PlaceDef::Embed(Arc::clone(def)),
                    params: Params::new(),
                })
                .expect("place connected_roles_10k part");
            let [ItemId::Part(pid)] = change.added[..] else {
                panic!("one part placed");
            };
            let pins = doc.pins(pid).expect("pins");
            pin0_pts[slot] = pins[0];
            pin1_pts[slot] = pins[1];
        }

        for slot in 0..3 {
            wires.push(Wire {
                a: pin1_pts[slot],
                b: pin1_pts[slot + 1],
            });
        }
        doc.apply(Command::AddLabel(Label {
            at: pin1_pts[0],
            text: Arc::from("0"),
        }))
        .expect("ground label");

        if b == 0 {
            wires.push(Wire {
                a: pin0_pts[0],
                b: pin0_pts[1],
            });
            wires.push(Wire {
                a: pin0_pts[2],
                b: pin0_pts[3],
            });
            add_wire_candidate = Some(Wire {
                a: pin0_pts[1],
                b: pin0_pts[2],
            });
        } else if b == 1 {
            wires.push(Wire {
                a: pin0_pts[0],
                b: pin0_pts[1],
            });
            let bridge = Wire {
                a: pin0_pts[1],
                b: pin0_pts[2],
            };
            wires.push(bridge);
            delete_wire_target = Some(bridge);
            wires.push(Wire {
                a: pin0_pts[2],
                b: pin0_pts[3],
            });
        } else if b % 10 == 2 {
            wires.push(Wire {
                a: pin0_pts[0],
                b: pin0_pts[1],
            });
            wires.push(Wire {
                a: pin0_pts[2],
                b: pin0_pts[3],
            });
        } else {
            for slot in 0..3 {
                wires.push(Wire {
                    a: pin0_pts[slot],
                    b: pin0_pts[slot + 1],
                });
            }
        }
    }

    assert_eq!(idx, 10_000, "connected_roles_10k must place 10,000 parts");
    let wire_change = doc
        .apply(Command::AddWires(wires))
        .expect("add connected_roles_10k wires");
    let del_target = delete_wire_target.expect("block1 delete wire");
    let delete_wire_id = wire_change
        .added
        .iter()
        .find_map(|item| match item {
            ItemId::Wire(id) if doc.wire(*id) == Some(&del_target) => Some(*id),
            _ => None,
        })
        .expect("block1 delete wire id");

    (
        doc,
        add_wire_candidate.expect("block0 add wire"),
        delete_wire_id,
    )
}

/// Exact `recognition_sheet_10k` from `crates/omnia-bench/benches/circuit.rs` (`CB8`, `C4.1`):
/// 1,250 cells of eight catalog parts (10,000 parts), every net joined by labels at the pins.
/// Per cell: divider, non-inverting op-amp amplifier, RC low-pass, decoupling capacitor
/// (5,000 structures, 0 truncated).
fn recognition_sheet_10k() -> (Doc, Vec<PartId>) {
    const CELLS: usize = 1_250;
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();
    let mut ids = Vec::with_capacity(CELLS * 8);
    let columns = 100usize;
    let rows = (CELLS * 8).div_ceil(columns);
    let pitch = 15 * PIN_LATTICE_NM;
    let place = |doc: &mut Doc,
                 ids: &mut Vec<PartId>,
                 source: &str,
                 des: String,
                 value: Option<&str>,
                 nets: &[&str]| {
        let k = ids.len();
        let at = Pt {
            x: (k % columns) as i32 * pitch
                - (columns as i32 - 1) * pitch / 2 / PIN_LATTICE_NM * PIN_LATTICE_NM,
            y: (k / columns) as i32 * pitch
                - (rows as i32 - 1) * pitch / 2 / PIN_LATTICE_NM * PIN_LATTICE_NM,
        };
        let cmd = catalog
            .place_command_with_value(source, at, Orient::IDENTITY, Arc::from(des), value)
            .expect("catalog placement");
        let change = doc.apply(cmd).expect("place");
        let [ItemId::Part(id)] = change.added[..] else {
            panic!("expected one part");
        };
        let pins = doc.pins(id).expect("live part").to_vec();
        for (pin, net) in pins.iter().zip(nets) {
            doc.apply(Command::AddLabel(Label {
                at: *pin,
                text: Arc::from(*net),
            }))
            .expect("label");
        }
        ids.push(id);
    };
    for c in 0..CELLS {
        let (t, n, o, f) = (
            format!("T{c}"),
            format!("N{c}"),
            format!("O{c}"),
            format!("F{c}"),
        );
        let r = "omnia:resistor";
        let cap = "omnia:capacitor";
        place(
            &mut doc,
            &mut ids,
            r,
            format!("R{c}a"),
            Some("10k"),
            &["VCC", &t],
        );
        place(
            &mut doc,
            &mut ids,
            r,
            format!("R{c}b"),
            Some("10k"),
            &[&t, "0"],
        );
        place(
            &mut doc,
            &mut ids,
            "omnia:opamp-generic",
            format!("U{c}"),
            None,
            &[&t, &n, &o, "VCC", "0"],
        );
        place(
            &mut doc,
            &mut ids,
            r,
            format!("R{c}c"),
            Some("90k"),
            &[&o, &n],
        );
        place(
            &mut doc,
            &mut ids,
            r,
            format!("R{c}d"),
            Some("10k"),
            &[&n, "0"],
        );
        place(
            &mut doc,
            &mut ids,
            r,
            format!("R{c}e"),
            Some("1k"),
            &[&o, &f],
        );
        place(
            &mut doc,
            &mut ids,
            cap,
            format!("C{c}a"),
            Some("100n"),
            &[&f, "0"],
        );
        place(
            &mut doc,
            &mut ids,
            cap,
            format!("C{c}b"),
            Some("100n"),
            &["VCC", "0"],
        );
    }
    (doc, ids)
}

fn check_move(doc: &Doc, items: &[ItemId], delta: Pt, orig_at: &[Pt], moved: bool) {
    for (item, &orig) in items.iter().zip(orig_at.iter()) {
        let ItemId::Part(id) = *item else {
            panic!("parts only");
        };
        let expected = if moved { orig + delta } else { orig };
        assert_eq!(doc.part(id).unwrap().at, expected);
    }
}

fn select_movable_items(
    doc: &Doc,
    candidates: impl IntoIterator<Item = ItemId>,
    limit: usize,
    delta: Pt,
    follow: FollowPolicy,
) -> Vec<ItemId> {
    let mut scratch = doc.fork();
    let mut chosen = Vec::with_capacity(limit);
    for item in candidates {
        if chosen.len() == limit {
            break;
        }
        if scratch
            .apply(Command::Move {
                items: vec![item],
                delta,
                follow,
            })
            .is_ok()
        {
            scratch.undo().expect("undo setup probe");
            chosen.push(item);
        }
    }
    assert_eq!(
        chosen.len(),
        limit,
        "expected {limit} W5.1-valid movable items, found {}",
        chosen.len()
    );
    scratch
        .apply(Command::Move {
            items: chosen.clone(),
            delta,
            follow,
        })
        .expect("combined selected items must validate under W5.1");
    chosen
}

enum Expect {
    Move,
    AddLabel,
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
        Expect::Move => {
            assert!(change.dirty.is_some(), "frozen move must be effective");
        }
        Expect::AddLabel => {
            assert!(
                matches!(change.added[..], [ItemId::Label(_)]),
                "frozen label add must add one label"
            );
            assert!(
                change.removed.is_empty(),
                "frozen label add must remove nothing"
            );
        }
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
    }
}

fn run_cb1_doc_case(
    mut doc: Doc,
    reference: &Doc,
    n_obs: usize,
    mut build: impl FnMut() -> Command,
    expect: Expect,
    check: impl Fn(&Doc, &Circuit, bool),
) -> Samples {
    let symbols = SymbolLibrary::builtin();
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut journal = Journal::open(&circuit, &doc);
    let mut outline_cache = OutlineCache::build(&circuit, &doc, &symbols);
    let mut recognition = Recognition::build(&circuit, &doc, &symbols);

    // Warm-up cycle (CINV6).
    {
        check(&doc, &circuit, false);
        let wires_before = doc.wires().count();
        let warm_a = doc.apply(build()).expect("warm apply");
        let wires_after = doc.wires().count();
        verify_expect(&doc, &warm_a, &expect, wires_before, wires_after, 0);
        circuit.update(&doc, &symbols, &warm_a);
        journal.record(&circuit, &doc, &warm_a);
        outline_cache.update(&circuit, &doc, &symbols, &warm_a);
        let o_a = recognition.update(&circuit, &doc, &symbols, &warm_a);
        assert!(
            matches!(o_a, RematchOutcome::Local { .. }),
            "CB1 warm apply recognition must rematch locally, got {o_a:?}"
        );
        check(&doc, &circuit, true);
        let warm_u = doc.undo().expect("warm undo");
        circuit.update(&doc, &symbols, &warm_u);
        journal.record(&circuit, &doc, &warm_u);
        outline_cache.update(&circuit, &doc, &symbols, &warm_u);
        let o_u = recognition.update(&circuit, &doc, &symbols, &warm_u);
        assert!(
            matches!(o_u, RematchOutcome::Local { .. }),
            "CB1 warm undo recognition must rematch locally, got {o_u:?}"
        );
        check(&doc, &circuit, false);
        assert!(doc.content_eq(reference), "warm undo must restore doc");
    }

    let mut elapsed_ns = Vec::with_capacity(n_obs);
    let mut circuit_ns = Vec::with_capacity(n_obs);
    let mut rec_ns = Vec::with_capacity(n_obs);
    let mut apply_ns = Vec::with_capacity(n_obs);
    for obs in 0..n_obs {
        check(&doc, &circuit, false);
        let cmd = build();
        let wires_before = doc.wires().count();
        let t_apply = Instant::now();
        let change = black_box(doc.apply(black_box(cmd))).expect("frozen command validates");
        let a_ns = duration_ns(t_apply.elapsed());
        let wires_after = doc.wires().count();
        verify_expect(&doc, &change, &expect, wires_before, wires_after, obs + 1);

        let t0 = Instant::now();
        circuit.update(&doc, &symbols, &change);
        journal.record(&circuit, &doc, &change);
        outline_cache.update(&circuit, &doc, &symbols, &change);
        let t1 = Instant::now();
        let outcome = recognition.update(&circuit, &doc, &symbols, &change);
        let t2 = Instant::now();
        assert!(
            matches!(outcome, RematchOutcome::Local { .. }),
            "CB1 apply recognition must rematch locally, got {outcome:?}"
        );
        let c_ns = duration_ns(t1.duration_since(t0));
        let r_ns = duration_ns(t2.duration_since(t1));
        let e_ns = duration_ns(t2.duration_since(t0));
        black_box((circuit.revision(), recognition.structures().len()));

        check(&doc, &circuit, true);
        apply_ns.push(a_ns);
        circuit_ns.push(c_ns);
        rec_ns.push(r_ns);
        elapsed_ns.push(e_ns);

        let undo_change = black_box(doc.undo()).expect("undo restores starting state");
        circuit.update(&doc, &symbols, &undo_change);
        journal.record(&circuit, &doc, &undo_change);
        outline_cache.update(&circuit, &doc, &symbols, &undo_change);
        let o_u = recognition.update(&circuit, &doc, &symbols, &undo_change);
        assert!(
            matches!(o_u, RematchOutcome::Local { .. }),
            "CB1 undo recognition must rematch locally, got {o_u:?}"
        );
        check(&doc, &circuit, false);
    }
    assert!(doc.content_eq(reference), "INV4: content restored");
    Samples::cb1(elapsed_ns, circuit_ns, rec_ns, Some(apply_ns))
}

fn run_cb1_move_case(
    doc: &mut Doc,
    items: &[ItemId],
    delta: Pt,
    measure_undo: bool,
    n_obs: usize,
) -> Samples {
    let symbols = SymbolLibrary::builtin();
    let follow = detach_follow();
    let mut circuit = Circuit::build(doc, &symbols);
    let mut journal = Journal::open(&circuit, doc);
    let mut outline_cache = OutlineCache::build(&circuit, doc, &symbols);
    let mut recognition = Recognition::build(&circuit, doc, &symbols);

    let warm_a = doc
        .apply(Command::Move {
            follow,
            items: items.to_vec(),
            delta,
        })
        .expect("warm apply");
    circuit.update(doc, &symbols, &warm_a);
    journal.record(&circuit, doc, &warm_a);
    outline_cache.update(&circuit, doc, &symbols, &warm_a);
    let o_wa = recognition.update(&circuit, doc, &symbols, &warm_a);
    assert!(
        matches!(o_wa, RematchOutcome::Local { .. }),
        "CB1 move warm apply recognition must rematch locally, got {o_wa:?}"
    );
    let warm_u = doc.undo().expect("warm undo");
    circuit.update(doc, &symbols, &warm_u);
    journal.record(&circuit, doc, &warm_u);
    outline_cache.update(&circuit, doc, &symbols, &warm_u);
    let o_wu = recognition.update(&circuit, doc, &symbols, &warm_u);
    assert!(
        matches!(o_wu, RematchOutcome::Local { .. }),
        "CB1 move warm undo recognition must rematch locally, got {o_wu:?}"
    );

    let mut elapsed_ns = Vec::with_capacity(n_obs);
    let mut circuit_ns = Vec::with_capacity(n_obs);
    let mut rec_ns = Vec::with_capacity(n_obs);
    for _ in 0..n_obs {
        let ca = doc
            .apply(Command::Move {
                follow,
                items: items.to_vec(),
                delta,
            })
            .expect("bench apply");
        let t0 = Instant::now();
        circuit.update(doc, &symbols, &ca);
        journal.record(&circuit, doc, &ca);
        outline_cache.update(&circuit, doc, &symbols, &ca);
        let t1 = Instant::now();
        let oa = recognition.update(&circuit, doc, &symbols, &ca);
        let t2 = Instant::now();
        assert!(
            matches!(oa, RematchOutcome::Local { .. }),
            "CB1 move apply recognition must rematch locally, got {oa:?}"
        );
        let a_c = duration_ns(t1.duration_since(t0));
        let a_r = duration_ns(t2.duration_since(t1));
        let a_e = duration_ns(t2.duration_since(t0));
        black_box((circuit.revision(), recognition.structures().len()));

        let cu = doc.undo().expect("bench undo");
        let u0 = Instant::now();
        circuit.update(doc, &symbols, &cu);
        journal.record(&circuit, doc, &cu);
        outline_cache.update(&circuit, doc, &symbols, &cu);
        let u1 = Instant::now();
        let ou = recognition.update(&circuit, doc, &symbols, &cu);
        let u2 = Instant::now();
        assert!(
            matches!(ou, RematchOutcome::Local { .. }),
            "CB1 move undo recognition must rematch locally, got {ou:?}"
        );
        let u_c = duration_ns(u1.duration_since(u0));
        let u_r = duration_ns(u2.duration_since(u1));
        let u_e = duration_ns(u2.duration_since(u0));
        black_box((circuit.revision(), recognition.structures().len()));

        if measure_undo {
            elapsed_ns.push(u_e);
            circuit_ns.push(u_c);
            rec_ns.push(u_r);
        } else {
            elapsed_ns.push(a_e);
            circuit_ns.push(a_c);
            rec_ns.push(a_r);
        }
    }
    Samples::cb1(elapsed_ns, circuit_ns, rec_ns, None)
}

fn setup_modelled_tier1_toggle() -> (Doc, Doc, Pt, usize) {
    let symbols = SymbolLibrary::builtin();
    let mut doc = generate(StressSheet::Modelled10k, SEED);
    let circuit = Circuit::build(&doc, &symbols);
    let base_tier1 = circuit.tier1_findings().len();

    let mut outputs: Vec<(PartId, u32)> = Vec::new();
    for pr in circuit.part_rows() {
        let pid = circuit.part_id(pr);
        for pin_row in circuit.part_pin_rows(pr) {
            if circuit.pin_role(pin_row) == CircuitPinRole::Output {
                outputs.push((pid, circuit.pin_index(pin_row)));
                break;
            }
        }
        if outputs.len() == 2 {
            break;
        }
    }
    assert_eq!(outputs.len(), 2);
    let pt0 = doc.pins(outputs[0].0).expect("pins")[outputs[0].1 as usize];
    let pt1 = doc.pins(outputs[1].0).expect("pins")[outputs[1].1 as usize];
    doc.apply(Command::AddLabel(Label {
        at: pt0,
        text: Arc::from("T1_CONFLICT"),
    }))
    .expect("seed first output label");
    let reference = doc.fork();
    let pre_circuit = Circuit::build(&doc, &symbols);
    assert_eq!(pre_circuit.tier1_findings().len(), base_tier1);
    (doc, reference, pt1, base_tier1)
}

fn run_cb8_rematch_case(measure_undo: bool, n_obs: usize) -> Samples {
    let symbols = SymbolLibrary::builtin();
    let follow = detach_follow();
    let delta = Pt {
        x: GRID_NM,
        y: GRID_NM,
    };
    let (mut doc, part_ids) = recognition_sheet_10k();
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut journal = Journal::open(&circuit, &doc);
    let mut outline_cache = OutlineCache::build(&circuit, &doc, &symbols);
    let mut rec = Recognition::build(&circuit, &doc, &symbols);

    assert_eq!(
        rec.structures().len(),
        1_250 * 4,
        "recognition_sheet_10k must yield 5,000 structures"
    );
    assert!(
        rec.truncated().is_empty(),
        "recognition_sheet_10k must have 0 truncated anchors"
    );

    let mut rng = SEED ^ 0xC4_1C_B8;
    let targets: Vec<PartId> = (0..TARGET_POOL_LEN)
        .map(|_| part_ids[(splitmix64(&mut rng) as usize) % part_ids.len()])
        .collect();

    let mut step = |idx: usize| -> ((u64, u64, u64), (u64, u64, u64)) {
        let ta = Instant::now();
        let ca = doc
            .apply(Command::Move {
                follow,
                items: vec![ItemId::Part(targets[idx % targets.len()])],
                delta,
            })
            .expect("CB8 single-part move applies");
        let a_apply = duration_ns(ta.elapsed());
        let tc0 = Instant::now();
        circuit.update(&doc, &symbols, &ca);
        journal.record(&circuit, &doc, &ca);
        outline_cache.update(&circuit, &doc, &symbols, &ca);
        let tc1 = Instant::now();
        let oa = rec.update(&circuit, &doc, &symbols, &ca);
        let tc2 = Instant::now();
        assert!(
            matches!(oa, RematchOutcome::Local { .. }),
            "CB8 apply must rematch locally, got {oa:?}"
        );
        assert!(rec.truncated().is_empty());
        let a_circ = duration_ns(tc1.duration_since(tc0));
        let a_rec = duration_ns(tc2.duration_since(tc1));

        let tu = Instant::now();
        let cu = doc.undo().expect("CB8 undo");
        let u_apply = duration_ns(tu.elapsed());
        let utc0 = Instant::now();
        circuit.update(&doc, &symbols, &cu);
        journal.record(&circuit, &doc, &cu);
        outline_cache.update(&circuit, &doc, &symbols, &cu);
        let utc1 = Instant::now();
        let ou = rec.update(&circuit, &doc, &symbols, &cu);
        let utc2 = Instant::now();
        assert!(
            matches!(ou, RematchOutcome::Local { .. }),
            "CB8 undo must rematch locally, got {ou:?}"
        );
        assert!(rec.truncated().is_empty());
        let u_circ = duration_ns(utc1.duration_since(utc0));
        let u_rec = duration_ns(utc2.duration_since(utc1));
        black_box(rec.structures().len());
        ((a_apply, a_circ, a_rec), (u_apply, u_circ, u_rec))
    };

    // Warm pass (CINV6).
    for idx in 0..TARGET_POOL_LEN {
        step(idx);
    }

    let mut elapsed_ns = Vec::with_capacity(n_obs);
    let mut circuit_ns = Vec::with_capacity(n_obs);
    let mut rec_ns = Vec::with_capacity(n_obs);
    let mut apply_ns = Vec::with_capacity(n_obs);
    for iter in 0..n_obs {
        let (a, u) = step(iter);
        let (ap, ci, re) = if measure_undo { u } else { a };
        // CB8 times Recognition::update (`elapsed_ns = rec_ns`); `circuit_ns` and `apply_ns` are
        // recorded alongside for end-to-end cost visibility.
        elapsed_ns.push(re);
        circuit_ns.push(ci);
        rec_ns.push(re);
        apply_ns.push(ap);
    }
    Samples::cb1(elapsed_ns, circuit_ns, rec_ns, Some(apply_ns))
}

fn run_cb8_full_pass(n_obs: usize) -> Samples {
    let symbols = SymbolLibrary::builtin();
    let (doc, _) = recognition_sheet_10k();
    let circuit = Circuit::build(&doc, &symbols);

    let warm = Recognition::build(&circuit, &doc, &symbols);
    let expected = warm.structures().len();
    assert_eq!(expected, 1_250 * 4);
    assert!(warm.truncated().is_empty());
    black_box(expected);

    let mut samples = Vec::with_capacity(n_obs);
    for _ in 0..n_obs {
        let t0 = Instant::now();
        let rec = Recognition::build(&circuit, &doc, &symbols);
        let ns = duration_ns(t0.elapsed());
        assert_eq!(rec.structures().len(), expected);
        black_box(rec.structures().len());
        samples.push(ns);
    }
    Samples::plain(samples)
}

fn run_cb8_channels_build(n_obs: usize) -> Samples {
    let symbols = SymbolLibrary::builtin();
    let (doc, _) = recognition_sheet_10k();
    let circuit = Circuit::build(&doc, &symbols);
    let rec = Recognition::build(&circuit, &doc, &symbols);

    let warm = Channels::build(&circuit, &doc, &rec);
    let expected_groups = warm.groups().len();
    assert!(expected_groups > 0);
    assert!(warm.skipped().is_empty());
    black_box(expected_groups);

    let mut samples = Vec::with_capacity(n_obs);
    for _ in 0..n_obs {
        let t0 = Instant::now();
        let ch = Channels::build(&circuit, &doc, &rec);
        let ns = duration_ns(t0.elapsed());
        assert_eq!(ch.groups().len(), expected_groups);
        black_box(ch.groups().len());
        samples.push(ns);
    }
    Samples::plain(samples)
}

fn run_cb8_power_graph_build(n_obs: usize) -> Samples {
    let symbols = SymbolLibrary::builtin();
    let (doc, _) = recognition_sheet_10k();
    let circuit = Circuit::build(&doc, &symbols);

    let warm = PowerGraph::build(&circuit, &doc);
    let expected_rails = warm.rails.len();
    assert!(expected_rails > 0);
    black_box(expected_rails);

    let mut samples = Vec::with_capacity(n_obs);
    for _ in 0..n_obs {
        let t0 = Instant::now();
        let pg = PowerGraph::build(&circuit, &doc);
        let ns = duration_ns(t0.elapsed());
        assert_eq!(pg.rails.len(), expected_rails);
        black_box(pg.rails.len());
        samples.push(ns);
    }
    Samples::plain(samples)
}

fn ensure_parent(path: &str) {
    if let Some(parent) = Path::new(path).parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).expect("create CSV parent dir");
    }
}

fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_owned()
    }
}

fn evidence_str(e: EvidenceTier) -> &'static str {
    match e {
        EvidenceTier::Declared => "declared",
        EvidenceTier::Exact => "exact",
        EvidenceTier::Derived => "derived",
        EvidenceTier::Heuristic => "heuristic",
        EvidenceTier::Suggested => "suggested",
    }
}

fn net_kind_str(k: NetKind) -> &'static str {
    match k {
        NetKind::Signal => "signal",
        NetKind::Power => "power",
        NetKind::Ground => "ground",
    }
}

fn rail_evidence_desc(doc: &Doc, ev: &RailEvidence) -> String {
    match ev {
        RailEvidence::PowerSymbol(id) => {
            format!("power_symbol:{}", doc.part(*id).unwrap().designator)
        }
        RailEvidence::PowerPin { part, pin } => {
            format!("power_pin:{}.#{}", doc.part(*part).unwrap().designator, pin)
        }
        RailEvidence::Name(name) => format!("name:{name}"),
        RailEvidence::RegulatorOutput(id) => {
            format!("regulator_output:{}", doc.part(*id).unwrap().designator)
        }
        RailEvidence::DecouplingBank(ids) => {
            let names: Vec<_> = ids
                .iter()
                .map(|id| doc.part(*id).unwrap().designator.to_string())
                .collect();
            format!("decoupling_bank:{}", names.join("+"))
        }
    }
}

fn run_c4_rec10k_counts(csv_path: Option<&str>) {
    let symbols = SymbolLibrary::builtin();
    let (doc, _) = recognition_sheet_10k();
    let circuit = Circuit::build(&doc, &symbols);
    let rec = Recognition::build(&circuit, &doc, &symbols);
    let ch = Channels::build(&circuit, &doc, &rec);
    let pg = PowerGraph::build(&circuit, &doc);

    let mut by_kind: BTreeMap<&'static str, usize> = BTreeMap::new();
    for s in rec.structures() {
        *by_kind.entry(s.kind().as_str()).or_default() += 1;
    }
    let total_channel_members: usize = ch.groups().iter().map(|g| g.channels().len()).sum();
    let total_outliers: usize = ch.groups().iter().map(|g| g.outliers().len()).sum();

    assert_eq!(circuit.part_count(), 10_000);
    assert_eq!(rec.structures().len(), 5_000);
    assert!(rec.truncated().is_empty());
    assert!(ch.skipped().is_empty());

    let mut rows: Vec<(String, String)> = Vec::new();
    rows.push(("parts".to_owned(), circuit.part_count().to_string()));
    rows.push(("nets".to_owned(), circuit.net_count().to_string()));
    rows.push(("structures".to_owned(), rec.structures().len().to_string()));
    rows.push(("truncated".to_owned(), rec.truncated().len().to_string()));
    for (k, v) in &by_kind {
        rows.push((format!("kind.{k}"), v.to_string()));
    }
    rows.push(("channel_groups".to_owned(), ch.groups().len().to_string()));
    rows.push((
        "channel_members".to_owned(),
        total_channel_members.to_string(),
    ));
    rows.push(("channel_outliers".to_owned(), total_outliers.to_string()));
    rows.push(("channel_skipped".to_owned(), ch.skipped().len().to_string()));
    rows.push(("rails".to_owned(), pg.rails.len().to_string()));
    rows.push(("regulators".to_owned(), pg.regulators.len().to_string()));

    for (k, v) in &rows {
        println!("c4_rec10k_counts {k}={v}");
    }
    if let Some(path) = csv_path {
        ensure_parent(path);
        let file = File::create(path).expect("create rec10k counts CSV");
        let mut w = BufWriter::new(file);
        writeln!(w, "metric,value").expect("write header");
        for (k, v) in &rows {
            writeln!(w, "{},{}", csv_escape(k), csv_escape(v)).expect("write row");
        }
        w.flush().expect("flush");
    }
}

// ---------------------------------------------------------------------------------------------
// Regulator and CQ12 evaluation fixtures (using tests/fixtures/regulator.rs verbatim)
// ---------------------------------------------------------------------------------------------

fn definition(symbols: &SymbolLibrary, name: &str) -> EmbeddedPartDef {
    let symbol = symbols.by_name(name).unwrap();
    let sym = symbols.get(symbol);
    EmbeddedPartDef {
        source_id: Arc::from("c4-4-audit:fixture"),
        content_hash: None,
        name: Arc::from("fixture"),
        category: Arc::from("Tests"),
        description: Arc::from("C4.4 regulator/CQ12 fixture"),
        designator_prefix: Arc::from("U"),
        symbol,
        local_pins: sym.pins.iter().map(|p| p.at).collect(),
        local_bounds: sym.bounds,
        pins: sym
            .pins
            .iter()
            .map(|p| EmbeddedPin {
                number: Arc::from(p.number),
                name: Arc::from(p.number),
                role: PinRole::Passive,
            })
            .collect(),
        params: vec![],
        primary_param: None,
        sim: EmbeddedSimBinding::None,
    }
}

include!("regulator.rs");

fn reg_place(doc: &mut Doc, def: Arc<EmbeddedPartDef>, x: i32, name: &str) -> PartId {
    let change = doc
        .apply(Command::PlacePart {
            part: Part {
                symbol: def.symbol,
                at: Pt {
                    x: x * 50_800_000,
                    y: 0,
                },
                orient: Orient::IDENTITY,
                designator: Arc::from(name),
                value: Arc::from(""),
            },
            local_pins: def.local_pins.clone(),
            local_bounds: def.local_bounds,
            def: PlaceDef::Embed(def),
            params: Params::new(),
        })
        .expect("place reg fixture part");
    let [ItemId::Part(id)] = change.added[..] else {
        panic!("one part");
    };
    id
}

fn reg_label(doc: &mut Doc, id: PartId, pin: usize, text: &str) {
    doc.apply(Command::AddLabel(Label {
        at: doc.pins(id).unwrap()[pin],
        text: Arc::from(text),
    }))
    .expect("label reg fixture pin");
}

fn reg_pin(def: &EmbeddedPartDef, name: &str) -> usize {
    def.pins
        .iter()
        .position(|p| p.name.as_ref() == name)
        .unwrap()
}

fn reg_vsource(symbols: &SymbolLibrary, name: &str, roles: [PinRole; 2]) -> Arc<EmbeddedPartDef> {
    let mut def = definition(symbols, "Resistor-IEEE-Standard");
    def.name = Arc::from(name);
    def.pins[0].role = roles[0];
    def.pins[1].role = roles[1];
    def.sim = EmbeddedSimBinding::Primitive {
        kind: PrimitiveKind::VSource,
        terminals: vec![0, 1],
    };
    Arc::new(def)
}

fn reg_capacitor(symbols: &SymbolLibrary) -> Arc<EmbeddedPartDef> {
    let mut def = definition(symbols, "Capacitor-IEEE-NonPolarized");
    def.sim = EmbeddedSimBinding::Primitive {
        kind: PrimitiveKind::Capacitor,
        terminals: vec![0, 1],
    };
    Arc::new(def)
}

fn build_regulator_and_cq12_fixtures(symbols: &SymbolLibrary) -> Vec<(&'static str, Doc)> {
    let mut out = Vec::new();
    let reg_def = regulator(symbols);
    let vin_idx = reg_pin(&reg_def, "vin");
    let vout_idx = reg_pin(&reg_def, "vout");
    let gnd_idx = reg_pin(&reg_def, "gnd");

    // 1. Single rail with a power consumer (not a source).
    {
        let mut doc = Doc::new();
        let mut def = definition(symbols, "Resistor-IEEE-Standard");
        def.pins[0].role = PinRole::Power;
        let p = reg_place(&mut doc, Arc::new(def), 0, "U1");
        reg_label(&mut doc, p, 0, "VCC");
        reg_label(&mut doc, p, 1, "0");
        out.push(("reg01_single_rail_consumer", doc));
    }

    // 2. Two regulators in series: VCC -> U2 -> V5 -> U3 -> V3V3.
    {
        let mut doc = Doc::new();
        let v = reg_vsource(symbols, "DC Supply", [PinRole::Power, PinRole::Ground]);
        let p0 = reg_place(&mut doc, v, 0, "V0");
        reg_label(&mut doc, p0, 0, "VCC");
        reg_label(&mut doc, p0, 1, "0");
        let u2 = reg_place(&mut doc, Arc::clone(&reg_def), 1, "U2");
        reg_label(&mut doc, u2, vin_idx, "VCC");
        reg_label(&mut doc, u2, vout_idx, "V5");
        reg_label(&mut doc, u2, gnd_idx, "0");
        let u3 = reg_place(&mut doc, Arc::clone(&reg_def), 2, "U3");
        reg_label(&mut doc, u3, vin_idx, "V5");
        reg_label(&mut doc, u3, vout_idx, "V3V3");
        reg_label(&mut doc, u3, gnd_idx, "0");
        out.push(("reg02_two_regulators_series", doc));
    }

    // 3. Two sources on one rail (multi-source power graph).
    {
        let mut doc = Doc::new();
        let v = reg_vsource(symbols, "DC Supply", [PinRole::Power, PinRole::Ground]);
        for i in 0..2 {
            let p = reg_place(&mut doc, Arc::clone(&v), i, &format!("V{}", i + 1));
            reg_label(&mut doc, p, 0, "VCC");
            reg_label(&mut doc, p, 1, "0");
        }
        out.push(("reg03_two_sources_one_rail", doc));
    }

    // 4. Regulator cycle retained (no forced tree): A -> U1 -> B -> U2 -> A.
    {
        let mut doc = Doc::new();
        let u1 = reg_place(&mut doc, Arc::clone(&reg_def), 0, "U1");
        reg_label(&mut doc, u1, vin_idx, "A");
        reg_label(&mut doc, u1, vout_idx, "B");
        reg_label(&mut doc, u1, gnd_idx, "0");
        let u2 = reg_place(&mut doc, Arc::clone(&reg_def), 1, "U2");
        reg_label(&mut doc, u2, vin_idx, "B");
        reg_label(&mut doc, u2, vout_idx, "A");
        reg_label(&mut doc, u2, gnd_idx, "0");
        out.push(("reg04_regulator_cycle", doc));
    }

    // 5. Decoupling bank (2 caps -> ground) on unnamed rail MID vs name-only rail VCC.
    {
        let mut doc = Doc::new();
        let c = reg_capacitor(symbols);
        let r = Arc::new(definition(symbols, "Resistor-IEEE-Standard"));
        let c1 = reg_place(&mut doc, Arc::clone(&c), 0, "C1");
        reg_label(&mut doc, c1, 0, "MID");
        reg_label(&mut doc, c1, 1, "0");
        let c2 = reg_place(&mut doc, Arc::clone(&c), 1, "C2");
        reg_label(&mut doc, c2, 0, "MID");
        reg_label(&mut doc, c2, 1, "0");
        let r1 = reg_place(&mut doc, r, 2, "R1");
        reg_label(&mut doc, r1, 0, "VCC");
        reg_label(&mut doc, r1, 1, "0");
        out.push(("reg05_decoupling_bank_vs_name", doc));
    }

    // 6. CQ12: regulator input net `SRC_IN` has NO other rail evidence (vin has Input role).
    {
        let mut doc = Doc::new();
        let u1 = reg_place(&mut doc, Arc::clone(&reg_def), 0, "U1");
        reg_label(&mut doc, u1, vin_idx, "SRC_IN");
        reg_label(&mut doc, u1, vout_idx, "REG_OUT");
        reg_label(&mut doc, u1, gnd_idx, "0");
        let r1 = reg_place(&mut doc, Arc::new(definition(symbols, "Resistor-IEEE-Standard")), 1, "R1");
        reg_label(&mut doc, r1, 0, "SRC_IN");
        reg_label(&mut doc, r1, 1, "0");
        out.push(("reg06_cq12_regulator_non_rail_input", doc));
    }

    // 7. CQ12: AC source, pulse source, and series sense source (Power/Ground vs Passive pins).
    {
        let mut doc = Doc::new();
        let v_ac = reg_vsource(symbols, "AC Signal Source", [PinRole::Power, PinRole::Ground]);
        let v_pulse = reg_vsource(symbols, "Pulse Generator", [PinRole::Power, PinRole::Ground]);
        let v_sense_pwr = reg_vsource(symbols, "Zero-V Sense (Power/Ground)", [PinRole::Power, PinRole::Ground]);
        let v_sense_pas = reg_vsource(symbols, "Zero-V Sense (Passive)", [PinRole::Passive, PinRole::Passive]);

        let p_ac = reg_place(&mut doc, v_ac, 0, "V_AC");
        reg_label(&mut doc, p_ac, 0, "SIG_AC");
        reg_label(&mut doc, p_ac, 1, "0");

        let p_pulse = reg_place(&mut doc, v_pulse, 1, "V_PULSE");
        reg_label(&mut doc, p_pulse, 0, "CLK_PULSE");
        reg_label(&mut doc, p_pulse, 1, "0");

        let p_spwr = reg_place(&mut doc, v_sense_pwr, 2, "V_SENSE_PWR");
        reg_label(&mut doc, p_spwr, 0, "SENSE_PWR_HI");
        reg_label(&mut doc, p_spwr, 1, "SENSE_PWR_LO");

        let p_spas = reg_place(&mut doc, v_sense_pas, 3, "V_SENSE_PAS");
        reg_label(&mut doc, p_spas, 0, "SENSE_PAS_HI");
        reg_label(&mut doc, p_spas, 1, "SENSE_PAS_LO");

        // Tie SENSE_PAS_HI to a declared rail to verify sources[] still includes it.
        let mut rail_load = definition(symbols, "Resistor-IEEE-Standard");
        rail_load.pins[0].role = PinRole::Power;
        let p_load = reg_place(&mut doc, Arc::new(rail_load), 4, "U_LOAD");
        reg_label(&mut doc, p_load, 0, "SENSE_PAS_HI");
        reg_label(&mut doc, p_load, 1, "0");

        out.push(("reg07_cq12_ac_pulse_sense_sources", doc));
    }

    out
}

fn run_c4_eval_audit(csv_path: Option<&str>) {
    let symbols = SymbolLibrary::builtin();
    let mut sheets: Vec<(String, Doc)> = c4_4_sheets::build_all_hand_built_sheets(&symbols)
        .into_iter()
        .map(|s| (s.id.to_owned(), s.doc))
        .collect();
    for (name, doc) in build_regulator_and_cq12_fixtures(&symbols) {
        sheets.push((name.to_owned(), doc));
    }

    let mut lines: Vec<String> = Vec::new();
    for (fixture, doc) in &sheets {
        let circuit = Circuit::build(doc, &symbols);
        let rec = Recognition::build(&circuit, doc, &symbols);
        let ch = Channels::build(&circuit, doc, &rec);
        let pg = PowerGraph::build(&circuit, doc);

        // Emit structures
        for s in rec.structures() {
            let parts: Vec<String> = s
                .parts()
                .iter()
                .map(|id| doc.part(*id).unwrap().designator.to_string())
                .collect();
            let nets: Vec<String> = s
                .nets()
                .iter()
                .map(|&n| {
                    format!(
                        "{}:{}",
                        circuit.net_display_name(n),
                        net_kind_str(circuit.net_kind(n))
                    )
                })
                .collect();
            let (dname, dval) = match s.derived() {
                Some(d) => (d.name.as_str().to_owned(), format!("{:.6}", d.value)),
                None => (String::new(), String::new()),
            };
            lines.push(format!(
                "{},structure,{},{},{},{},,{},{}",
                csv_escape(fixture),
                csv_escape(s.kind().as_str()),
                csv_escape(evidence_str(s.evidence())),
                csv_escape(&parts.join("|")),
                csv_escape(&nets.join("|")),
                csv_escape(&dname),
                csv_escape(&dval),
            ));
        }

        // Emit truncated anchors
        for t in rec.truncated() {
            let anchor = doc.part(t.anchor).unwrap().designator.to_string();
            lines.push(format!(
                "{},truncated,{},,{},,,,",
                csv_escape(fixture),
                csv_escape(t.pattern.as_str()),
                csv_escape(&anchor),
            ));
        }

        // Emit channel groups
        for g in ch.groups() {
            let members: Vec<String> = g
                .channels()
                .iter()
                .map(|c| doc.part(c.anchor()).unwrap().designator.to_string())
                .collect();
            let ident_sizes: Vec<String> = g
                .identical()
                .iter()
                .map(|ig| ig.channels().len().to_string())
                .collect();
            let outliers: Vec<String> = g
                .outliers()
                .iter()
                .map(|o| {
                    let anc = doc.part(o.channel().anchor()).unwrap().designator.to_string();
                    let diffs: Vec<String> = o
                        .differences()
                        .iter()
                        .map(|d| {
                            format!(
                                "{}={} (ref {}={})",
                                doc.part(d.part()).unwrap().designator,
                                d.value(),
                                doc.part(d.reference_part()).unwrap().designator,
                                d.reference_value()
                            )
                        })
                        .collect();
                    format!("{anc}[{}]", diffs.join(";"))
                })
                .collect();
            let kind = g.channels()[0].kind().as_str();
            let detail = format!(
                "n={} ident=[{}] outliers=[{}]",
                g.channels().len(),
                ident_sizes.join("+"),
                outliers.join(",")
            );
            lines.push(format!(
                "{},channel_group,{},,{},,{},,",
                csv_escape(fixture),
                csv_escape(kind),
                csv_escape(&members.join("|")),
                csv_escape(&detail),
            ));
        }

        // Emit rails
        for r in &pg.rails {
            let srcs: Vec<String> = r
                .sources
                .iter()
                .map(|id| doc.part(*id).unwrap().designator.to_string())
                .collect();
            let net_name = circuit.net_display_name(r.net);
            let net_key = circuit.net_key(r.net).to_string();
            let detail = format!(
                "{};sources={};kind={}",
                rail_evidence_desc(doc, &r.evidence),
                srcs.join("+"),
                net_kind_str(circuit.net_kind(r.net))
            );
            lines.push(format!(
                "{},rail,rail,{},,{},{}",
                csv_escape(fixture),
                csv_escape(evidence_str(r.evidence.tier())),
                csv_escape(&format!("{net_name} ({net_key})")),
                csv_escape(&detail),
            ) + ",,");
        }

        // Emit regulator edges
        let rail_set: Vec<_> = pg.rails.iter().map(|r| r.net).collect();
        for e in &pg.regulators {
            let part = doc.part(e.part).unwrap().designator.to_string();
            let in_name = circuit.net_display_name(e.input);
            let out_name = circuit.net_display_name(e.output);
            let in_is_rail = rail_set.contains(&e.input);
            let out_is_rail = rail_set.contains(&e.output);
            lines.push(format!(
                "{},regulator,regulator,{},{},{},{},,",
                csv_escape(fixture),
                csv_escape(evidence_str(e.evidence)),
                csv_escape(&part),
                csv_escape(&format!("{in_name}->{out_name}")),
                csv_escape(&format!("in_is_rail={in_is_rail};out_is_rail={out_is_rail}")),
            ));
        }

        // Summary marker so even empty fixtures appear
        lines.push(format!(
            "{},summary,counts,,parts={},nets={},structures={} truncated={} channel_groups={} rails={} regulators={},,",
            csv_escape(fixture),
            circuit.part_count(),
            circuit.net_count(),
            rec.structures().len(),
            rec.truncated().len(),
            ch.groups().len(),
            pg.rails.len(),
            pg.regulators.len(),
        ));
    }

    for ln in &lines {
        println!("{ln}");
    }
    if let Some(path) = csv_path {
        ensure_parent(path);
        let file = File::create(path).expect("create eval audit CSV");
        let mut w = BufWriter::new(file);
        writeln!(
            w,
            "fixture,category,kind,evidence,parts,nets,detail,derived_name,derived_value"
        )
        .expect("write audit header");
        for ln in &lines {
            writeln!(w, "{ln}").expect("write audit row");
        }
        w.flush().expect("flush audit CSV");
    }
}

fn write_samples_csv(path: &str, samples: &Samples) {
    ensure_parent(path);
    let file = File::create(path).unwrap_or_else(|e| panic!("failed to create CSV {path}: {e}"));
    let mut w = BufWriter::new(file);
    match (&samples.circuit_ns, &samples.rec_ns, &samples.apply_ns) {
        (Some(c), Some(r), Some(a)) => {
            assert_eq!(samples.elapsed_ns.len(), c.len());
            assert_eq!(samples.elapsed_ns.len(), r.len());
            assert_eq!(samples.elapsed_ns.len(), a.len());
            writeln!(w, "sample,ns,circuit_ns,rec_ns,apply_ns").expect("write CSV header");
            for i in 0..samples.elapsed_ns.len() {
                writeln!(
                    w,
                    "{i},{},{},{},{}",
                    samples.elapsed_ns[i], c[i], r[i], a[i]
                )
                .expect("write CSV row");
            }
        }
        (Some(c), Some(r), None) => {
            assert_eq!(samples.elapsed_ns.len(), c.len());
            assert_eq!(samples.elapsed_ns.len(), r.len());
            writeln!(w, "sample,ns,circuit_ns,rec_ns").expect("write CSV header");
            for i in 0..samples.elapsed_ns.len() {
                writeln!(w, "{i},{},{},{}", samples.elapsed_ns[i], c[i], r[i])
                    .expect("write CSV row");
            }
        }
        _ => {
            writeln!(w, "sample,ns").expect("write CSV header");
            for (idx, &ns) in samples.elapsed_ns.iter().enumerate() {
                writeln!(w, "{idx},{ns}").expect("write CSV row");
            }
        }
    }
    w.flush().expect("flush CSV");
}

fn run_case(case: &CaseDef, n_obs: usize, csv_path: Option<&str>) {
    match case.kind {
        CaseKind::C4Rec10kCounts => {
            run_c4_rec10k_counts(csv_path);
            return;
        }
        CaseKind::C4EvalAudit => {
            run_c4_eval_audit(csv_path);
            return;
        }
        _ => {}
    }

    let samples: Samples = match case.kind {
        CaseKind::Cb1DocWireAdd => {
            let reference = generate(StressSheet::Parts10k, SEED);
            let doc = generate(StressSheet::Parts10k, SEED);
            let a = doc.wire(WireId(0)).unwrap().b;
            let wire = Wire {
                a,
                b: Pt { x: a.x, y: a.y + 1 },
            };
            run_cb1_doc_case(
                doc,
                &reference,
                n_obs,
                move || Command::AddWires(vec![wire]),
                Expect::Insert {
                    first_id: 20000,
                    n: 1,
                },
                |d, _, applied| {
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
            run_cb1_doc_case(
                doc,
                &reference,
                n_obs,
                || Command::Delete {
                    items: vec![ItemId::Wire(WireId(0))],
                    with_wires: false,
                },
                Expect::Delete(vec![WireId(0)]),
                |d, _, applied| {
                    if applied {
                        assert_eq!(d.net_at(wire.b), None);
                        assert_eq!(d.net_of(WireId(0)), None);
                    } else {
                        assert_eq!(d.net_at(wire.b), Some(d.net_of(WireId(0)).unwrap()));
                    }
                },
            )
        }
        CaseKind::Cb1DocMove100 => {
            let reference = generate(StressSheet::Parts10k, SEED);
            let doc = generate(StressSheet::Parts10k, SEED);
            let delta = Pt {
                x: GRID_NM,
                y: GRID_NM,
            };
            let follow = detach_follow();
            let items = select_movable_items(
                &doc,
                doc.parts().map(|(id, _)| ItemId::Part(id)),
                100,
                delta,
                follow,
            );
            let orig_at: Vec<Pt> = items
                .iter()
                .map(|&item| match item {
                    ItemId::Part(id) => doc.part(id).unwrap().at,
                    _ => unreachable!(),
                })
                .collect();
            let items_c = items.clone();
            run_cb1_doc_case(
                doc,
                &reference,
                n_obs,
                move || Command::Move {
                    items: items_c.clone(),
                    delta,
                    follow,
                },
                Expect::Move,
                move |d, _, applied| check_move(d, &items, delta, &orig_at, applied),
            )
        }
        CaseKind::Cb1DocMove100Connected => {
            let reference = generate(StressSheet::Parts10k, SEED);
            let doc = generate(StressSheet::Parts10k, SEED);
            let mut ranked: Vec<_> = doc
                .parts()
                .map(|(id, _)| (std::cmp::Reverse(doc.pins(id).unwrap().len()), id.0))
                .collect();
            ranked.sort_unstable();
            let delta = Pt {
                x: GRID_NM,
                y: GRID_NM,
            };
            let follow = detach_follow();
            let items = select_movable_items(
                &doc,
                ranked.into_iter().map(|(_, id)| ItemId::Part(PartId(id))),
                100,
                delta,
                follow,
            );
            let orig_at: Vec<Pt> = items
                .iter()
                .map(|&item| match item {
                    ItemId::Part(id) => doc.part(id).unwrap().at,
                    _ => unreachable!(),
                })
                .collect();
            let items_c = items.clone();
            run_cb1_doc_case(
                doc,
                &reference,
                n_obs,
                move || Command::Move {
                    items: items_c.clone(),
                    delta,
                    follow,
                },
                Expect::Move,
                move |d, _, applied| check_move(d, &items, delta, &orig_at, applied),
            )
        }
        CaseKind::Cb1DocChain20kAdd => {
            let reference = chain_doc(false);
            let doc = chain_doc(false);
            let middle = Wire {
                a: Pt { x: 10000, y: 0 },
                b: Pt { x: 10001, y: 0 },
            };
            run_cb1_doc_case(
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
                |d, _, applied| joined(d, Pt { x: 0, y: 0 }, Pt { x: 20000, y: 0 }, applied),
            )
        }
        CaseKind::Cb1DocChain20kDelete => {
            let reference = chain_doc(true);
            let doc = chain_doc(true);
            run_cb1_doc_case(
                doc,
                &reference,
                n_obs,
                || Command::Delete {
                    items: vec![ItemId::Wire(WireId(10000))],
                    with_wires: false,
                },
                Expect::Delete(vec![WireId(10000)]),
                |d, _, applied| {
                    joined(d, Pt { x: 10000, y: 0 }, Pt { x: 10001, y: 0 }, !applied);
                },
            )
        }
        CaseKind::Cb1DocLabelBridgeAdd => {
            let reference = bridge_doc();
            let doc = bridge_doc();
            let bridge = bridge_route();
            run_cb1_doc_case(
                doc,
                &reference,
                n_obs,
                move || Command::AddWires(bridge.clone()),
                Expect::Insert {
                    first_id: 5000,
                    n: 3,
                },
                |d, _, applied| joined(d, Pt { x: 0, y: 0 }, Pt { x: 10, y: 0 }, applied),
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
            run_cb1_doc_case(
                doc,
                &reference,
                n_obs,
                move || Command::Delete {
                    items: vec![ItemId::Wire(bridge_id)],
                    with_wires: false,
                },
                Expect::Delete(vec![bridge_id]),
                |d, _, applied| joined(d, Pt { x: 0, y: 0 }, Pt { x: 10, y: 0 }, !applied),
            )
        }
        CaseKind::Cb1Move100PartsApply | CaseKind::Cb1Move100PartsUndo => {
            let mut doc = generate(StressSheet::Parts10k, SEED);
            let delta = Pt {
                x: GRID_NM,
                y: GRID_NM,
            };
            let items = select_movable_items(
                &doc,
                doc.parts().map(|(id, _)| ItemId::Part(id)),
                100,
                delta,
                detach_follow(),
            );
            run_cb1_move_case(
                &mut doc,
                &items,
                delta,
                matches!(case.kind, CaseKind::Cb1Move100PartsUndo),
                n_obs,
            )
        }
        CaseKind::Cb1Move100WiresApply | CaseKind::Cb1Move100WiresUndo => {
            let mut doc = generate(StressSheet::Parts10k, SEED);
            let delta = Pt {
                x: GRID_NM,
                y: GRID_NM,
            };
            let items = select_movable_items(
                &doc,
                doc.wires().map(|(id, _)| ItemId::Wire(id)),
                100,
                delta,
                detach_follow(),
            );
            run_cb1_move_case(
                &mut doc,
                &items,
                delta,
                matches!(case.kind, CaseKind::Cb1Move100WiresUndo),
                n_obs,
            )
        }
        CaseKind::Cb1Move100MixedApply | CaseKind::Cb1Move100MixedUndo => {
            let mut doc = generate(StressSheet::Parts10k, SEED);
            let delta = Pt {
                x: GRID_NM,
                y: GRID_NM,
            };
            let follow = detach_follow();
            let mut scratch = doc.fork();
            let mut items = Vec::with_capacity(100);
            let mut paired_parts = 0usize;
            for (pid, _) in doc.parts() {
                if paired_parts == 25 {
                    break;
                }
                let w0 = WireId(pid.0 * 2);
                let w1 = WireId(pid.0 * 2 + 1);
                let group = [ItemId::Part(pid), ItemId::Wire(w0), ItemId::Wire(w1)];
                if scratch
                    .apply(Command::Move {
                        items: group.to_vec(),
                        delta,
                        follow,
                    })
                    .is_ok()
                {
                    scratch.undo().expect("undo setup probe");
                    items.extend_from_slice(&group);
                    paired_parts += 1;
                }
            }
            assert_eq!(paired_parts, 25);
            let rest_parts = select_movable_items(
                &doc,
                doc.parts()
                    .map(|(id, _)| ItemId::Part(id))
                    .filter(|item| !items.contains(item)),
                25,
                delta,
                follow,
            );
            items.extend(rest_parts);
            assert_eq!(items.len(), 100);
            doc.fork()
                .apply(Command::Move {
                    items: items.clone(),
                    delta,
                    follow,
                })
                .expect("combined 50+50 mixed move must validate under W5.1");
            run_cb1_move_case(
                &mut doc,
                &items,
                delta,
                matches!(case.kind, CaseKind::Cb1Move100MixedUndo),
                n_obs,
            )
        }
        CaseKind::Cb1Modelled10kWireAdd => {
            let reference = generate(StressSheet::Modelled10k, SEED);
            let doc = generate(StressSheet::Modelled10k, SEED);
            let a = doc.wire(WireId(0)).unwrap().b;
            let wire = Wire {
                a,
                b: Pt { x: a.x, y: a.y + 1 },
            };
            run_cb1_doc_case(
                doc,
                &reference,
                n_obs,
                move || Command::AddWires(vec![wire]),
                Expect::Insert {
                    first_id: 20000,
                    n: 1,
                },
                |d, _, applied| {
                    let anchor = d.net_of(WireId(0)).unwrap();
                    if applied {
                        assert_eq!(d.net_at(wire.b), Some(anchor));
                    } else {
                        assert_eq!(d.net_at(wire.b), None);
                    }
                },
            )
        }
        CaseKind::Cb1Modelled10kWireDelete => {
            let reference = generate(StressSheet::Modelled10k, SEED);
            let doc = generate(StressSheet::Modelled10k, SEED);
            let wire = *doc.wire(WireId(0)).unwrap();
            run_cb1_doc_case(
                doc,
                &reference,
                n_obs,
                || Command::Delete {
                    items: vec![ItemId::Wire(WireId(0))],
                    with_wires: false,
                },
                Expect::Delete(vec![WireId(0)]),
                |d, _, applied| {
                    if applied {
                        assert_eq!(d.net_at(wire.b), None);
                        assert_eq!(d.net_of(WireId(0)), None);
                    } else {
                        assert_eq!(d.net_at(wire.b), Some(d.net_of(WireId(0)).unwrap()));
                    }
                },
            )
        }
        CaseKind::Cb1Modelled10kTier1Toggle => {
            let (doc, reference, pt1, base_t1) = setup_modelled_tier1_toggle();
            run_cb1_doc_case(
                doc,
                &reference,
                n_obs,
                move || {
                    Command::AddLabel(Label {
                        at: pt1,
                        text: Arc::from("T1_CONFLICT"),
                    })
                },
                Expect::AddLabel,
                move |_, circ, applied| {
                    let expected = if applied { base_t1 + 1 } else { base_t1 };
                    assert_eq!(circ.tier1_findings().len(), expected);
                },
            )
        }
        CaseKind::Cb1Modelled10kMove100PartsApply | CaseKind::Cb1Modelled10kMove100PartsUndo => {
            let mut doc = generate(StressSheet::Modelled10k, SEED);
            let delta = Pt {
                x: GRID_NM,
                y: GRID_NM,
            };
            let items = select_movable_items(
                &doc,
                doc.parts().map(|(id, _)| ItemId::Part(id)),
                100,
                delta,
                detach_follow(),
            );
            run_cb1_move_case(
                &mut doc,
                &items,
                delta,
                matches!(case.kind, CaseKind::Cb1Modelled10kMove100PartsUndo),
                n_obs,
            )
        }
        CaseKind::Cb1ConnectedRoles10kWireAdd => {
            let (doc, add_wire, _) = connected_roles_10k();
            let reference = doc.fork();
            let symbols = SymbolLibrary::builtin();
            let base_circuit = Circuit::build(&doc, &symbols);
            let base_conflicts = base_circuit
                .tier1_findings()
                .iter()
                .filter(|f| f.id == "output.conflict")
                .count();
            let next_wire_id = doc.wires().map(|(id, _)| id.0).max().unwrap_or(0) + 1;
            run_cb1_doc_case(
                doc,
                &reference,
                n_obs,
                move || Command::AddWires(vec![add_wire]),
                Expect::Insert {
                    first_id: next_wire_id,
                    n: 1,
                },
                move |_, circ, applied| {
                    let conflicts = circ
                        .tier1_findings()
                        .iter()
                        .filter(|f| f.id == "output.conflict")
                        .count();
                    let expected = if applied {
                        base_conflicts + 1
                    } else {
                        base_conflicts
                    };
                    assert_eq!(conflicts, expected);
                },
            )
        }
        CaseKind::Cb1ConnectedRoles10kWireDelete => {
            let (doc, _, del_wire_id) = connected_roles_10k();
            let reference = doc.fork();
            let symbols = SymbolLibrary::builtin();
            let base_circuit = Circuit::build(&doc, &symbols);
            let base_undriven = base_circuit
                .tier1_findings()
                .iter()
                .filter(|f| f.id == "input.undriven")
                .count();
            run_cb1_doc_case(
                doc,
                &reference,
                n_obs,
                move || Command::Delete {
                    items: vec![ItemId::Wire(del_wire_id)],
                    with_wires: false,
                },
                Expect::Delete(vec![del_wire_id]),
                move |_, circ, applied| {
                    let undriven = circ
                        .tier1_findings()
                        .iter()
                        .filter(|f| f.id == "input.undriven")
                        .count();
                    let expected = if applied {
                        base_undriven + 2
                    } else {
                        base_undriven
                    };
                    assert_eq!(undriven, expected);
                },
            )
        }
        CaseKind::Cb8RematchApply => run_cb8_rematch_case(false, n_obs),
        CaseKind::Cb8RematchUndo => run_cb8_rematch_case(true, n_obs),
        CaseKind::Cb8FullPass => run_cb8_full_pass(n_obs),
        CaseKind::Cb8ChannelsBuild => run_cb8_channels_build(n_obs),
        CaseKind::Cb8PowerGraphBuild => run_cb8_power_graph_build(n_obs),
        CaseKind::C4Rec10kCounts | CaseKind::C4EvalAudit => unreachable!(),
    };

    if let Some(path) = csv_path {
        write_samples_csv(path, &samples);
    }

    let mut sorted = samples.elapsed_ns.clone();
    sorted.sort_unstable();
    let idx = |pct: usize| (sorted.len() * pct).div_ceil(100).saturating_sub(1);
    let p50 = sorted[idx(50)] as f64 / 1e6;
    let p95 = sorted[idx(95)] as f64 / 1e6;
    let p99 = sorted[idx(99)] as f64 / 1e6;
    let max = *sorted.last().unwrap_or(&0) as f64 / 1e6;
    println!(
        "case {}: budget={} n={} p50_ms={:.6} p95_ms={:.6} p99_ms={:.6} max_ms={:.6}",
        case.name,
        case.budget,
        samples.elapsed_ns.len(),
        p50,
        p95,
        p99,
        max
    );
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut case_name: Option<String> = None;
    let mut csv_path: Option<String> = None;
    let mut obs_override: Option<usize> = None;
    let mut list_cases = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--case" => {
                case_name = Some(args.next().expect("--case requires a value"));
            }
            "--csv" => {
                csv_path = Some(args.next().expect("--csv requires a value"));
            }
            "--obs" => {
                let raw = args.next().expect("--obs requires a value");
                let parsed: usize = raw.parse().expect("--obs must be a positive integer");
                assert!(parsed > 0, "--obs must be > 0");
                obs_override = Some(parsed);
            }
            "--list-cases" => {
                list_cases = true;
            }
            "--help" | "-h" => {
                println!(
                    "Usage: c4-4-runner --case <name> [--csv <path>] [--obs <n>] | --list-cases"
                );
                return;
            }
            other => panic!("unknown argument: {other}"),
        }
    }

    if list_cases {
        for c in CASES {
            println!("{}\t{}\t{}", c.name, c.budget, c.default_obs);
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
