//! Standalone `C3.3` (`HC4`) measurement runner for `omnia-circuit` (`CB1` with Tier 1 findings
//! active and `CB7` Tier 2 findings full recompute + cached repeat).
//!
//! Uses only public APIs of `omnia-doc`, `omnia-symbols`, `omnia-parts`, and `omnia-circuit`
//! (zero GPUI, zero external dependencies, standard uninstrumented system allocator). Supports
//! single-case invocation (`--case <name>`) so `run.sh` drives genuine `canvas-plan.md` §2.1
//! 10-pass interleaved rotating repetitions.

use std::fs::{self, File};
use std::hint::black_box;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use c3_3_generate::{StressSheet, generate};
use omnia_circuit::{Circuit, Journal, OutlineCache, PinRole};
use omnia_doc::prefs::FollowPolicy;
use omnia_doc::{
    Command, Doc, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding, GRID_NM, ItemId, Label, Orient,
    PIN_LATTICE_NM, Params, Part, PartId, PinRole as DocPinRole, PlaceDef, PrimitiveKind, Pt, Rect,
    Wire, WireId,
};
use omnia_parts::Catalog;
use omnia_symbols::SymbolLibrary;

const SEED: u64 = 42;

#[derive(Clone, Copy)]
enum CaseKind {
    // CB1: C1.8 baseline continuity on Parts10k / 20k-chain / 5k-bridge (Tier 1 active)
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
    // CB1: Role-bearing Modelled10k with Tier 1 findings active & toggled
    Cb1Modelled10kWireAdd,
    Cb1Modelled10kWireDelete,
    Cb1Modelled10kTier1Toggle,
    Cb1Modelled10kMove100PartsApply,
    Cb1Modelled10kMove100PartsUndo,
    // CB1: Connected role-bearing 10k sheet with Tier 1 active on multi-pin nets
    Cb1ConnectedRoles10kWireAdd,
    Cb1ConnectedRoles10kWireDelete,
    // CB7: Tier 2 findings full recompute (<= 10 ms) and cached repeat
    Cb7FullRecomputeModelled10k,
    Cb7FullRecomputeParts10k,
    Cb7FullRecomputeLadder10k,
    Cb7FullRecomputeCapPower10k,
    Cb7CachedModelled10k,
    Cb7CachedParts10k,
    Cb7CachedLadder10k,
    Cb7CachedCapPower10k,
    // Non-rotating post-timing diagnostic verifying active Tier 0 / Tier 1 / Tier 2 findings
    C3FindingsCounts,
}

struct CaseDef {
    name: &'static str,
    budget: &'static str,
    default_obs: usize,
    kind: CaseKind,
}

const CASES: &[CaseDef] = &[
    // CB1: 8 frozen command-boundary cases paired with Circuit::update + Journal + OutlineCache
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
    // CB1: C1.7/C1.8 apply/undo comparability cases on Parts10k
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
    // CB1: Role-bearing Modelled10k cases exercising Tier 1 finding maintenance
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
    // CB1: Connected role-bearing 10k sheet with Tier 1 active on multi-pin nets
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
    // CB7: Tier 2 findings full recompute (<= 10 ms)
    CaseDef {
        name: "cb7_tier2_full_recompute_modelled_10k",
        budget: "CB7",
        default_obs: 100,
        kind: CaseKind::Cb7FullRecomputeModelled10k,
    },
    CaseDef {
        name: "cb7_tier2_full_recompute_parts_10k",
        budget: "CB7",
        default_obs: 100,
        kind: CaseKind::Cb7FullRecomputeParts10k,
    },
    CaseDef {
        name: "cb7_tier2_full_recompute_ladder_10k",
        budget: "CB7",
        default_obs: 100,
        kind: CaseKind::Cb7FullRecomputeLadder10k,
    },
    CaseDef {
        name: "cb7_tier2_full_recompute_cap_power_10k",
        budget: "CB7",
        default_obs: 100,
        kind: CaseKind::Cb7FullRecomputeCapPower10k,
    },
    // CB7: Tier 2 findings cached repeat (record)
    CaseDef {
        name: "cb7_tier2_cached_modelled_10k",
        budget: "CB7-cached",
        default_obs: 1000,
        kind: CaseKind::Cb7CachedModelled10k,
    },
    CaseDef {
        name: "cb7_tier2_cached_parts_10k",
        budget: "CB7-cached",
        default_obs: 1000,
        kind: CaseKind::Cb7CachedParts10k,
    },
    CaseDef {
        name: "cb7_tier2_cached_ladder_10k",
        budget: "CB7-cached",
        default_obs: 1000,
        kind: CaseKind::Cb7CachedLadder10k,
    },
    CaseDef {
        name: "cb7_tier2_cached_cap_power_10k",
        budget: "CB7-cached",
        default_obs: 1000,
        kind: CaseKind::Cb7CachedCapPower10k,
    },
    // Non-rotating diagnostic verifying active findings across all 10k fixtures
    CaseDef {
        name: "c3_findings_counts",
        budget: "C3-check",
        default_obs: 1,
        kind: CaseKind::C3FindingsCounts,
    },
];

