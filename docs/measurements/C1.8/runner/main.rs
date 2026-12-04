//! Standalone `C1.8` (`HC2`) measurement runner for `omnia-circuit`.
//!
//! Uses only public APIs of `omnia-doc`, `omnia-symbols`, `omnia-parts`, and `omnia-circuit`
//! (zero GPUI, zero external dependencies). Supports single-case invocation (`--case <name>`)
//! so `run.sh` drives genuine `canvas-plan.md` §2.1 10-pass interleaved rotating repetitions.
//!
//! Two compile-time modes keep timed latency runs completely uninstrumented:
//! - Default: standard system allocator (no `#[global_allocator]`).
//! - `--features mem-probe`: wraps `System` in `CircuitResidentAlloc` to measure `CB10` resident
//!   heap bytes on `StressSheet::Parts10k` (`seed = 42`).

mod generate;

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

#[cfg(not(feature = "mem-probe"))]
mod timing {
    use std::hint::black_box;
    use std::sync::Arc;
    use std::time::Instant;

    use omnia_circuit::{
        Circuit, CircuitKey, EntityKinds, Format, JOURNAL_MAX_REVISIONS, Journal, NetRow,
        OutlineCache, RenderBudget, RenderScratch, SinceRequest, ViewContext, ViewRequest,
        ViewSpec,
    };
    use omnia_doc::prefs::FollowPolicy;
    use omnia_doc::{
        Command, Doc, GRID_NM, ItemId, Label, Orient, PIN_LATTICE_NM, Part, PartId, Pt, TextField,
        Wire, WireId,
    };
    use omnia_symbols::{SymbolId, SymbolLibrary};

    use crate::generate::{StressSheet, generate};
    use crate::write_samples_csv;

    const SEED: u64 = 42;
    const TARGET_POOL_LEN: usize = 128;

    #[derive(Clone, Copy)]
    pub enum CaseKind {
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
        Cb2CircuitBuild,
        Cb2FullOpen,
        Cb3NetOfPin,
        Cb3NetByKey,
        Cb3NetsByName,
        Cb3ResolveHandle,
        Cb3IsPinOnNet,
        Cb4OutlinePageLines,
        Cb4OutlinePageJson,
        Cb4FocusDepth2Lines,
        Cb4FocusDepth2Json,
        Cb4NetPageLines,
        Cb4NetPageJson,
        Cb4SinceLines,
        Cb4SinceJson,
        Cb4FindingsPageLines,
        Cb4FindingsPageJson,
        Cb5Context4ViewsLines,
        Cb5Context4ViewsJson,
        Cb6OutlineUnlimitedLines,
        Cb6OutlineUnlimitedJson,
        Xd9BindingsCold,
        Xd9BindingsIncremental,
        Cq7LargestNet10kSplit,
        Cq7LargeHubSplit10k,
        Cq7WireOnly20kSplit,
        Cq1KeyChurn10k,
    }

    pub struct CaseDef {
        pub name: &'static str,
        pub budget: &'static str,
        pub default_obs: usize,
        pub kind: CaseKind,
    }

    pub const CASES: &[CaseDef] = &[
        // CB1: 8 frozen command-boundary cases paired with Circuit::update + Journal::record + OutlineCache::update.
        CaseDef {
            name: "cb1_doc_10k_wire_add",
            budget: "CB1",
            default_obs: 1000,
            kind: CaseKind::Cb1DocWireAdd,
        },
        CaseDef {
            name: "cb1_doc_10k_wire_delete",
            budget: "CB1",
            default_obs: 1000,
            kind: CaseKind::Cb1DocWireDelete,
        },
        CaseDef {
            name: "cb1_doc_10k_move_100",
            budget: "CB1",
            default_obs: 1000,
            kind: CaseKind::Cb1DocMove100,
        },
        CaseDef {
            name: "cb1_doc_10k_move_100_connected",
            budget: "CB1",
            default_obs: 1000,
            kind: CaseKind::Cb1DocMove100Connected,
        },
        CaseDef {
            name: "cb1_doc_chain_20k_add",
            budget: "CB1",
            default_obs: 1000,
            kind: CaseKind::Cb1DocChain20kAdd,
        },
        CaseDef {
            name: "cb1_doc_chain_20k_delete",
            budget: "CB1",
            default_obs: 1000,
            kind: CaseKind::Cb1DocChain20kDelete,
        },
        CaseDef {
            name: "cb1_doc_label_bridge_add",
            budget: "CB1",
            default_obs: 1000,
            kind: CaseKind::Cb1DocLabelBridgeAdd,
        },
        CaseDef {
            name: "cb1_doc_label_bridge_delete",
            budget: "CB1",
            default_obs: 1000,
            kind: CaseKind::Cb1DocLabelBridgeDelete,
        },
        // CB1: C1.7 apply/undo comparability cases.
        CaseDef {
            name: "cb1_move_100_parts_10k_apply",
            budget: "CB1",
            default_obs: 100,
            kind: CaseKind::Cb1Move100PartsApply,
        },
        CaseDef {
            name: "cb1_move_100_parts_10k_undo",
            budget: "CB1",
            default_obs: 100,
            kind: CaseKind::Cb1Move100PartsUndo,
        },
        CaseDef {
            name: "cb1_move_100_wires_10k_apply",
            budget: "CB1",
            default_obs: 100,
            kind: CaseKind::Cb1Move100WiresApply,
        },
        CaseDef {
            name: "cb1_move_100_wires_10k_undo",
            budget: "CB1",
            default_obs: 100,
            kind: CaseKind::Cb1Move100WiresUndo,
        },
        CaseDef {
            name: "cb1_move_100_mixed_10k_apply",
            budget: "CB1",
            default_obs: 100,
            kind: CaseKind::Cb1Move100MixedApply,
        },
        CaseDef {
            name: "cb1_move_100_mixed_10k_undo",
            budget: "CB1",
            default_obs: 100,
            kind: CaseKind::Cb1Move100MixedUndo,
        },
        // CB2
        CaseDef {
            name: "cb2_circuit_build_10k",
            budget: "CB2",
            default_obs: 20,
            kind: CaseKind::Cb2CircuitBuild,
        },
        CaseDef {
            name: "cb2_circuit_journal_outline_open_10k",
            budget: "CB2",
            default_obs: 20,
            kind: CaseKind::Cb2FullOpen,
        },
        // CB3
        CaseDef {
            name: "cb3_net_of_pin_10k",
            budget: "CB3",
            default_obs: 1000,
            kind: CaseKind::Cb3NetOfPin,
        },
        CaseDef {
            name: "cb3_net_by_key_10k",
            budget: "CB3",
            default_obs: 1000,
            kind: CaseKind::Cb3NetByKey,
        },
        CaseDef {
            name: "cb3_nets_by_name_10k",
            budget: "CB3",
            default_obs: 1000,
            kind: CaseKind::Cb3NetsByName,
        },
        CaseDef {
            name: "cb3_resolve_handle_10k",
            budget: "CB3",
            default_obs: 1000,
            kind: CaseKind::Cb3ResolveHandle,
        },
        CaseDef {
            name: "cb3_is_pin_on_net_10k",
            budget: "CB3",
            default_obs: 1000,
            kind: CaseKind::Cb3IsPinOnNet,
        },
        // CB4
        CaseDef {
            name: "cb4_outline_page_lines_10k",
            budget: "CB4",
            default_obs: 200,
            kind: CaseKind::Cb4OutlinePageLines,
        },
        CaseDef {
            name: "cb4_outline_page_json_10k",
            budget: "CB4",
            default_obs: 200,
            kind: CaseKind::Cb4OutlinePageJson,
        },
        CaseDef {
            name: "cb4_focus_depth2_lines_10k",
            budget: "CB4",
            default_obs: 200,
            kind: CaseKind::Cb4FocusDepth2Lines,
        },
        CaseDef {
            name: "cb4_focus_depth2_json_10k",
            budget: "CB4",
            default_obs: 200,
            kind: CaseKind::Cb4FocusDepth2Json,
        },
        CaseDef {
            name: "cb4_net_page_lines_10k",
            budget: "CB4",
            default_obs: 200,
            kind: CaseKind::Cb4NetPageLines,
        },
        CaseDef {
            name: "cb4_net_page_json_10k",
            budget: "CB4",
            default_obs: 200,
            kind: CaseKind::Cb4NetPageJson,
        },
        CaseDef {
            name: "cb4_since_lines_10k",
            budget: "CB4",
            default_obs: 200,
            kind: CaseKind::Cb4SinceLines,
        },
        CaseDef {
            name: "cb4_since_json_10k",
            budget: "CB4",
            default_obs: 200,
            kind: CaseKind::Cb4SinceJson,
        },
        CaseDef {
            name: "cb4_findings_page_lines_10k",
            budget: "CB4",
            default_obs: 200,
            kind: CaseKind::Cb4FindingsPageLines,
        },
        CaseDef {
            name: "cb4_findings_page_json_10k",
            budget: "CB4",
            default_obs: 200,
            kind: CaseKind::Cb4FindingsPageJson,
        },
        // CB5
        CaseDef {
            name: "cb5_context_4views_lines_10k",
            budget: "CB5",
            default_obs: 200,
            kind: CaseKind::Cb5Context4ViewsLines,
        },
        CaseDef {
            name: "cb5_context_4views_json_10k",
            budget: "CB5",
            default_obs: 200,
            kind: CaseKind::Cb5Context4ViewsJson,
        },
        // CB6
        CaseDef {
            name: "cb6_outline_unlimited_lines_10k",
            budget: "CB6",
            default_obs: 100,
            kind: CaseKind::Cb6OutlineUnlimitedLines,
        },
        CaseDef {
            name: "cb6_outline_unlimited_json_10k",
            budget: "CB6",
            default_obs: 100,
            kind: CaseKind::Cb6OutlineUnlimitedJson,
        },
        // XD9
        CaseDef {
            name: "xd9_bindings_cold_10k",
            budget: "XD9",
            default_obs: 100,
            kind: CaseKind::Xd9BindingsCold,
        },
        CaseDef {
            name: "xd9_bindings_incremental_10k",
            budget: "XD9",
            default_obs: 100,
            kind: CaseKind::Xd9BindingsIncremental,
        },
        // CQ7 split tails
        CaseDef {
            name: "cq7_largest_net_10k_split",
            budget: "CQ7",
            default_obs: 100,
            kind: CaseKind::Cq7LargestNet10kSplit,
        },
        CaseDef {
            name: "cq7_large_hub_split_10k",
            budget: "CQ7",
            default_obs: 100,
            kind: CaseKind::Cq7LargeHubSplit10k,
        },
        CaseDef {
            name: "cq7_wire_only_20k_split",
            budget: "CQ7",
            default_obs: 100,
            kind: CaseKind::Cq7WireOnly20kSplit,
        },
        // CQ1 key churn (non-rotating diagnostic/summary case)
        CaseDef {
            name: "cq1_key_churn_10k",
            budget: "CQ1",
            default_obs: 1,
            kind: CaseKind::Cq1KeyChurn10k,
        },
    ];