#[inline]
fn duration_ns(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX).max(1)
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

/// Exact `ladder_10k` fixture from `crates/omnia-bench/benches/circuit.rs` (`CB7`).
///
/// 10,000-part ladder of resistors with a capacitor every third element, wired by net labels, with
/// the `0` reference every 500th net.
fn ladder_10k() -> Doc {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();
    let resistor = symbols.by_name("Resistor-IEEE-Standard").expect("resistor");
    let capacitor = symbols
        .by_name("Capacitor-IEEE-NonPolarized")
        .expect("capacitor");
    let pitch = 15 * PIN_LATTICE_NM;
    let mut doc = Doc::new();
    let mut parts = Vec::with_capacity(10_000);
    for i in 0..10_000usize {
        let symbol = if i % 3 == 2 { capacitor } else { resistor };
        let at = Pt {
            x: ((i % 100) as i32 - 50) * pitch,
            y: ((i / 100) as i32 - 50) * pitch,
        };
        let command = catalog
            .place_symbol(
                symbol,
                at,
                Orient::IDENTITY,
                Arc::from(format!("U{}", i + 1)),
                None,
            )
            .expect("built-in symbol places");
        let change = doc.apply(command).expect("place");
        let [ItemId::Part(id)] = change.added[..] else {
            panic!("one part placed");
        };
        parts.push(id);
    }
    for (i, &id) in parts.iter().enumerate() {
        let pins = doc.pins(id).expect("pins").to_vec();
        for (pin, net) in [(0usize, i), (1, i + 1)] {
            let text = if net % 500 == 0 {
                "0".to_owned()
            } else {
                format!("N{net}")
            };
            doc.apply(Command::AddLabel(Label {
                at: pins[pin],
                text: Arc::from(text),
            }))
            .expect("label");
        }
    }
    doc
}

fn make_two_pin_def(
    symbols: &SymbolLibrary,
    source_id: &str,
    tag: u8,
    roles: [DocPinRole; 2],
    kind: PrimitiveKind,
) -> Arc<EmbeddedPartDef> {
    let sym = symbols.by_name("Resistor-IEEE-Standard").expect("resistor");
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
        content_hash: Some([tag; 32]),
        name: Arc::from(source_id),
        category: Arc::from("Bench"),
        description: Arc::from("C3.3 CB7 benchmark definition"),
        designator_prefix: Arc::from("X"),
        symbol: sym,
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
            kind,
            terminals: vec![0, 1],
        },
    })
}

/// A 10,000-part modelled sheet exercising all four Tier 2 rules (`dc_path.none`,
/// `power.via_capacitor_only`, `ground.fragmented`, `source_loop`) at 10k scale with 3,440
/// capacitors (`CB7`, C3.2 review follow-up M4).
fn cap_power_10k() -> Doc {
    let symbols = SymbolLibrary::builtin();
    let def_r = make_two_pin_def(
        &symbols,
        "bench:c33-res",
        0x31,
        [DocPinRole::Passive, DocPinRole::Passive],
        PrimitiveKind::Resistor,
    );
    let def_c = make_two_pin_def(
        &symbols,
        "bench:c33-cap",
        0x32,
        [DocPinRole::Passive, DocPinRole::Passive],
        PrimitiveKind::Capacitor,
    );
    let def_v = make_two_pin_def(
        &symbols,
        "bench:c33-vsrc",
        0x33,
        [DocPinRole::Passive, DocPinRole::Passive],
        PrimitiveKind::VSource,
    );
    let def_pwr_load = make_two_pin_def(
        &symbols,
        "bench:c33-pwr-load",
        0x34,
        [DocPinRole::Power, DocPinRole::Passive],
        PrimitiveKind::Resistor,
    );
    let def_gnd_load = make_two_pin_def(
        &symbols,
        "bench:c33-gnd-load",
        0x35,
        [DocPinRole::Ground, DocPinRole::Passive],
        PrimitiveKind::Resistor,
    );

    let pitch = 15 * PIN_LATTICE_NM;
    let mut doc = Doc::new();
    let mut idx = 0usize;

    let mut place_pair =
        |doc: &mut Doc, def: &Arc<EmbeddedPartDef>, n0: String, n1: String| {
            let at = Pt {
                x: ((idx % 100) as i32 - 50) * pitch,
                y: ((idx / 100) as i32 - 50) * pitch,
            };
            idx += 1;
            let cmd = Command::PlacePart {
                part: Part {
                    symbol: def.symbol,
                    at,
                    orient: Orient::IDENTITY,
                    designator: Arc::from(format!("X{idx}")),
                    value: Arc::from("1k"),
                },
                local_pins: def.local_pins.clone(),
                local_bounds: def.local_bounds,
                def: PlaceDef::Embed(Arc::clone(def)),
                params: Params::new(),
            };
            let change = doc.apply(cmd).expect("place cap_power_10k part");
            let [ItemId::Part(pid)] = change.added[..] else {
                panic!("one part placed");
            };
            let pins = doc.pins(pid).expect("pins").to_vec();
            doc.apply(Command::AddLabel(Label {
                at: pins[0],
                text: Arc::from(n0),
            }))
            .expect("label pin 0");
            doc.apply(Command::AddLabel(Label {
                at: pins[1],
                text: Arc::from(n1),
            }))
            .expect("label pin 1");
        };

    // 500 blocks * 20 parts = 10,000 parts total.
    for b in 0..500usize {
        if b < 20 {
            // 20 capacitor-fed power domains -> 20 `power.via_capacitor_only` findings.
            let drv = format!("DRV_{b}");
            let cpwr = format!("CPWR_{b}");
            place_pair(&mut doc, &def_v, "0".to_owned(), drv.clone());
            for _ in 0..5 {
                place_pair(&mut doc, &def_c, drv.clone(), cpwr.clone());
            }
            place_pair(&mut doc, &def_pwr_load, cpwr.clone(), format!("CLD_{b}_0"));
            for k in 0..9 {
                let a = format!("CLD_{b}_{k}");
                let z = if k == 8 {
                    "0".to_owned()
                } else {
                    format!("CLD_{b}_{}", k + 1)
                };
                place_pair(&mut doc, &def_r, a, z);
            }
            for _ in 0..4 {
                place_pair(&mut doc, &def_c, cpwr.clone(), "0".to_owned());
            }
        } else if b < 40 {
            // 20 independent voltage source loops -> 20 `source_loop` findings.
            let rail = format!("LOOP_{b}");
            place_pair(&mut doc, &def_v, "0".to_owned(), rail.clone());
            place_pair(&mut doc, &def_v, "0".to_owned(), rail.clone());
            for k in 0..10 {
                let a = if k == 0 {
                    rail.clone()
                } else {
                    format!("LP_{b}_{k}")
                };
                let z = if k == 9 {
                    "0".to_owned()
                } else {
                    format!("LP_{b}_{}", k + 1)
                };
                place_pair(&mut doc, &def_r, a, z);
            }
            for _ in 0..8 {
                place_pair(&mut doc, &def_c, rail.clone(), "0".to_owned());
            }
        } else if b < 44 {
            // 4 isolated declared-ground islands -> 1 `ground.fragmented` finding (5 handles)
            // plus 4 `dc_path.none` findings.
            let ignd = format!("ISO_GND_{b}");
            place_pair(&mut doc, &def_gnd_load, ignd.clone(), format!("IG_{b}_0"));
            for k in 0..9 {
                place_pair(
                    &mut doc,
                    &def_r,
                    format!("IG_{b}_{k}"),
                    format!("IG_{b}_{}", k + 1),
                );
            }
            for k in 0..10 {
                place_pair(&mut doc, &def_c, format!("IG_{b}_{k}"), "0".to_owned());
            }
        } else if b < 200 {
            // 156 floating AC-coupled resistor chains -> 156 `dc_path.none` findings.
            for k in 0..10 {
                place_pair(
                    &mut doc,
                    &def_r,
                    format!("FLT_{b}_{k}"),
                    format!("FLT_{b}_{}", k + 1),
                );
            }
            for k in 0..10 {
                place_pair(&mut doc, &def_c, format!("FLT_{b}_{k}"), "0".to_owned());
            }
        } else {
            // 300 healthy grounded RC filter blocks (6,000 parts, 0 findings).
            place_pair(&mut doc, &def_v, "0".to_owned(), format!("SIG_{b}_0"));
            for k in 0..14 {
                let a = format!("SIG_{b}_{k}");
                let z = if k == 13 {
                    "0".to_owned()
                } else {
                    format!("SIG_{b}_{}", k + 1)
                };
                place_pair(&mut doc, &def_r, a, z);
            }
            for k in 0..5 {
                place_pair(&mut doc, &def_c, format!("SIG_{b}_{k}"), "0".to_owned());
            }
        }
    }
    assert_eq!(idx, 10_000, "cap_power_10k must place 10,000 parts");
    doc
}