    #[inline]
    fn splitmix64(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    #[inline]
    fn duration_ns(elapsed: std::time::Duration) -> u64 {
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

    fn check_move(doc: &Doc, items: &[ItemId], delta: Pt, orig_at: &[Pt], moved: bool) {
        for (item, &orig) in items.iter().zip(orig_at.iter()) {
            let ItemId::Part(id) = *item else {
                panic!("parts only");
            };
            let expected = if moved { orig + delta } else { orig };
            assert_eq!(doc.part(id).unwrap().at, expected);
        }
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

    fn run_cb1_c17_case(
        items: &[ItemId],
        delta: Pt,
        measure_undo: bool,
        n_obs: usize,
    ) -> Vec<u64> {
        let symbols = SymbolLibrary::builtin();
        let follow = detach_follow();
        let mut doc = generate(StressSheet::Parts10k, SEED);
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let mut outline_cache = OutlineCache::build(&circuit, &doc, &symbols);

        let warm_a = doc
            .apply(Command::Move {
                follow,
                items: items.to_vec(),
                delta,
            })
            .expect("warm apply");
        circuit.update(&doc, &symbols, &warm_a);
        journal.record(&circuit, &doc, &warm_a);
        outline_cache.update(&circuit, &doc, &symbols, &warm_a);
        let warm_u = doc.undo().expect("warm undo");
        circuit.update(&doc, &symbols, &warm_u);
        journal.record(&circuit, &doc, &warm_u);
        outline_cache.update(&circuit, &doc, &symbols, &warm_u);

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
            circuit.update(&doc, &symbols, &ca);
            journal.record(&circuit, &doc, &ca);
            outline_cache.update(&circuit, &doc, &symbols, &ca);
            let apply_elapsed = duration_ns(t0.elapsed());
            black_box(circuit.revision());

            let cu = doc.undo().expect("bench undo");
            let t1 = Instant::now();
            circuit.update(&doc, &symbols, &cu);
            journal.record(&circuit, &doc, &cu);
            outline_cache.update(&circuit, &doc, &symbols, &cu);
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

    struct SeededTargets {
        pin_targets: Vec<(PartId, u32, NetRow)>,
        net_keys: Vec<(CircuitKey, String, String)>,
        focus_handles: Vec<String>,
        net_handles: Vec<String>,
    }

    fn build_targets(circuit: &Circuit) -> SeededTargets {
        let mut net_rows: Vec<NetRow> = circuit.net_rows().collect();
        assert!(!net_rows.is_empty(), "10k sheet must have live nets");
        let part_rows: Vec<_> = circuit.part_rows().collect();
        assert!(!part_rows.is_empty(), "10k sheet must have live parts");

        let largest_net_row = *net_rows
            .iter()
            .max_by_key(|&&r| (circuit.net_pins(r).len(), std::cmp::Reverse(r.index())))
            .expect("non-empty net_rows");
        let largest_net_handle = circuit.net_key(largest_net_row).to_string();

        let densest_part_row = *part_rows
            .iter()
            .max_by_key(|&&pr| {
                let agg_pins: usize = circuit
                    .part_pin_rows(pr)
                    .map(|pin_row| circuit.net_pins(circuit.pin_net_row(pin_row)).len())
                    .sum();
                (agg_pins, std::cmp::Reverse(circuit.part_id(pr).0))
            })
            .expect("non-empty part_rows");
        let densest_part_handle = format!("part:{}", circuit.part_id(densest_part_row).0);

        let mut rng = 0xC17_10E42u64;
        let mut pin_targets = Vec::with_capacity(TARGET_POOL_LEN);
        let mut net_keys = Vec::with_capacity(TARGET_POOL_LEN);
        let mut focus_handles = Vec::with_capacity(TARGET_POOL_LEN);
        let mut net_handles = Vec::with_capacity(TARGET_POOL_LEN);

        if let Some(&(p, pi)) = circuit.net_pins(largest_net_row).first() {
            pin_targets.push((p, pi, largest_net_row));
        } else {
            let p_id = circuit.part_id(densest_part_row);
            let nr = circuit.net_of_pin(p_id, 0).expect("pin 0").row();
            pin_targets.push((p_id, 0, nr));
        }
        net_keys.push((
            circuit.net_key(largest_net_row).clone(),
            circuit.net_display_name(largest_net_row).to_owned(),
            largest_net_handle.clone(),
        ));
        focus_handles.push(densest_part_handle);
        net_handles.push(largest_net_handle);

        net_rows.sort_unstable_by_key(|r| r.index());
        while focus_handles.len() < TARGET_POOL_LEN {
            let pr = part_rows[(splitmix64(&mut rng) as usize) % part_rows.len()];
            let p_id = circuit.part_id(pr);
            focus_handles.push(format!("part:{}", p_id.0));

            let pin_rows: Vec<_> = circuit.part_pin_rows(pr).collect();
            if !pin_rows.is_empty() {
                let pin_row = pin_rows[(splitmix64(&mut rng) as usize) % pin_rows.len()];
                pin_targets.push((
                    p_id,
                    circuit.pin_index(pin_row),
                    circuit.pin_net_row(pin_row),
                ));
            } else {
                pin_targets.push(pin_targets[0]);
            }

            let nr = net_rows[(splitmix64(&mut rng) as usize) % net_rows.len()];
            let key = circuit.net_key(nr).clone();
            let canon = key.to_string();
            let disp = circuit.net_display_name(nr).to_owned();
            net_handles.push(canon.clone());
            net_keys.push((key, disp, canon));
        }

        SeededTargets {
            pin_targets,
            net_keys,
            focus_handles,
            net_handles,
        }
    }

    fn time_query_loop(n_obs: usize, mut f: impl FnMut(usize)) -> Vec<u64> {
        for idx in 0..TARGET_POOL_LEN {
            f(idx);
        }
        let mut samples = Vec::with_capacity(n_obs);
        for iter in 0..n_obs {
            let idx = iter % TARGET_POOL_LEN;
            let t0 = Instant::now();
            f(idx);
            samples.push(duration_ns(t0.elapsed()));
        }
        samples
    }

    fn setup_views_fixture() -> (
        Doc,
        Arc<SymbolLibrary>,
        Circuit,
        Journal,
        OutlineCache,
        u64,
        SeededTargets,
    ) {
        let symbols = SymbolLibrary::builtin();
        let mut doc = generate(StressSheet::Parts10k, SEED);
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let mut outline_cache = OutlineCache::build(&circuit, &doc, &symbols);

        let part_ids: Vec<PartId> = circuit.part_rows().map(|r| circuit.part_id(r)).collect();
        let val_a: Arc<str> = Arc::from("10k");
        let val_b: Arc<str> = Arc::from("22k");
        for step in 0..JOURNAL_MAX_REVISIONS {
            let pid = part_ids[(step * 7) % 256.min(part_ids.len())];
            let next_val = if doc
                .part(pid)
                .is_some_and(|p| p.value.as_ref() == val_a.as_ref())
            {
                Arc::clone(&val_b)
            } else {
                Arc::clone(&val_a)
            };
            let ch = doc
                .apply(Command::SetText {
                    item: ItemId::Part(pid),
                    field: TextField::Value,
                    text: next_val,
                })
                .expect("populate full journal revision");
            circuit.update(&doc, &symbols, &ch);
            journal.record(&circuit, &doc, &ch);
            outline_cache.update(&circuit, &doc, &symbols, &ch);
        }
        assert_eq!(journal.retained_revisions(), JOURNAL_MAX_REVISIONS);
        let since_base = journal.base_revision();
        let targets = build_targets(&circuit);
        (
            doc,
            symbols,
            circuit,
            journal,
            outline_cache,
            since_base,
            targets,
        )
    }

    fn run_cb4_cb5_cb6_case(kind: CaseKind, n_obs: usize) -> Vec<u64> {
        let (doc, symbols, circuit, journal, mut outline_cache, since_base, targets) =
            setup_views_fixture();
        let mut scratch = RenderScratch::new();
        let mut out = Vec::with_capacity(512 * 1024);

        let fmt = match kind {
            CaseKind::Cb4OutlinePageJson
            | CaseKind::Cb4FocusDepth2Json
            | CaseKind::Cb4NetPageJson
            | CaseKind::Cb4SinceJson
            | CaseKind::Cb4FindingsPageJson
            | CaseKind::Cb5Context4ViewsJson
            | CaseKind::Cb6OutlineUnlimitedJson => Format::Json,
            _ => Format::Lines,
        };

        match kind {
            CaseKind::Cb4OutlinePageLines | CaseKind::Cb4OutlinePageJson => {
                let req = ViewRequest {
                    views: vec![ViewSpec::Outline { limit: Some(500) }],
                    budget: RenderBudget::default(),
                    format: fmt,
                };
                time_query_loop(n_obs, |_| {
                    out.clear();
                    let mut ctx = ViewContext::new(&circuit, &doc, &symbols)
                        .with_journal(&journal)
                        .with_outline_cache(&mut outline_cache)
                        .with_scratch(&mut scratch);
                    let res = Circuit::render_with_context(&mut ctx, &req, &mut out)
                        .expect("outline page");
                    black_box(res.bytes);
                })
            }
            CaseKind::Cb4FocusDepth2Lines | CaseKind::Cb4FocusDepth2Json => {
                let reqs: Vec<ViewRequest> = targets
                    .focus_handles
                    .iter()
                    .map(|at| ViewRequest {
                        views: vec![ViewSpec::Focus {
                            at: at.clone(),
                            depth: Some(2),
                        }],
                        budget: RenderBudget::default(),
                        format: fmt,
                    })
                    .collect();
                time_query_loop(n_obs, |i| {
                    out.clear();
                    let mut ctx = ViewContext::new(&circuit, &doc, &symbols)
                        .with_journal(&journal)
                        .with_outline_cache(&mut outline_cache)
                        .with_scratch(&mut scratch);
                    let res = Circuit::render_with_context(&mut ctx, &reqs[i], &mut out)
                        .expect("focus");
                    black_box(res.bytes);
                })
            }
            CaseKind::Cb4NetPageLines | CaseKind::Cb4NetPageJson => {
                let reqs: Vec<ViewRequest> = targets
                    .net_handles
                    .iter()
                    .map(|name| ViewRequest {
                        views: vec![ViewSpec::Net { name: name.clone() }],
                        budget: RenderBudget::default(),
                        format: fmt,
                    })
                    .collect();
                time_query_loop(n_obs, |i| {
                    out.clear();
                    let mut ctx = ViewContext::new(&circuit, &doc, &symbols)
                        .with_journal(&journal)
                        .with_outline_cache(&mut outline_cache)
                        .with_scratch(&mut scratch);
                    let res =
                        Circuit::render_with_context(&mut ctx, &reqs[i], &mut out).expect("net");
                    black_box(res.bytes);
                })
            }
            CaseKind::Cb4SinceLines | CaseKind::Cb4SinceJson => time_query_loop(n_obs, |_| {
                out.clear();
                let res = circuit
                    .render_since_with(
                        &journal,
                        SinceRequest {
                            revision: since_base,
                            budget: RenderBudget::default(),
                            format: fmt,
                            cursor: None,
                        },
                        &mut scratch,
                        &mut out,
                    )
                    .expect("since");
                black_box(res.bytes);
            }),
            CaseKind::Cb4FindingsPageLines | CaseKind::Cb4FindingsPageJson => {
                let req = ViewRequest {
                    views: vec![ViewSpec::Findings {
                        tier: None,
                        handle: None,
                    }],
                    budget: RenderBudget::default(),
                    format: fmt,
                };
                time_query_loop(n_obs, |_| {
                    out.clear();
                    let mut ctx = ViewContext::new(&circuit, &doc, &symbols)
                        .with_journal(&journal)
                        .with_outline_cache(&mut outline_cache)
                        .with_scratch(&mut scratch);
                    let res = Circuit::render_with_context(&mut ctx, &req, &mut out)
                        .expect("findings");
                    black_box(res.bytes);
                })
            }
            CaseKind::Cb5Context4ViewsLines | CaseKind::Cb5Context4ViewsJson => {
                let reqs: Vec<ViewRequest> = targets
                    .focus_handles
                    .iter()
                    .zip(targets.net_handles.iter())
                    .map(|(at, name)| ViewRequest {
                        views: vec![
                            ViewSpec::Outline { limit: Some(120) },
                            ViewSpec::Focus {
                                at: at.clone(),
                                depth: Some(2),
                            },
                            ViewSpec::Net { name: name.clone() },
                            ViewSpec::Findings {
                                tier: None,
                                handle: None,
                            },
                        ],
                        budget: RenderBudget::default(),
                        format: fmt,
                    })
                    .collect();
                time_query_loop(n_obs, |i| {
                    out.clear();
                    let mut ctx = ViewContext::new(&circuit, &doc, &symbols)
                        .with_journal(&journal)
                        .with_outline_cache(&mut outline_cache)
                        .with_scratch(&mut scratch);
                    let res = Circuit::render_with_context(&mut ctx, &reqs[i], &mut out)
                        .expect("context 4-view");
                    black_box(res.bytes);
                })
            }
            CaseKind::Cb6OutlineUnlimitedLines | CaseKind::Cb6OutlineUnlimitedJson => {
                let req = ViewRequest {
                    views: vec![ViewSpec::Outline { limit: None }],
                    budget: RenderBudget::Unlimited,
                    format: fmt,
                };
                time_query_loop(n_obs, |_| {
                    out.clear();
                    let mut ctx = ViewContext::new(&circuit, &doc, &symbols)
                        .with_journal(&journal)
                        .with_outline_cache(&mut outline_cache)
                        .with_scratch(&mut scratch);
                    let res = Circuit::render_with_context(&mut ctx, &req, &mut out)
                        .expect("outline unlimited");
                    black_box(res.bytes);
                })
            }
            _ => unreachable!(),
        }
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
        let largest_pins = init_circuit.net_pins(largest).len();
        let largest_doc_id = init_circuit.net_doc_id(largest);
        let largest_wire_ids: Vec<WireId> = doc
            .wires()
            .filter_map(|(wid, _)| (doc.net_of(wid) == Some(largest_doc_id)).then_some(wid))
            .collect();
        let largest_wires = largest_wire_ids.len();

        // Check if any existing wire on the largest net splits it into two pin components on delete.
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
            // Bridge the two largest pin-bearing nets along a clear horizontal routing lane outside
            // the 10k grid (`y = 800_000_000 nm`, within ±1m K1 bounds) and delete the middle bridge
            // segment to isolate a clean split on the largest net.
            let nr0 = net_rows[0];
            let nr1 = net_rows[1];
            let (p0, pi0) = init_circuit.net_pins(nr0)[0];
            let (p1, pi1) = init_circuit.net_pins(nr1)[0];
            let pt0 = doc.pins(p0).unwrap()[pi0 as usize];
            let pt1 = doc.pins(p1).unwrap()[pi1 as usize];
            let step = PIN_LATTICE_NM;
            // Offset X slightly off the column pitch so vertical drops stay off existing pin columns.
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
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let mut outline_cache = OutlineCache::build(&circuit, &doc, &symbols);
        let nets_before = circuit.net_count();
        println!(
            "cq7_largest_net_info: base_largest_pins={largest_pins} base_largest_wires={largest_wires} bridge_wire={}",
            bridge_wid.0
        );

        let warm_a = doc
            .apply(Command::Delete {
                items: vec![ItemId::Wire(bridge_wid)],
                with_wires: false,
            })
            .expect("warm split");
        circuit.update(&doc, &symbols, &warm_a);
        journal.record(&circuit, &doc, &warm_a);
        outline_cache.update(&circuit, &doc, &symbols, &warm_a);
        assert_eq!(circuit.net_count(), nets_before + 1, "must split net");
        let warm_u = doc.undo().expect("warm undo");
        circuit.update(&doc, &symbols, &warm_u);
        journal.record(&circuit, &doc, &warm_u);
        outline_cache.update(&circuit, &doc, &symbols, &warm_u);

        let mut circuit_ns = Vec::with_capacity(n_obs);
        let mut apply_ns = Vec::with_capacity(n_obs);
        for _ in 0..n_obs {
            let cmd = Command::Delete {
                items: vec![ItemId::Wire(bridge_wid)],
                with_wires: false,
            };
            let t_apply = Instant::now();
            let ch = black_box(doc.apply(black_box(cmd))).expect("split delete");
            let a_ns = duration_ns(t_apply.elapsed());

            let t_circ = Instant::now();
            circuit.update(&doc, &symbols, &ch);
            journal.record(&circuit, &doc, &ch);
            outline_cache.update(&circuit, &doc, &symbols, &ch);
            let c_ns = duration_ns(t_circ.elapsed());
            assert_eq!(circuit.net_count(), nets_before + 1);

            apply_ns.push(a_ns);
            circuit_ns.push(c_ns);

            let cu = doc.undo().expect("undo split");
            circuit.update(&doc, &symbols, &cu);
            journal.record(&circuit, &doc, &cu);
            outline_cache.update(&circuit, &doc, &symbols, &cu);
        }
        (circuit_ns, apply_ns)
    }

    fn run_cq7_large_hub_split_10k(n_obs: usize) -> (Vec<u64>, Vec<u64>) {
        // Build a 10k-scale sheet whose largest net is a 512-pin, 1,535-wire hub (512 drops + 511
        // horizontal bus segments + 512 comb wires, linked by one middle bridge wire) to stress
        // CQ7 hub-net split tails.
        let symbols = SymbolLibrary::builtin();
        let def0 = symbols.get(SymbolId(0));
        let pitch = 2 * PIN_LATTICE_NM;
        let hub_pins = 512usize;
        let hub_wires_expected = hub_pins + (hub_pins - 1) + hub_pins; // 1,535 wires including bridge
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

        // 512 hub parts along y = hub_y (pins[0] at (pin_x, hub_y), pins[1] isolated above at
        // hub_y + 8 * PIN_LATTICE_NM), with vertical stubs down to a bus at y = hub_y - PIN_LATTICE_NM.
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
        // Extra parallel comb wires on the hub to exceed 1,000 wires on the single hub net.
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

        // Remaining background parts & wires well above the hub rail (y in [-762M, +762M]).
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

        let mut doc = Doc::from_items(parts, wires, std::iter::empty::<Label>())
            .expect("hub 10k fixture validates");
        // Middle bridge segment at i = 255: between x = -pitch and x = 0 at y = hub_y - PIN_LATTICE_NM.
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
            .find_map(|(wid, w)| ((w.a == mid_a && w.b == mid_b) || (w.a == mid_b && w.b == mid_a)).then_some(wid))
            .expect("middle bridge wire exists");

        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let mut outline_cache = OutlineCache::build(&circuit, &doc, &symbols);
        let nets_before = circuit.net_count();
        let hub_nr = circuit
            .net_rows()
            .max_by_key(|&r| circuit.net_pins(r).len())
            .expect("hub net row");
        let hub_doc_id = circuit.net_doc_id(hub_nr);
        let actual_hub_pins = circuit.net_pins(hub_nr).len();
        let actual_hub_wires = doc
            .wires()
            .filter(|&(wid, _)| doc.net_of(wid) == Some(hub_doc_id))
            .count();
        assert_eq!(actual_hub_pins, hub_pins);
        assert_eq!(actual_hub_wires, hub_wires_expected);
        println!(
            "cq7_large_hub_info: hub_pins={actual_hub_pins} hub_wires={actual_hub_wires} bridge_wire={}",
            bridge_wid.0
        );

        let warm_a = doc
            .apply(Command::Delete {
                items: vec![ItemId::Wire(bridge_wid)],
                with_wires: false,
            })
            .expect("warm hub split");
        circuit.update(&doc, &symbols, &warm_a);
        journal.record(&circuit, &doc, &warm_a);
        outline_cache.update(&circuit, &doc, &symbols, &warm_a);
        assert_eq!(circuit.net_count(), nets_before + 1);
        let warm_u = doc.undo().expect("warm hub undo");
        circuit.update(&doc, &symbols, &warm_u);
        journal.record(&circuit, &doc, &warm_u);
        outline_cache.update(&circuit, &doc, &symbols, &warm_u);

        let mut circuit_ns = Vec::with_capacity(n_obs);
        let mut apply_ns = Vec::with_capacity(n_obs);
        for _ in 0..n_obs {
            let cmd = Command::Delete {
                items: vec![ItemId::Wire(bridge_wid)],
                with_wires: false,
            };
            let t_apply = Instant::now();
            let ch = black_box(doc.apply(black_box(cmd))).expect("hub split delete");
            let a_ns = duration_ns(t_apply.elapsed());

            let t_circ = Instant::now();
            circuit.update(&doc, &symbols, &ch);
            journal.record(&circuit, &doc, &ch);
            outline_cache.update(&circuit, &doc, &symbols, &ch);
            let c_ns = duration_ns(t_circ.elapsed());
            assert_eq!(circuit.net_count(), nets_before + 1);

            apply_ns.push(a_ns);
            circuit_ns.push(c_ns);

            let cu = doc.undo().expect("undo hub split");
            circuit.update(&doc, &symbols, &cu);
            journal.record(&circuit, &doc, &cu);
            outline_cache.update(&circuit, &doc, &symbols, &cu);
        }
        (circuit_ns, apply_ns)
    }

    fn step_edit(
        doc: &mut Doc,
        symbols: &SymbolLibrary,
        circuit: &mut Circuit,
        journal: &mut Journal,
        outline_cache: &mut OutlineCache,
        cmd: Command,
    ) {
        let ch = doc.apply(cmd).expect("cq1 edit validates");
        circuit.update(doc, symbols, &ch);
        journal.record(circuit, doc, &ch);
        outline_cache.update(circuit, doc, symbols, &ch);
    }

    fn step_undo(
        doc: &mut Doc,
        symbols: &SymbolLibrary,
        circuit: &mut Circuit,
        journal: &mut Journal,
        outline_cache: &mut OutlineCache,
    ) {
        let cu = doc.undo().expect("cq1 undo validates");
        circuit.update(doc, symbols, &cu);
        journal.record(circuit, doc, &cu);
        outline_cache.update(circuit, doc, symbols, &cu);
    }

    fn run_cq1_key_churn_10k(csv_path: Option<&str>) {
        let symbols = SymbolLibrary::builtin();
        let follow = detach_follow();
        let mut doc = generate(StressSheet::Parts10k, SEED);
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let mut outline_cache = OutlineCache::build(&circuit, &doc, &symbols);

        // Identify multi-pin unlabelled nets and wire-only islands for deterministic CQ1 edits.
        let mut multi_pin_nets: Vec<NetRow> = circuit
            .net_rows()
            .filter(|&nr| circuit.net_pins(nr).len() >= 2 && circuit.net_labels(nr).is_empty())
            .collect();
        multi_pin_nets.sort_by_key(|nr| circuit.net_key(*nr).clone());

        let mut wire_only_nets: Vec<NetRow> = circuit
            .net_rows()
            .filter(|&nr| {
                circuit.net_pins(nr).is_empty() && circuit.net_labels(nr).is_empty()
            })
            .collect();
        wire_only_nets.sort_by_key(|nr| circuit.net_key(*nr).clone());

        // Phase 1: Rename anchor-pin part designators on up to 20 multi-pin unlabelled nets so
        // another pin on the net becomes the CK1 anchor (then rename back).
        for &nr in multi_pin_nets.iter().take(20) {
            let pins = circuit.net_pins(nr);
            if pins.len() >= 2 {
                let anchor_part = pins[0].0;
                let orig_des = Arc::clone(&doc.part(anchor_part).unwrap().designator);
                step_edit(
                    &mut doc,
                    &symbols,
                    &mut circuit,
                    &mut journal,
                    &mut outline_cache,
                    Command::SetText {
                        item: ItemId::Part(anchor_part),
                        field: TextField::Designator,
                        text: Arc::from("ZZ99999"),
                    },
                );
                step_edit(
                    &mut doc,
                    &symbols,
                    &mut circuit,
                    &mut journal,
                    &mut outline_cache,
                    Command::SetText {
                        item: ItemId::Part(anchor_part),
                        field: TextField::Designator,
                        text: orig_des,
                    },
                );
            }
        }

        // Phase 2: Detach anchor pin on up to 20 multi-pin unlabelled nets via Move(follow=false),
        // then undo.
        for &nr in multi_pin_nets.iter().skip(20).take(20) {
            let pins = circuit.net_pins(nr);
            if !pins.is_empty() {
                let anchor_part = pins[0].0;
                step_edit(
                    &mut doc,
                    &symbols,
                    &mut circuit,
                    &mut journal,
                    &mut outline_cache,
                    Command::Move {
                        items: vec![ItemId::Part(anchor_part)],
                        delta: Pt {
                            x: GRID_NM,
                            y: GRID_NM,
                        },
                        follow,
                    },
                );
                step_undo(
                    &mut doc,
                    &symbols,
                    &mut circuit,
                    &mut journal,
                    &mut outline_cache,
                );
            }
        }

        // Phase 3: Add & rename labels on 20 nets (label net creation & rekeying).
        for &nr in multi_pin_nets.iter().skip(40).take(20) {
            let (pid, pi) = circuit.net_pins(nr)[0];
            let at = doc.pins(pid).unwrap()[pi as usize];
            step_edit(
                &mut doc,
                &symbols,
                &mut circuit,
                &mut journal,
                &mut outline_cache,
                Command::AddLabel(Label {
                    at,
                    text: Arc::from("NET_A"),
                }),
            );
            let found_lid = doc.labels().find_map(|(lid, l)| (l.at == at).then_some(lid));
            if let Some(lid) = found_lid {
                step_edit(
                    &mut doc,
                    &symbols,
                    &mut circuit,
                    &mut journal,
                    &mut outline_cache,
                    Command::SetText {
                        item: ItemId::Label(lid),
                        field: TextField::Label,
                        text: Arc::from("NET_B"),
                    },
                );
            }
        }

        // Phase 4: Delete & undo wire-only islands (if any exist on Parts10k).
        for &nr in wire_only_nets.iter().take(20) {
            let doc_id = circuit.net_doc_id(nr);
            let found_wid = doc
                .wires()
                .find_map(|(wid, _)| (doc.net_of(wid) == Some(doc_id)).then_some(wid));
            if let Some(wid) = found_wid {
                let w = *doc.wire(wid).unwrap();
                step_edit(
                    &mut doc,
                    &symbols,
                    &mut circuit,
                    &mut journal,
                    &mut outline_cache,
                    Command::Delete {
                        items: vec![ItemId::Wire(wid)],
                        with_wires: false,
                    },
                );
                step_undo(
                    &mut doc,
                    &symbols,
                    &mut circuit,
                    &mut journal,
                    &mut outline_cache,
                );
                black_box(w);
            }
        }

        // Phase 5: 10 cycles of 100-part Move + undo (bulk mixed edit workload).
        let bulk_items: Vec<ItemId> = (0..100).map(|i| ItemId::Part(PartId(i))).collect();
        for _ in 0..10 {
            step_edit(
                &mut doc,
                &symbols,
                &mut circuit,
                &mut journal,
                &mut outline_cache,
                Command::Move {
                    items: bulk_items.clone(),
                    delta: Pt {
                        x: GRID_NM,
                        y: GRID_NM,
                    },
                    follow,
                },
            );
            step_undo(
                &mut doc,
                &symbols,
                &mut circuit,
                &mut journal,
                &mut outline_cache,
            );
        }

        let churn = journal.churn();
        let rekey_rate = if churn.revisions_recorded > 0 {
            churn.unlabelled_net_rekeys as f64 / churn.revisions_recorded as f64
        } else {
            0.0
        };
        let pin_churn_share = if churn.total_facts_recorded > 0 {
            churn.unlabelled_pin_fact_churn as f64 / churn.total_facts_recorded as f64
        } else {
            0.0
        };
        println!(
            "cq1_key_churn_10k: revisions_recorded={} total_facts_recorded={} \
             unlabelled_net_rekeys={} unlabelled_pin_fact_churn={} labelled_net_rekeys={} \
             wire_net_rekeys={} evicted_entries={} oversized_entries={} \
             unlabelled_rekeys_per_rev={:.6} unlabelled_pin_churn_share={:.6}",
            churn.revisions_recorded,
            churn.total_facts_recorded,
            churn.unlabelled_net_rekeys,
            churn.unlabelled_pin_fact_churn,
            churn.labelled_net_rekeys,
            churn.wire_net_rekeys,
            churn.evicted_entries,
            churn.oversized_entries,
            rekey_rate,
            pin_churn_share
        );

        if let Some(path) = csv_path {
            crate::write_cq1_csv(path, churn);
        }
    }

    pub fn run_case(case: &CaseDef, n_obs: usize, csv_path: Option<&str>) {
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
                    |d, applied| {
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
                    |d, applied| {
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
                let items: Vec<ItemId> = (0..100).map(|i| ItemId::Part(PartId(i))).collect();
                let orig_at: Vec<Pt> = (0..100).map(|i| doc.part(PartId(i)).unwrap().at).collect();
                let delta = Pt {
                    x: GRID_NM,
                    y: GRID_NM,
                };
                let follow = detach_follow();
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
                    move |d, applied| check_move(d, &items, delta, &orig_at, applied),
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
                let items: Vec<ItemId> = ranked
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
                let follow = detach_follow();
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
                    move |d, applied| check_move(d, &items, delta, &orig_at, applied),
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
                    |d, applied| joined(d, Pt { x: 0, y: 0 }, Pt { x: 20000, y: 0 }, applied),
                );
                apply_samples = Some(a_vec);
                c
            }
            CaseKind::Cb1DocChain20kDelete | CaseKind::Cq7WireOnly20kSplit => {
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
                    |d, applied| joined(d, Pt { x: 10000, y: 0 }, Pt { x: 10001, y: 0 }, !applied),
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
                    |d, applied| joined(d, Pt { x: 0, y: 0 }, Pt { x: 10, y: 0 }, applied),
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
                    |d, applied| joined(d, Pt { x: 0, y: 0 }, Pt { x: 10, y: 0 }, !applied),
                );
                apply_samples = Some(a_vec);
                c
            }
            CaseKind::Cb1Move100PartsApply | CaseKind::Cb1Move100PartsUndo => {
                let items: Vec<ItemId> = (0..100).map(|i| ItemId::Part(PartId(i))).collect();
                let delta = Pt {
                    x: GRID_NM,
                    y: GRID_NM,
                };
                run_cb1_c17_case(
                    &items,
                    delta,
                    matches!(case.kind, CaseKind::Cb1Move100PartsUndo),
                    n_obs,
                )
            }
            CaseKind::Cb1Move100WiresApply | CaseKind::Cb1Move100WiresUndo => {
                let items: Vec<ItemId> = (0..100).map(|i| ItemId::Wire(WireId(i))).collect();
                let delta = Pt {
                    x: GRID_NM,
                    y: GRID_NM,
                };
                run_cb1_c17_case(
                    &items,
                    delta,
                    matches!(case.kind, CaseKind::Cb1Move100WiresUndo),
                    n_obs,
                )
            }
            CaseKind::Cb1Move100MixedApply | CaseKind::Cb1Move100MixedUndo => {
                let items: Vec<ItemId> = (0..50)
                    .map(|i| ItemId::Part(PartId(i)))
                    .chain((0..50).map(|i| ItemId::Wire(WireId(i))))
                    .collect();
                let delta = Pt {
                    x: GRID_NM,
                    y: GRID_NM,
                };
                run_cb1_c17_case(
                    &items,
                    delta,
                    matches!(case.kind, CaseKind::Cb1Move100MixedUndo),
                    n_obs,
                )
            }
            CaseKind::Cb2CircuitBuild => {
                let doc = generate(StressSheet::Parts10k, SEED);
                let symbols = SymbolLibrary::builtin();
                let mut samples = Vec::with_capacity(n_obs);
                for _ in 0..n_obs {
                    let t0 = Instant::now();
                    let circuit = Circuit::build(&doc, &symbols);
                    samples.push(duration_ns(t0.elapsed()));
                    black_box(circuit);
                }
                samples
            }
            CaseKind::Cb2FullOpen => {
                let doc = generate(StressSheet::Parts10k, SEED);
                let symbols = SymbolLibrary::builtin();
                let mut samples = Vec::with_capacity(n_obs);
                for _ in 0..n_obs {
                    let t0 = Instant::now();
                    let circuit = Circuit::build(&doc, &symbols);
                    let journal = Journal::open(&circuit, &doc);
                    let outline = OutlineCache::build(&circuit, &doc, &symbols);
                    samples.push(duration_ns(t0.elapsed()));
                    black_box((circuit, journal, outline));
                }
                samples
            }
            CaseKind::Cb3NetOfPin => {
                let doc = generate(StressSheet::Parts10k, SEED);
                let symbols = SymbolLibrary::builtin();
                let circuit = Circuit::build(&doc, &symbols);
                let targets = build_targets(&circuit);
                time_query_loop(n_obs, |i| {
                    let (p, pi, _) = targets.pin_targets[i];
                    black_box(circuit.net_of_pin(p, pi));
                })
            }
            CaseKind::Cb3NetByKey => {
                let doc = generate(StressSheet::Parts10k, SEED);
                let symbols = SymbolLibrary::builtin();
                let circuit = Circuit::build(&doc, &symbols);
                let targets = build_targets(&circuit);
                time_query_loop(n_obs, |i| {
                    let (ref key, _, _) = targets.net_keys[i];
                    black_box(circuit.net_by_key(key));
                })
            }
            CaseKind::Cb3NetsByName => {
                let doc = generate(StressSheet::Parts10k, SEED);
                let symbols = SymbolLibrary::builtin();
                let circuit = Circuit::build(&doc, &symbols);
                let targets = build_targets(&circuit);
                time_query_loop(n_obs, |i| {
                    let (_, ref name, _) = targets.net_keys[i];
                    black_box(circuit.nets_by_name(name));
                })
            }
            CaseKind::Cb3ResolveHandle => {
                let doc = generate(StressSheet::Parts10k, SEED);
                let symbols = SymbolLibrary::builtin();
                let circuit = Circuit::build(&doc, &symbols);
                let targets = build_targets(&circuit);
                time_query_loop(n_obs, |i| {
                    let h = if i & 1 == 0 {
                        &targets.net_keys[i].2
                    } else {
                        &targets.focus_handles[i]
                    };
                    black_box(circuit.resolve(h, EntityKinds::ALL));
                })
            }
            CaseKind::Cb3IsPinOnNet => {
                let doc = generate(StressSheet::Parts10k, SEED);
                let symbols = SymbolLibrary::builtin();
                let circuit = Circuit::build(&doc, &symbols);
                let targets = build_targets(&circuit);
                time_query_loop(n_obs, |i| {
                    let (p, pi, expected) = targets.pin_targets[i];
                    let matched = circuit
                        .net_of_pin(p, pi)
                        .is_some_and(|n| n.row() == expected);
                    black_box(matched);
                })
            }
            CaseKind::Cb4OutlinePageLines
            | CaseKind::Cb4OutlinePageJson
            | CaseKind::Cb4FocusDepth2Lines
            | CaseKind::Cb4FocusDepth2Json
            | CaseKind::Cb4NetPageLines
            | CaseKind::Cb4NetPageJson
            | CaseKind::Cb4SinceLines
            | CaseKind::Cb4SinceJson
            | CaseKind::Cb4FindingsPageLines
            | CaseKind::Cb4FindingsPageJson
            | CaseKind::Cb5Context4ViewsLines
            | CaseKind::Cb5Context4ViewsJson
            | CaseKind::Cb6OutlineUnlimitedLines
            | CaseKind::Cb6OutlineUnlimitedJson => run_cb4_cb5_cb6_case(case.kind, n_obs),
            CaseKind::Xd9BindingsCold => {
                let doc = generate(StressSheet::Parts10k, SEED);
                let symbols = SymbolLibrary::builtin();
                let circuit = Circuit::build(&doc, &symbols);
                let mut samples = Vec::with_capacity(n_obs);
                for _ in 0..n_obs {
                    let t0 = Instant::now();
                    let b = circuit.bindings(&doc).expect("fresh bindings");
                    let mut pin_sum = 0usize;
                    for net in b.nets() {
                        pin_sum += net.pins.len() + net.labels.len() + net.ground.len();
                    }
                    samples.push(duration_ns(t0.elapsed()));
                    black_box(pin_sum);
                }
                samples
            }
            CaseKind::Xd9BindingsIncremental => {
                let symbols = SymbolLibrary::builtin();
                let follow = detach_follow();
                let mut doc = generate(StressSheet::Parts10k, SEED);
                let mut circuit = Circuit::build(&doc, &symbols);
                let items: Vec<ItemId> = (0..100).map(|i| ItemId::Part(PartId(i))).collect();
                let delta = Pt {
                    x: GRID_NM,
                    y: GRID_NM,
                };
                let mut samples = Vec::with_capacity(n_obs);
                for _ in 0..n_obs {
                    let ca = doc
                        .apply(Command::Move {
                            follow,
                            items: items.clone(),
                            delta,
                        })
                        .expect("apply");
                    circuit.update(&doc, &symbols, &ca);
                    let t0 = Instant::now();
                    let b = circuit.bindings(&doc).expect("fresh incremental bindings");
                    let mut pin_sum = 0usize;
                    for net in b.nets() {
                        pin_sum += net.pins.len() + net.labels.len() + net.ground.len();
                    }
                    samples.push(duration_ns(t0.elapsed()));
                    black_box(pin_sum);
                    let cu = doc.undo().expect("undo");
                    circuit.update(&doc, &symbols, &cu);
                }
                samples
            }
            CaseKind::Cq7LargestNet10kSplit => {
                let (c, a_vec) = run_cq7_largest_net_10k_split(n_obs);
                apply_samples = Some(a_vec);
                c
            }
            CaseKind::Cq7LargeHubSplit10k => {
                let (c, a_vec) = run_cq7_large_hub_split_10k(n_obs);
                apply_samples = Some(a_vec);
                c
            }
            CaseKind::Cq1KeyChurn10k => {
                run_cq1_key_churn_10k(csv_path);
                return;
            }
        };

        let mut sorted = samples.clone();
        sorted.sort_unstable();
        let rank = |pct: usize| -> f64 {
            let idx = (sorted.len() * pct + 99) / 100 - 1;
            sorted[idx] as f64 / 1e6
        };
        let mean_ms = sorted.iter().map(|&v| v as f64).sum::<f64>() / (sorted.len() as f64 * 1e6);
        println!(
            "observations {}: budget={} n={} mean_ms={:.6} p50_ms={:.6} p95_ms={:.6} p99_ms={:.6} max_ms={:.6}",
            case.name,
            case.budget,
            sorted.len(),
            mean_ms,
            rank(50),
            rank(95),
            rank(99),
            sorted[sorted.len() - 1] as f64 / 1e6
        );

        if let Some(path) = csv_path {
            write_samples_csv(path, &samples, apply_samples.as_deref());
        }
    }
}

#[cfg(feature = "mem-probe")]
mod mem_probe {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::fs::File;
    use std::hint::black_box;
    use std::io::{BufWriter, Write};
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    use omnia_circuit::{Circuit, Journal, OutlineCache};
    use omnia_symbols::SymbolLibrary;

    use crate::generate::{StressSheet, generate};

    const CB10_RESIDENT_LIMIT_BYTES: usize = 40 * 1024 * 1024;

    struct CircuitResidentAlloc;

    static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
    static PEAK_BYTES: AtomicUsize = AtomicUsize::new(0);

    #[inline]
    fn add_live(by: usize) {
        let live = LIVE_BYTES.fetch_add(by, Relaxed) + by;
        PEAK_BYTES.fetch_max(live, Relaxed);
    }

    // SAFETY: forwards every allocation directly to `System` with identical arguments.
    unsafe impl GlobalAlloc for CircuitResidentAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            // SAFETY: forwarded contract.
            let ptr = unsafe { System.alloc(layout) };
            if !ptr.is_null() {
                add_live(layout.size());
            }
            ptr
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            // SAFETY: forwarded contract.
            let ptr = unsafe { System.alloc_zeroed(layout) };
            if !ptr.is_null() {
                add_live(layout.size());
            }
            ptr
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: forwarded contract.
            unsafe { System.dealloc(ptr, layout) };
            LIVE_BYTES.fetch_sub(layout.size(), Relaxed);
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            // SAFETY: forwarded contract.
            let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
            if !new_ptr.is_null() {
                if new_size >= layout.size() {
                    add_live(new_size - layout.size());
                } else {
                    LIVE_BYTES.fetch_sub(layout.size() - new_size, Relaxed);
                }
            }
            new_ptr
        }
    }