/// A deterministic 10,000-part connected role-bearing sheet (`2,500` 4-part blocks) whose pins
/// are wired into multi-pin nets carrying `Output`, `Input`, `Passive`, and `Ground` roles so
/// Tier 1 `output.conflict` and `input.undriven` maintenance run on connected multi-pin nets
/// inside `Circuit::update` without single-pin Tier 0 churn.
///
/// Returns `(doc, block0_add_wire, block1_delete_wire_id)` where:
/// - `block0_add_wire` joins `{Output, Input}` and `{Output, Input}` nets -> toggles `output.conflict`.
/// - `block1_delete_wire_id` splits `{Output, Passive, Input, Input}` -> toggles `input.undriven`.
fn connected_roles_10k() -> (Doc, Wire, WireId) {
    let symbols = SymbolLibrary::builtin();
    let def_drv = make_two_pin_def(
        &symbols,
        "bench:c33-role-drv",
        0x41,
        [DocPinRole::Output, DocPinRole::Ground],
        PrimitiveKind::Resistor,
    );
    let def_load = make_two_pin_def(
        &symbols,
        "bench:c33-role-load",
        0x42,
        [DocPinRole::Input, DocPinRole::Ground],
        PrimitiveKind::Resistor,
    );
    let def_pass = make_two_pin_def(
        &symbols,
        "bench:c33-role-pass",
        0x43,
        [DocPinRole::Passive, DocPinRole::Ground],
        PrimitiveKind::Resistor,
    );

    let pitch = 4 * PIN_LATTICE_NM;
    let row_pitch = 8 * PIN_LATTICE_NM;
    let mut doc = Doc::new();
    let mut wires: Vec<Wire> = Vec::with_capacity(15_000);
    let mut add_wire_candidate: Option<Wire> = None;
    let mut delete_wire_target: Option<Wire> = None;
    let mut idx = 0usize;

    // 2,500 blocks * 4 parts = 10,000 parts (25 blocks/row * 100 rows).
    for b in 0..2_500usize {
        let b_col = (b % 25) as i32;
        let b_row = (b / 25) as i32;
        let bx = (b_col * 4 - 50) * pitch;
        let by = (b_row - 50) * row_pitch;

        let defs: [&Arc<EmbeddedPartDef>; 4] = if b == 0 {
            // Two separate 2-pin driven nets ready to join via one wire -> output.conflict.
            [&def_drv, &def_load, &def_drv, &def_load]
        } else if b == 1 {
            // One 4-pin net {Output, Passive, Input, Input} ready to split -> input.undriven.
            [&def_drv, &def_pass, &def_load, &def_load]
        } else if b % 10 == 2 {
            // Connected undriven multi-pin net ({Input, Input} + {Output, Passive}).
            [&def_load, &def_load, &def_drv, &def_pass]
        } else if b % 10 == 3 {
            // Connected output-conflict multi-pin net ({Output, Output, Input, Passive}).
            [&def_drv, &def_drv, &def_load, &def_pass]
        } else {
            // Clean driven multi-pin net ({Output, Input, Passive, Input}).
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

        // Wire pin1 (Ground) across all 4 parts in the block and label "0".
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

        // Wire pin0 into multi-pin signal nets.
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
            // {Input, Input} and {Output, Passive} as two separate 2-pin nets.
            wires.push(Wire {
                a: pin0_pts[0],
                b: pin0_pts[1],
            });
            wires.push(Wire {
                a: pin0_pts[2],
                b: pin0_pts[3],
            });
        } else {
            // Full 4-pin connected net.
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

fn check_move(doc: &Doc, items: &[ItemId], delta: Pt, orig_at: &[Pt], moved: bool) {
    for (item, &orig) in items.iter().zip(orig_at.iter()) {
        let ItemId::Part(id) = *item else {
            panic!("parts only");
        };
        let expected = if moved { orig + delta } else { orig };
        assert_eq!(doc.part(id).unwrap().at, expected);
    }
}

/// Deterministically selects `limit` items from `candidates` that validate under `W5.1` (`WD4`
/// symbol-body crossing checks) for a `Move` by `delta` under `follow`, keeping workload size,
/// delta, and net-detaching `Circuit::update` work identical while excluding inward-facing wire
/// stubs whose stationary wire crosses the moved symbol body.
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
    // Verify the combined batch also validates cleanly as a group.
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
) -> (Vec<u64>, Vec<u64>) {
    let symbols = SymbolLibrary::builtin();
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut journal = Journal::open(&circuit, &doc);
    let mut outline_cache = OutlineCache::build(&circuit, &doc, &symbols);

    // Warm-up cycle (CINV6) so scratch/ring/cache capacities settle before measurement.
    {
        check(&doc, &circuit, false);
        let wires_before = doc.wires().count();
        let warm_a = doc.apply(build()).expect("warm apply");
        let wires_after = doc.wires().count();
        verify_expect(&doc, &warm_a, &expect, wires_before, wires_after, 0);
        circuit.update(&doc, &symbols, &warm_a);
        journal.record(&circuit, &doc, &warm_a);
        outline_cache.update(&circuit, &doc, &symbols, &warm_a);
        check(&doc, &circuit, true);
        let warm_u = doc.undo().expect("warm undo");
        circuit.update(&doc, &symbols, &warm_u);
        journal.record(&circuit, &doc, &warm_u);
        outline_cache.update(&circuit, &doc, &symbols, &warm_u);
        check(&doc, &circuit, false);
        assert!(doc.content_eq(reference), "warm undo must restore doc");
    }

    let mut circuit_ns = Vec::with_capacity(n_obs);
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

        let t_circ = Instant::now();
        circuit.update(&doc, &symbols, &change);
        journal.record(&circuit, &doc, &change);
        outline_cache.update(&circuit, &doc, &symbols, &change);
        let c_ns = duration_ns(t_circ.elapsed());
        black_box(circuit.revision());

        check(&doc, &circuit, true);
        apply_ns.push(a_ns);
        circuit_ns.push(c_ns);

        let undo_change = black_box(doc.undo()).expect("undo restores starting state");
        circuit.update(&doc, &symbols, &undo_change);
        journal.record(&circuit, &doc, &undo_change);
        outline_cache.update(&circuit, &doc, &symbols, &undo_change);
        check(&doc, &circuit, false);
    }
    assert!(doc.content_eq(reference), "INV4: content restored");
    (circuit_ns, apply_ns)
}

fn run_cb1_move_case(
    doc: &mut Doc,
    items: &[ItemId],
    delta: Pt,
    measure_undo: bool,
    n_obs: usize,
) -> Vec<u64> {
    let symbols = SymbolLibrary::builtin();
    let follow = detach_follow();
    let mut circuit = Circuit::build(doc, &symbols);
    let mut journal = Journal::open(&circuit, doc);
    let mut outline_cache = OutlineCache::build(&circuit, doc, &symbols);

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
    let warm_u = doc.undo().expect("warm undo");
    circuit.update(doc, &symbols, &warm_u);
    journal.record(&circuit, doc, &warm_u);
    outline_cache.update(&circuit, doc, &symbols, &warm_u);

    let mut samples = Vec::with_capacity(n_obs);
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
        let apply_elapsed = duration_ns(t0.elapsed());
        black_box(circuit.revision());

        let cu = doc.undo().expect("bench undo");
        let t1 = Instant::now();
        circuit.update(doc, &symbols, &cu);
        journal.record(&circuit, doc, &cu);
        outline_cache.update(&circuit, doc, &symbols, &cu);
        let undo_elapsed = duration_ns(t1.elapsed());
        black_box(circuit.revision());

        samples.push(if measure_undo {
            undo_elapsed
        } else {
            apply_elapsed
        });
    }
    samples
}

fn setup_modelled_tier1_toggle() -> (Doc, Doc, Pt, usize) {
    let symbols = SymbolLibrary::builtin();
    let mut doc = generate(StressSheet::Modelled10k, SEED);
    let circuit = Circuit::build(&doc, &symbols);
    let base_tier1 = circuit.tier1_findings().len();

    // Find two distinct PinRole::Output pins on distinct parts in Modelled10k so joining them via
    // a shared label raises and retracts `output.conflict` inside `Circuit::update`.
    let mut outputs: Vec<(PartId, u32)> = Vec::new();
    for pr in circuit.part_rows() {
        let pid = circuit.part_id(pr);
        for pin_row in circuit.part_pin_rows(pr) {
            if circuit.pin_role(pin_row) == PinRole::Output {
                outputs.push((pid, circuit.pin_index(pin_row)));
                break;
            }
        }
        if outputs.len() == 2 {
            break;
        }
    }
    assert_eq!(
        outputs.len(),
        2,
        "Modelled10k must contain at least two PinRole::Output pins"
    );
    let pt0 = doc.pins(outputs[0].0).expect("pins")[outputs[0].1 as usize];
    let pt1 = doc.pins(outputs[1].0).expect("pins")[outputs[1].1 as usize];
    doc.apply(Command::AddLabel(Label {
        at: pt0,
        text: Arc::from("T1_CONFLICT"),
    }))
    .expect("seed first output label");
    let reference = doc.fork();
    let pre_circuit = Circuit::build(&doc, &symbols);
    assert_eq!(
        pre_circuit.tier1_findings().len(),
        base_tier1,
        "single labelled output pin must not raise output.conflict"
    );
    (doc, reference, pt1, base_tier1)
}

fn run_cb7_full_recompute(doc: &Doc, n_obs: usize) -> Vec<u64> {
    let symbols = SymbolLibrary::builtin();
    let circuit = Circuit::build(doc, &symbols);

    // One warm-up recompute outside measurement.
    let mut warm = circuit.clone();
    let expected_len = warm
        .tier2_findings(doc, &symbols)
        .expect("fresh tier2 warm")
        .len();
    black_box(expected_len);

    let mut samples = Vec::with_capacity(n_obs);
    for _ in 0..n_obs {
        let mut fresh = circuit.clone();
        let t0 = Instant::now();
        let findings = fresh
            .tier2_findings(doc, &symbols)
            .expect("fresh tier2 recompute");
        let ns = duration_ns(t0.elapsed());
        assert_eq!(findings.len(), expected_len);
        black_box(findings.len());
        samples.push(ns);
    }
    samples
}