    #[global_allocator]
    static GLOBAL: CircuitResidentAlloc = CircuitResidentAlloc;

    fn reset_peak_to_live() -> usize {
        let live = LIVE_BYTES.load(Relaxed);
        PEAK_BYTES.store(live, Relaxed);
        live
    }

    pub fn run_cb10(csv_path: Option<&str>) {
        let doc = generate(StressSheet::Parts10k, 42);
        let symbols = SymbolLibrary::builtin();
        let (parts, wires) = StressSheet::Parts10k.counts();

        let base_live = reset_peak_to_live();
        let circuit = Circuit::build(&doc, &symbols);
        let after_circuit_live = LIVE_BYTES.load(Relaxed);
        let peak_during_circuit = PEAK_BYTES.load(Relaxed);

        let after_circuit_peak_base = reset_peak_to_live();
        let journal = Journal::open(&circuit, &doc);
        let after_journal_live = LIVE_BYTES.load(Relaxed);
        let peak_during_journal = PEAK_BYTES.load(Relaxed);

        let after_journal_peak_base = reset_peak_to_live();
        let outline_cache = OutlineCache::build(&circuit, &doc, &symbols);
        let after_outline_live = LIVE_BYTES.load(Relaxed);
        let peak_during_outline = PEAK_BYTES.load(Relaxed);

        let circuit_bytes = after_circuit_live.saturating_sub(base_live);
        let journal_bytes = after_journal_live.saturating_sub(after_circuit_peak_base);
        let outline_bytes = after_outline_live.saturating_sub(after_journal_peak_base);
        let total_resident_bytes = after_outline_live.saturating_sub(base_live);
        let build_peak_extra = [
            peak_during_circuit.saturating_sub(base_live),
            peak_during_journal.saturating_sub(base_live),
            peak_during_outline.saturating_sub(base_live),
        ]
        .into_iter()
        .max()
        .unwrap_or(0);
        let nets = circuit.net_count();
        let pins = circuit.pin_count();

        println!(
            "memory cb10_circuit_10k: budget=CB10 sheet=10k parts={parts} wires={wires} \
             nets={nets} pins={pins} circuit_bytes={circuit_bytes} journal_bytes={journal_bytes} \
             outline_cache_bytes={outline_bytes} total_resident_bytes={total_resident_bytes} \
             total_resident_mib={:.3} build_peak_extra_bytes={build_peak_extra} \
             limit_bytes={CB10_RESIDENT_LIMIT_BYTES}",
            total_resident_bytes as f64 / (1024.0 * 1024.0),
        );
        black_box((&circuit, &journal, &outline_cache));

        if let Some(path) = csv_path {
            let file = File::create(path)
                .unwrap_or_else(|e| panic!("failed to create CSV {path}: {e}"));
            let mut w = BufWriter::new(file);
            writeln!(
                w,
                "case,parts,wires,nets,pins,circuit_bytes,journal_bytes,outline_cache_bytes,total_resident_bytes,build_peak_extra_bytes,limit_bytes"
            )
            .expect("write mem header");
            writeln!(
                w,
                "cb10_circuit_10k,{parts},{wires},{nets},{pins},{circuit_bytes},{journal_bytes},{outline_bytes},{total_resident_bytes},{build_peak_extra},{CB10_RESIDENT_LIMIT_BYTES}"
            )
            .expect("write mem row");
            w.flush().expect("flush mem CSV");
        }
    }
}

fn ensure_parent(path: &str) {
    if let Some(parent) = Path::new(path).parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).expect("create CSV parent dir");
    }
}

#[cfg(not(feature = "mem-probe"))]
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

#[cfg(not(feature = "mem-probe"))]
fn write_cq1_csv(path: &str, churn: omnia_circuit::KeyChurn) {
    ensure_parent(path);
    let file = File::create(path).unwrap_or_else(|e| panic!("failed to create CSV {path}: {e}"));
    let mut w = BufWriter::new(file);
    writeln!(
        w,
        "case,revisions_recorded,total_facts_recorded,unlabelled_net_rekeys,unlabelled_pin_fact_churn,labelled_net_rekeys,wire_net_rekeys,evicted_entries,oversized_entries"
    )
    .expect("write cq1 header");
    writeln!(
        w,
        "cq1_key_churn_10k,{},{},{},{},{},{},{},{}",
        churn.revisions_recorded,
        churn.total_facts_recorded,
        churn.unlabelled_net_rekeys,
        churn.unlabelled_pin_fact_churn,
        churn.labelled_net_rekeys,
        churn.wire_net_rekeys,
        churn.evicted_entries,
        churn.oversized_entries
    )
    .expect("write cq1 row");
    w.flush().expect("flush cq1 CSV");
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
                    "Usage: c1-8-runner --case <name> [--csv <path>] [--obs <n>] | --list-cases"
                );
                return;
            }
            other => panic!("unknown argument: {other}"),
        }
    }

    #[cfg(feature = "mem-probe")]
    {
        let _ = obs_override;
        if list_cases {
            println!("cb10_circuit_10k");
            return;
        }
        let name = case_name.as_deref().unwrap_or("cb10_circuit_10k");
        assert_eq!(name, "cb10_circuit_10k", "mem-probe only supports cb10_circuit_10k");
        if let Some(ref p) = csv_path {
            ensure_parent(p);
        }
        mem_probe::run_cb10(csv_path.as_deref());
    }

    #[cfg(not(feature = "mem-probe"))]
    {
        let _ = obs_override;
        if list_cases {
            for c in timing::CASES {
                println!("{}\t{}\t{}", c.name, c.budget, c.default_obs);
            }
            return;
        }
        let name = case_name.expect("--case <name> required");
        let case = timing::CASES
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("unknown case: {name}"));
        let n_obs = obs_override.unwrap_or(case.default_obs);
        timing::run_case(case, n_obs, csv_path.as_deref());
    }
}