fn run_cb7_cached(doc: &Doc, n_obs: usize) -> Vec<u64> {
    let symbols = SymbolLibrary::builtin();
    let mut circuit = Circuit::build(doc, &symbols);
    let expected_len = circuit
        .tier2_findings(doc, &symbols)
        .expect("initial tier2 populate")
        .len();
    assert_eq!(circuit.tier2_cached_revision(), Some(doc.revision()));

    // Warm cached hits.
    for _ in 0..32 {
        let n = circuit
            .tier2_findings(doc, &symbols)
            .expect("cached tier2 warm")
            .len();
        black_box(n);
    }

    let mut samples = Vec::with_capacity(n_obs);
    for _ in 0..n_obs {
        let t0 = Instant::now();
        let findings = circuit
            .tier2_findings(doc, &symbols)
            .expect("cached tier2 hit");
        let ns = duration_ns(t0.elapsed());
        assert_eq!(findings.len(), expected_len);
        black_box(findings.len());
        samples.push(ns);
    }
    assert_eq!(circuit.tier2_cached_revision(), Some(doc.revision()));
    samples
}

struct FixtureFindingsRow {
    fixture: &'static str,
    parts: usize,
    nets: usize,
    tier0: usize,
    tier1: usize,
    tier2: usize,
    dc_path_none: usize,
    power_via_capacitor_only: usize,
    ground_fragmented: usize,
    source_loop: usize,
    output_conflict: usize,
    input_undriven: usize,
    pin_no_connect_wired: usize,
}

fn measure_fixture_findings(
    fixture: &'static str,
    doc: &Doc,
    symbols: &SymbolLibrary,
) -> FixtureFindingsRow {
    let mut circuit = Circuit::build(doc, symbols);
    let nets = circuit.net_count();
    let counts = circuit.finding_tier_counts();
    let t1 = circuit.tier1_findings();
    let output_conflict = t1.iter().filter(|f| f.id == "output.conflict").count();
    let input_undriven = t1.iter().filter(|f| f.id == "input.undriven").count();
    let pin_no_connect_wired = t1.iter().filter(|f| f.id == "pin.no_connect_wired").count();
    let t2 = circuit
        .tier2_findings(doc, symbols)
        .expect("tier2 findings on fresh circuit");
    let tier2_len = t2.len();
    let dc_path_none = t2.iter().filter(|f| f.id == "dc_path.none").count();
    let power_via_capacitor_only = t2
        .iter()
        .filter(|f| f.id == "power.via_capacitor_only")
        .count();
    let ground_fragmented = t2.iter().filter(|f| f.id == "ground.fragmented").count();
    let source_loop = t2.iter().filter(|f| f.id == "source_loop").count();
    assert_eq!(
        counts.tier2, 0,
        "C3.2 contract: finding_tier_counts().tier2 stays 0 until view wiring"
    );
    FixtureFindingsRow {
        fixture,
        parts: doc.parts().count(),
        nets,
        tier0: counts.tier0,
        tier1: counts.tier1,
        tier2: tier2_len,
        dc_path_none,
        power_via_capacitor_only,
        ground_fragmented,
        source_loop,
        output_conflict,
        input_undriven,
        pin_no_connect_wired,
    }
}

fn run_c3_findings_counts(csv_path: Option<&str>) {
    let symbols = SymbolLibrary::builtin();
    let parts_doc = generate(StressSheet::Parts10k, SEED);
    let modelled_doc = generate(StressSheet::Modelled10k, SEED);
    let ladder_doc = ladder_10k();
    let cap_power_doc = cap_power_10k();
    let (connected_roles_doc, _, _) = connected_roles_10k();

    let (mut toggle_doc, _, pt1, base_t1) = setup_modelled_tier1_toggle();
    toggle_doc
        .apply(Command::AddLabel(Label {
            at: pt1,
            text: Arc::from("T1_CONFLICT"),
        }))
        .expect("apply conflict label");

    let rows = vec![
        measure_fixture_findings("parts_10k", &parts_doc, &symbols),
        measure_fixture_findings("modelled_10k", &modelled_doc, &symbols),
        measure_fixture_findings("modelled_10k_tier1_toggled", &toggle_doc, &symbols),
        measure_fixture_findings("connected_roles_10k", &connected_roles_doc, &symbols),
        measure_fixture_findings("ladder_10k", &ladder_doc, &symbols),
        measure_fixture_findings("cap_power_10k", &cap_power_doc, &symbols),
    ];

    assert_eq!(
        rows[2].tier1,
        base_t1 + 1,
        "tier1 toggle must raise exactly one output.conflict"
    );
    assert_eq!(rows[2].output_conflict, 1);
    assert!(
        rows[3].output_conflict > 0 && rows[3].input_undriven > 0,
        "connected_roles_10k must trigger output.conflict and input.undriven on connected multi-pin nets"
    );
    assert!(
        rows[4].dc_path_none > 0,
        "ladder_10k must trigger dc_path.none"
    );
    assert!(
        rows[5].dc_path_none > 0
            && rows[5].power_via_capacitor_only > 0
            && rows[5].ground_fragmented > 0
            && rows[5].source_loop > 0,
        "cap_power_10k must trigger all four Tier 2 rules"
    );

    for r in &rows {
        println!(
            "c3_findings_counts {}: parts={} nets={} tier0={} tier1={} tier2={} \
             dc_path_none={} power_via_capacitor_only={} ground_fragmented={} source_loop={} \
             output_conflict={} input_undriven={} pin_no_connect_wired={}",
            r.fixture,
            r.parts,
            r.nets,
            r.tier0,
            r.tier1,
            r.tier2,
            r.dc_path_none,
            r.power_via_capacitor_only,
            r.ground_fragmented,
            r.source_loop,
            r.output_conflict,
            r.input_undriven,
            r.pin_no_connect_wired,
        );
    }

    if let Some(path) = csv_path {
        ensure_parent(path);
        let file =
            File::create(path).unwrap_or_else(|e| panic!("failed to create CSV {path}: {e}"));
        let mut w = BufWriter::new(file);
        writeln!(
            w,
            "fixture,parts,nets,tier0,tier1,tier2,dc_path_none,power_via_capacitor_only,ground_fragmented,source_loop,output_conflict,input_undriven,pin_no_connect_wired"
        )
        .expect("write counts header");
        for r in &rows {
            writeln!(
                w,
                "{},{},{},{},{},{},{},{},{},{},{},{},{}",
                r.fixture,
                r.parts,
                r.nets,
                r.tier0,
                r.tier1,
                r.tier2,
                r.dc_path_none,
                r.power_via_capacitor_only,
                r.ground_fragmented,
                r.source_loop,
                r.output_conflict,
                r.input_undriven,
                r.pin_no_connect_wired,
            )
            .expect("write counts row");
        }
        w.flush().expect("flush counts CSV");
    }
}

fn ensure_parent(path: &str) {
    if let Some(parent) = Path::new(path).parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).expect("create CSV parent dir");
    }
}

fn write_samples_csv(path: &str, samples: &[u64], apply_samples: Option<&[u64]>) {
    ensure_parent(path);
    let file = File::create(path).unwrap_or_else(|e| panic!("failed to create CSV {path}: {e}"));
    let mut w = BufWriter::new(file);
    match apply_samples {
        Some(apply) => {
            assert_eq!(samples.len(), apply.len());
            writeln!(w, "sample,ns,apply_ns").expect("write CSV header");
            for (idx, (&ns, &a_ns)) in samples.iter().zip(apply.iter()).enumerate() {
                writeln!(w, "{idx},{ns},{a_ns}").expect("write CSV row");
            }
        }
        None => {
            writeln!(w, "sample,ns").expect("write CSV header");
            for (idx, &ns) in samples.iter().enumerate() {
                writeln!(w, "{idx},{ns}").expect("write CSV row");
            }
        }
    }
    w.flush().expect("flush CSV");
}

fn run_case(case: &CaseDef, n_obs: usize, csv_path: Option<&str>) {
    if matches!(case.kind, CaseKind::C3FindingsCounts) {
        run_c3_findings_counts(csv_path);
        return;
    }

    let mut apply_samples: Option<Vec<u64>> = None;
    let samples: Vec<u64> = match case.kind {
        CaseKind::Cb1DocWireAdd => {
            let reference = generate(StressSheet::Parts10k, SEED);
            let doc = generate(StressSheet::Parts10k, SEED);
            let a = doc.wire(WireId(0)).unwrap().b;
            let wire = Wire {
                a,
                b: Pt { x: a.x, y: a.y + 1 },
            };
            let (c, a_vec) = run_cb1_doc_case(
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
            );
            apply_samples = Some(a_vec);
            c
        }
        CaseKind::Cb1DocWireDelete => {
            let reference = generate(StressSheet::Parts10k, SEED);
            let doc = generate(StressSheet::Parts10k, SEED);
            let wire = *doc.wire(WireId(0)).unwrap();
            let (c, a_vec) = run_cb1_doc_case(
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
            );
            apply_samples = Some(a_vec);
            c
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
            let (c, a_vec) = run_cb1_doc_case(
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
            );
            apply_samples = Some(a_vec);
            c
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
            let (c, a_vec) = run_cb1_doc_case(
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
            );
            apply_samples = Some(a_vec);
            c
        }
        CaseKind::Cb1DocChain20kAdd => {
            let reference = chain_doc(false);
            let doc = chain_doc(false);
            let middle = Wire {
                a: Pt { x: 10000, y: 0 },
                b: Pt { x: 10001, y: 0 },
            };
            let (c, a_vec) = run_cb1_doc_case(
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
            );
            apply_samples = Some(a_vec);
            c
        }
        CaseKind::Cb1DocChain20kDelete => {
            let reference = chain_doc(true);
            let doc = chain_doc(true);
            let (c, a_vec) = run_cb1_doc_case(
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
            );
            apply_samples = Some(a_vec);
            c
        }
        CaseKind::Cb1DocLabelBridgeAdd => {
            let reference = bridge_doc();
            let doc = bridge_doc();
            let bridge = bridge_route();
            let (c, a_vec) = run_cb1_doc_case(
                doc,
                &reference,
                n_obs,
                move || Command::AddWires(bridge.clone()),
                Expect::Insert {
                    first_id: 5000,
                    n: 3,
                },
                |d, _, applied| joined(d, Pt { x: 0, y: 0 }, Pt { x: 10, y: 0 }, applied),
            );
            apply_samples = Some(a_vec);
            c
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
            let (c, a_vec) = run_cb1_doc_case(
                doc,
                &reference,
                n_obs,
                move || Command::Delete {
                    items: vec![ItemId::Wire(bridge_id)],
                    with_wires: false,
                },
                Expect::Delete(vec![bridge_id]),
                |d, _, applied| joined(d, Pt { x: 0, y: 0 }, Pt { x: 10, y: 0 }, !applied),
            );
            apply_samples = Some(a_vec);
            c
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
            // Match C1.8 (`PartId(0..50) + WireId(0..50)`): 25 parts move together with both of
            // their attached wires (`WireId(2*i)`, `WireId(2*i+1)`), plus 25 W5.1-valid parts.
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
            assert_eq!(paired_parts, 25, "expected 25 parts movable with both attached wires");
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
            let (c, a_vec) = run_cb1_doc_case(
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
            );
            apply_samples = Some(a_vec);
            c
        }
        CaseKind::Cb1Modelled10kWireDelete => {
            let reference = generate(StressSheet::Modelled10k, SEED);
            let doc = generate(StressSheet::Modelled10k, SEED);
            let wire = *doc.wire(WireId(0)).unwrap();
            let (c, a_vec) = run_cb1_doc_case(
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
            );
            apply_samples = Some(a_vec);
            c
        }
        CaseKind::Cb1Modelled10kTier1Toggle => {
            let (doc, reference, pt1, base_t1) = setup_modelled_tier1_toggle();
            let (c, a_vec) = run_cb1_doc_case(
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
                    assert_eq!(
                        circ.tier1_findings().len(),
                        expected,
                        "Tier 1 output.conflict must toggle cleanly inside CB1 update"
                    );
                },
            );
            apply_samples = Some(a_vec);
            c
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
            let (c, a_vec) = run_cb1_doc_case(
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
                    assert_eq!(
                        conflicts, expected,
                        "connected_roles_10k wire_add must toggle output.conflict on multi-pin nets"
                    );
                },
            );
            apply_samples = Some(a_vec);
            c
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
            let (c, a_vec) = run_cb1_doc_case(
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
                    assert_eq!(
                        undriven, expected,
                        "connected_roles_10k wire_delete must toggle input.undriven on multi-pin nets"
                    );
                },
            );
            apply_samples = Some(a_vec);
            c
        }
        CaseKind::Cb7FullRecomputeModelled10k => {
            let doc = generate(StressSheet::Modelled10k, SEED);
            run_cb7_full_recompute(&doc, n_obs)
        }
        CaseKind::Cb7FullRecomputeParts10k => {
            let doc = generate(StressSheet::Parts10k, SEED);
            run_cb7_full_recompute(&doc, n_obs)
        }
        CaseKind::Cb7FullRecomputeLadder10k => {
            let doc = ladder_10k();
            run_cb7_full_recompute(&doc, n_obs)
        }
        CaseKind::Cb7FullRecomputeCapPower10k => {
            let doc = cap_power_10k();
            run_cb7_full_recompute(&doc, n_obs)
        }
        CaseKind::Cb7CachedModelled10k => {
            let doc = generate(StressSheet::Modelled10k, SEED);
            run_cb7_cached(&doc, n_obs)
        }
        CaseKind::Cb7CachedParts10k => {
            let doc = generate(StressSheet::Parts10k, SEED);
            run_cb7_cached(&doc, n_obs)
        }
        CaseKind::Cb7CachedLadder10k => {
            let doc = ladder_10k();
            run_cb7_cached(&doc, n_obs)
        }
        CaseKind::Cb7CachedCapPower10k => {
            let doc = cap_power_10k();
            run_cb7_cached(&doc, n_obs)
        }
        CaseKind::C3FindingsCounts => unreachable!(),
    };

    if let Some(path) = csv_path {
        write_samples_csv(path, &samples, apply_samples.as_deref());
    }

    let mut sorted = samples.clone();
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
        samples.len(),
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
                    "Usage: c3-3-runner --case <name> [--csv <path>] [--obs <n>] | --list-cases"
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
