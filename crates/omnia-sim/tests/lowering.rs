//! Unit and integration tests for `omnia-sim` lowering, bindings, supply contracts, and SPICE
//! netlist emission (`S1.2`, `CD18`, `SK1`, `SK2`, `SK3`, `SK10`, `SK12`, `SD2`, `SD3`, `SD7`,
//! `SD10`, `SQ3`, `SQ8`, `PD5`, `PK12`, `XD3`, `SINV1`, `SINV6`, `SINV12`).

use std::{path::Path, process::Command as ProcessCommand, sync::Arc};

use omnia_circuit::Circuit;
use omnia_doc::{
    Command, Doc, EmbeddedParamSpec, EmbeddedPartDef, EmbeddedSimBinding, FiniteF64, ItemId, Label,
    Orient, PIN_LATTICE_NM, ParamKind, ParamValue, Params, Part, PartId, PinRole, PlaceDef,
    PrimitiveKind, Pt, Rect, Wire, parse_value,
};
use omnia_parts::Catalog;
use omnia_sim::{
    AcSweep, Analysis, CircuitIr, DeckSymbolKind, DeviceKind, EmitError, LowerError,
    LoweredAnalysisKind, MAX_PROBES, NodeId, ProbeSpec, ResolvedProbeTarget, SolverOptions,
    SourceAc, SourceWaveform, SupplyStatus, classify_supply_status, emit_netlist,
    emit_netlist_with, format_finite_number,
};
use omnia_symbols::SymbolLibrary;

const G: i32 = PIN_LATTICE_NM;

fn pt(gx: i32, gy: i32) -> Pt {
    Pt {
        x: gx * G,
        y: gy * G,
    }
}

fn place_builtin(
    doc: &mut Doc,
    catalog: &Catalog,
    source_id: &str,
    at: Pt,
    orient: Orient,
    designator: &str,
    value: Option<&str>,
) -> PartId {
    let cmd = catalog
        .place_command_with_value(source_id, at, orient, designator.into(), value)
        .unwrap_or_else(|e| panic!("place {source_id}: {e}"));
    let change = doc
        .apply(cmd)
        .unwrap_or_else(|e| panic!("apply {source_id}: {e}"));
    match change.added.as_slice() {
        [ItemId::Part(id)] => *id,
        other => panic!("expected one added part, got {other:?}"),
    }
}

fn wire_manhattan(doc: &mut Doc, a: Pt, b: Pt) {
    if a == b {
        return;
    }
    if a.x == b.x || a.y == b.y {
        doc.apply(Command::AddWires(vec![Wire { a, b }])).unwrap();
    } else {
        let mid = Pt { x: b.x, y: a.y };
        doc.apply(Command::AddWires(vec![
            Wire { a, b: mid },
            Wire { a: mid, b },
        ]))
        .unwrap();
    }
}

fn add_label(doc: &mut Doc, at: Pt, text: &str) {
    doc.apply(Command::AddLabel(Label {
        at,
        text: text.into(),
    }))
    .unwrap();
}

fn set_real_param(doc: &mut Doc, part: PartId, name: &str, raw: &str, unit: Option<&str>) {
    let value = parse_value(raw, unit).expect("valid PK4 real");
    doc.apply(Command::SetParam {
        part,
        name: name.into(),
        value: Some(ParamValue::Real {
            raw: raw.into(),
            value,
        }),
    })
    .unwrap();
}

fn set_enum_param(doc: &mut Doc, part: PartId, name: &str, variant: &str) {
    doc.apply(Command::SetParam {
        part,
        name: name.into(),
        value: Some(ParamValue::Enum(variant.into())),
    })
    .unwrap();
}

/// `SINV1` + `XD8`: `omnia-sim` has zero GPUI / `omnia-app` / `omnia-agent` / async runtime
/// dependency across all edges, and zero `omnia-parts` runtime dependency (`--edges normal`).
#[test]
fn sinv1_dependency_boundaries() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();

    let run_tree = |edges: &str| {
        let output = ProcessCommand::new(env!("CARGO"))
            .current_dir(workspace)
            .args([
                "tree",
                "--locked",
                "--offline",
                "--all-features",
                "--target",
                "all",
                "--edges",
                edges,
                "--prefix",
                "none",
                "--format",
                "{p}",
                "-p",
                "omnia-sim",
            ])
            .output()
            .expect("run cargo tree");
        assert!(
            output.status.success(),
            "cargo tree failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("UTF-8 cargo tree")
    };

    let all_edges = run_tree("normal,build,dev");
    for line in all_edges.lines() {
        let name = line.split_whitespace().next().unwrap_or_default();
        assert!(
            name != "gpui"
                && !name.starts_with("gpui_")
                && name != "omnia-app"
                && name != "omnia-agent"
                && name != "tokio"
                && name != "async-std"
                && name != "smol",
            "SINV1/XD8 violation in all edges: omnia-sim depends on {line}"
        );
    }

    let runtime_edges = run_tree("normal");
    for line in runtime_edges.lines() {
        let name = line.split_whitespace().next().unwrap_or_default();
        assert!(
            name != "omnia-parts",
            "XD3/XD8 violation: omnia-sim has runtime dependency on {line}"
        );
    }
}

/// `CD18` / `SD7`: `CircuitIr::lower` records `(lineage, revision)` and refuses both a stale
/// revision in one lineage and equal-revision bindings from a divergent fork.
#[test]
fn cd18_stale_revision_and_divergent_fork_refused() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();

    let mut doc = Doc::new();
    let v1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-dc",
        pt(0, 0),
        Orient::IDENTITY,
        "V1",
        Some("5"),
    );
    let r1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(10, 0),
        Orient::IDENTITY,
        "R1",
        Some("10k"),
    );
    let gnd = place_builtin(
        &mut doc,
        &catalog,
        "omnia:ground",
        pt(0, 12),
        Orient::IDENTITY,
        "",
        None,
    );
    let v1_pins = doc.pins(v1).unwrap().to_vec();
    let r1_pins = doc.pins(r1).unwrap().to_vec();
    let gnd_pins = doc.pins(gnd).unwrap().to_vec();
    wire_manhattan(&mut doc, v1_pins[0], r1_pins[0]);
    wire_manhattan(&mut doc, v1_pins[1], gnd_pins[0]);
    wire_manhattan(&mut doc, r1_pins[1], gnd_pins[0]);

    // 1. Fresh bindings succeed and retain (lineage, revision).
    let circuit_v0 = Circuit::build(&doc, &symbols);
    let bindings_v0 = circuit_v0.bindings(&doc).unwrap();
    let (ir, _) = CircuitIr::lower(&doc, &bindings_v0, &Analysis::Op, &[]).unwrap();
    assert_eq!(ir.lineage(), doc.lineage());
    assert_eq!(ir.revision(), doc.revision());
    assert!(ir.matches_doc(&doc));

    // 2. Stale revision in the same lineage is refused.
    let mut doc_advanced = doc.fork();
    let circuit_adv = Circuit::build(&doc_advanced, &symbols);
    let stale_bindings = circuit_adv.bindings(&doc_advanced).unwrap();
    let rev_before = doc_advanced.revision();
    set_real_param(&mut doc_advanced, r1, "resistance", "22k", Some("ohm"));
    assert_eq!(doc_advanced.revision(), rev_before + 1);
    let err = CircuitIr::lower(&doc_advanced, &stale_bindings, &Analysis::Op, &[]).unwrap_err();
    match err {
        LowerError::StaleBindings(stale) => {
            assert_eq!(stale.bindings_lineage, doc_advanced.lineage());
            assert_eq!(stale.doc_lineage, doc_advanced.lineage());
            assert_eq!(stale.bindings_revision, rev_before);
            assert_eq!(stale.doc_revision, rev_before + 1);
        }
        other => panic!("expected StaleBindings, got {other:?}"),
    }

    // 3. Two divergent forks at the EXACT SAME revision: fork A's valid bindings must be refused
    //    when lowered against fork B.
    let mut fork_a = doc.fork();
    let mut fork_b = doc.fork();
    assert_eq!(fork_a.revision(), fork_b.revision());
    assert_ne!(fork_a.lineage(), fork_b.lineage());

    // Different edits advancing both forks to the exact same revision.
    set_real_param(&mut fork_a, r1, "resistance", "4.7k", Some("ohm"));
    set_real_param(&mut fork_b, r1, "resistance", "100k", Some("ohm"));
    assert_eq!(fork_a.revision(), fork_b.revision());

    let circuit_a = Circuit::build(&fork_a, &symbols);
    let bindings_a = circuit_a.bindings(&fork_a).unwrap();
    let err = CircuitIr::lower(&fork_b, &bindings_a, &Analysis::Op, &[]).unwrap_err();
    match err {
        LowerError::StaleBindings(stale) => {
            assert_eq!(stale.bindings_revision, stale.doc_revision);
            assert_eq!(stale.bindings_lineage, fork_a.lineage());
            assert_eq!(stale.doc_lineage, fork_b.lineage());
            assert_ne!(stale.bindings_lineage, stale.doc_lineage);
        }
        other => panic!("expected divergent-fork StaleBindings, got {other:?}"),
    }
    assert!(!ir.matches_doc(&fork_b));
}

/// `SK10` / `CK4` / `SQ3`: multiple `Ground` symbols and `"0"` labels collapse into `NodeId(0)`,
/// while `"GND"` labels and `PinRole::Ground` pins alone do NOT become node `0`.
#[test]
fn sk10_ground_collapsing_and_gnd_label_non_ground() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();

    let mut doc = Doc::new();
    let r1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(0, 0),
        Orient::IDENTITY,
        "R1",
        Some("1k"),
    );
    let r2 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(12, 0),
        Orient::IDENTITY,
        "R2",
        Some("2k"),
    );
    let r3 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(24, 0),
        Orient::IDENTITY,
        "R3",
        Some("3k"),
    );
    let gnd1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:ground",
        pt(0, 10),
        Orient::IDENTITY,
        "",
        None,
    );
    let gnd2 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:ground",
        pt(12, 10),
        Orient::IDENTITY,
        "",
        None,
    );

    let r1_p = doc.pins(r1).unwrap().to_vec();
    let r2_p = doc.pins(r2).unwrap().to_vec();
    let r3_p = doc.pins(r3).unwrap().to_vec();
    let g1_p = doc.pins(gnd1).unwrap()[0];
    let g2_p = doc.pins(gnd2).unwrap()[0];

    // Three separate ground nets: gnd1, gnd2, and label "0" on r3 pin 1.
    wire_manhattan(&mut doc, r1_p[1], g1_p);
    wire_manhattan(&mut doc, r2_p[1], g2_p);
    add_label(&mut doc, r3_p[1], "0");

    // A net labelled "GND" without declared ground evidence must NOT collapse to NodeId(0).
    add_label(&mut doc, r1_p[0], "GND");

    // A Component part whose pin carries PinRole::Ground (without a Ground symbol or "0" label)
    // must ALSO NOT collapse to NodeId(0) (SK10/CK4).
    let base_res = catalog.resolve("omnia:resistor").unwrap();
    let mut gnd_role_def = (*base_res.embedded).clone();
    gnd_role_def.source_id = "custom:resistor-gnd-role-pin".into();
    gnd_role_def.content_hash = None;
    gnd_role_def.pins[1].role = PinRole::Ground;
    omnia_doc::part_def::validate(&gnd_role_def).unwrap();
    let sym = gnd_role_def.symbol;
    let lp = gnd_role_def.local_pins.clone();
    let lb = gnd_role_def.local_bounds;
    let ch = doc
        .apply(Command::PlacePart {
            part: Part {
                symbol: sym,
                at: pt(36, 0),
                orient: Orient::IDENTITY,
                designator: "R4".into(),
                value: "10k".into(),
            },
            local_pins: lp,
            local_bounds: lb,
            def: PlaceDef::Embed(Arc::new(gnd_role_def)),
            params: Params::new(),
        })
        .unwrap();
    let [ItemId::Part(r4)] = ch.added.as_slice() else {
        panic!("expected one part");
    };

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let (ir, map) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap();

    let net_g1 = bindings.net_of_pin(r1, 1).unwrap().net;
    let net_g2 = bindings.net_of_pin(r2, 1).unwrap().net;
    let net_zero = bindings.net_of_pin(r3, 1).unwrap().net;
    let net_gnd_label = bindings.net_of_pin(r1, 0).unwrap().net;
    let net_gnd_role = bindings.net_of_pin(*r4, 1).unwrap().net;

    assert_ne!(net_g1, net_g2);
    assert_ne!(net_g1, net_zero);
    assert_eq!(map.node_of_net(net_g1), Some(NodeId::GROUND));
    assert_eq!(map.node_of_net(net_g2), Some(NodeId::GROUND));
    assert_eq!(map.node_of_net(net_zero), Some(NodeId::GROUND));

    let gnd_nets = map.nets_of_node(NodeId::GROUND);
    assert_eq!(gnd_nets.len(), 3);
    assert!(gnd_nets.contains(&net_g1));
    assert!(gnd_nets.contains(&net_g2));
    assert!(gnd_nets.contains(&net_zero));

    let gnd_label_node = map.node_of_net(net_gnd_label).unwrap();
    assert!(
        !gnd_label_node.is_ground(),
        "label GND alone must never become NodeId(0) (SK10/SQ3)"
    );
    let gnd_role_node = map.node_of_net(net_gnd_role).unwrap();
    assert!(
        !gnd_role_node.is_ground(),
        "PinRole::Ground alone must never become NodeId(0) (SK10/CK4)"
    );

    let netlist = ir.emit_netlist();
    assert!(netlist.contains("R1 n1 0 1000\n"));
}

/// `SD10` / `ERC010`: rails with the same ASCII-case-folded name join into one solver node driven
/// by one synthesized DC source; conflicting voltages on the same rail name are refused.
#[test]
fn sd10_rail_joining_and_voltage_conflict_refusal() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();

    let mut doc = Doc::new();
    let rail_a = place_builtin(
        &mut doc,
        &catalog,
        "omnia:rail-pos-12v",
        pt(0, 0),
        Orient::IDENTITY,
        "",
        Some("+12V"),
    );
    let rail_b = place_builtin(
        &mut doc,
        &catalog,
        "omnia:rail-pos-12v",
        pt(20, 0),
        Orient::IDENTITY,
        "",
        Some("+12v"),
    );
    let r1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(0, 8),
        Orient::ROT_90,
        "R1",
        Some("10k"),
    );
    let r2 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(20, 8),
        Orient::ROT_90,
        "R2",
        Some("20k"),
    );
    let gnd = place_builtin(
        &mut doc,
        &catalog,
        "omnia:ground",
        pt(10, 16),
        Orient::IDENTITY,
        "",
        None,
    );

    let ra_p = doc.pins(rail_a).unwrap()[0];
    let rb_p = doc.pins(rail_b).unwrap()[0];
    let r1_p = doc.pins(r1).unwrap().to_vec();
    let r2_p = doc.pins(r2).unwrap().to_vec();
    let gnd_p = doc.pins(gnd).unwrap()[0];

    wire_manhattan(&mut doc, ra_p, r1_p[0]);
    wire_manhattan(&mut doc, rb_p, r2_p[0]);
    wire_manhattan(&mut doc, r1_p[1], gnd_p);
    wire_manhattan(&mut doc, r2_p[1], gnd_p);

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let net_a = bindings.net_of_pin(rail_a, 0).unwrap().net;
    let net_b = bindings.net_of_pin(rail_b, 0).unwrap().net;
    assert_ne!(net_a, net_b, "rails sit on distinct connectivity nets");

    let (ir, map) = CircuitIr::lower(
        &doc,
        &bindings,
        &Analysis::Op,
        &[ProbeSpec::net_voltage("supply", "+12V")],
    )
    .unwrap();

    let node_a = map.node_of_net(net_a).unwrap();
    let node_b = map.node_of_net(net_b).unwrap();
    assert_eq!(
        node_a, node_b,
        "case-folded rail names join one solver node"
    );
    assert!(!node_a.is_ground());
    assert_eq!(map.nets_of_node(node_a).len(), 2);

    // Exactly one synthesized DC rail source, shared by both rail parts in SourceMap.
    let v_devs: Vec<_> = ir
        .devices()
        .iter()
        .filter(|d| matches!(d.kind, DeviceKind::VSource { .. }))
        .collect();
    assert_eq!(v_devs.len(), 1);
    assert_eq!(v_devs[0].spice_name, "V__rail_p12v");
    assert_eq!(map.devices_of_part(rail_a), map.devices_of_part(rail_b));
    assert_eq!(map.devices_of_part(rail_a).len(), 1);
    assert_eq!(map.parts_of_device(map.devices_of_part(rail_a)[0]).len(), 2);
    assert_eq!(
        ir.probes()[0].target,
        ResolvedProbeTarget::NodeVoltage(node_a)
    );

    // Conflicting voltage on the same folded rail name -> LowerError::ConflictingRailVoltage.
    set_real_param(&mut doc, rail_b, "dc", "15", Some("V"));
    let circuit_bad = Circuit::build(&doc, &symbols);
    let bindings_bad = circuit_bad.bindings(&doc).unwrap();
    let err = CircuitIr::lower(&doc, &bindings_bad, &Analysis::Op, &[]).unwrap_err();
    match err {
        LowerError::ConflictingRailVoltage {
            parts, voltages, ..
        } => {
            assert_eq!(parts.len(), 2);
            assert_eq!(voltages.len(), 2);
            assert_ne!(voltages[0], voltages[1]);
        }
        other => panic!("expected ConflictingRailVoltage, got {other:?}"),
    }
}

/// `PD5`: lowering wires device terminals strictly in embedded `terminals` order, not raw pin
/// index order.
#[test]
fn pd5_embedded_terminal_order_is_authoritative() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();

    let base_diode = catalog.resolve("omnia:diode-signal").unwrap();
    let mut swapped_def = (*base_diode.embedded).clone();
    swapped_def.source_id = "custom:diode-swapped".into();
    swapped_def.content_hash = None;
    let EmbeddedSimBinding::Model {
        ref mut terminals, ..
    } = swapped_def.sim
    else {
        panic!("expected Model binding");
    };
    terminals.reverse();
    omnia_doc::part_def::validate(&swapped_def).unwrap();

    let build_with_def = |def: Arc<EmbeddedPartDef>| {
        let mut doc = Doc::new();
        let sym_id = def.symbol;
        let local_pins = def.local_pins.clone();
        let local_bounds = def.local_bounds;
        let change = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: sym_id,
                    at: pt(0, 0),
                    orient: Orient::IDENTITY,
                    designator: "D1".into(),
                    value: "".into(),
                },
                local_pins,
                local_bounds,
                def: PlaceDef::Embed(def),
                params: Params::new(),
            })
            .unwrap();
        let [ItemId::Part(d1)] = change.added.as_slice() else {
            panic!("expected one part");
        };
        let d_pins = doc.pins(*d1).unwrap().to_vec();
        add_label(&mut doc, d_pins[0], "A_SIDE");
        add_label(&mut doc, d_pins[1], "K_SIDE");
        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let (ir, _) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap();
        match &ir.devices()[0].kind {
            DeviceKind::ModelInstance { nodes, .. } => nodes.clone(),
            other => panic!("expected ModelInstance, got {other:?}"),
        }
    };

    let normal_nodes = build_with_def(Arc::clone(&base_diode.embedded));
    let swapped_nodes = build_with_def(Arc::new(swapped_def));
    assert_eq!(normal_nodes.len(), 2);
    assert_ne!(normal_nodes[0], normal_nodes[1]);
    assert_eq!(swapped_nodes, vec![normal_nodes[1], normal_nodes[0]]);
}

/// `XD3` / `PK12`: model selection comes strictly from the embedded binding and `model` enum
/// parameter, never from `Part::value`.
#[test]
fn xd3_model_selection_ignores_part_value_and_obeys_model_enum() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();

    let base_diode = catalog.resolve("omnia:diode-signal").unwrap();
    let mut multi_def = (*base_diode.embedded).clone();
    multi_def.source_id = "custom:diode-dual".into();
    multi_def.content_hash = None;
    multi_def.primary_param = None;
    multi_def.params = vec![EmbeddedParamSpec {
        name: "model".into(),
        label: "Model".into(),
        kind: ParamKind::Enum(vec!["DIODE_FAST".into(), "DIODE_SLOW".into()]),
        default: ParamValue::Enum("DIODE_FAST".into()),
        optional: false,
    }];
    let deck = ".model DIODE_FAST D(IS=1e-9 N=1.5)\n.model DIODE_SLOW D(IS=1e-12 N=2.0)\n";
    multi_def.sim = EmbeddedSimBinding::Model {
        spice_prefix: 'D',
        entry: "DIODE_FAST".into(),
        terminals: vec![0, 1],
        spice: deck.into(),
        supply: None,
    };
    omnia_doc::part_def::validate(&multi_def).unwrap();

    let mut doc = Doc::new();
    let sym = multi_def.symbol;
    let lp = multi_def.local_pins.clone();
    let lb = multi_def.local_bounds;
    let change = doc
        .apply(Command::PlacePart {
            part: Part {
                symbol: sym,
                at: pt(0, 0),
                orient: Orient::IDENTITY,
                designator: "D1".into(),
                // Deliberately put the OTHER model name in Part::value — lowering must ignore it!
                value: "DIODE_SLOW".into(),
            },
            local_pins: lp,
            local_bounds: lb,
            def: PlaceDef::Embed(Arc::new(multi_def)),
            params: Params::new(),
        })
        .unwrap();
    let [ItemId::Part(d1)] = change.added.as_slice() else {
        panic!("expected one part");
    };

    let c1 = Circuit::build(&doc, &symbols);
    let b1 = c1.bindings(&doc).unwrap();
    let (ir1, _) = CircuitIr::lower(&doc, &b1, &Analysis::Op, &[]).unwrap();
    match &ir1.devices()[0].kind {
        DeviceKind::ModelInstance { model_name, .. } => assert_eq!(&**model_name, "DIODE_FAST"),
        other => panic!("expected ModelInstance, got {other:?}"),
    }

    // Override `model` enum parameter -> lowering switches to DIODE_SLOW.
    set_enum_param(&mut doc, *d1, "model", "DIODE_SLOW");
    let c2 = Circuit::build(&doc, &symbols);
    let b2 = c2.bindings(&doc).unwrap();
    let (ir2, _) = CircuitIr::lower(&doc, &b2, &Analysis::Op, &[]).unwrap();
    match &ir2.devices()[0].kind {
        DeviceKind::ModelInstance { model_name, .. } => assert_eq!(&**model_name, "DIODE_SLOW"),
        other => panic!("expected ModelInstance, got {other:?}"),
    }
}

/// `SD3` / `SQ8`: covers all four `SupplyDecl` cases:
/// 1. Both supplies connected -> wires directly, no implicit sources.
/// 2. Neither connected with `implicit` fallback (`opamp-generic` ±15 V) -> synthesizes 2 DC
///    sources referenced to node `0` while keeping `SINV12` intact.
/// 3. Exactly one supply pin connected (pos only, and neg only) -> `LowerError::PartialSupply`.
/// 4. Neither connected without `implicit` fallback (`opamp-jfet` & `opamp-gp`) ->
///    `LowerError::MissingSupply`.
#[test]
fn sd3_supply_decl_all_four_cases() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();

    // Helper: place an op-amp with its input/output pins wired to resistors & ground.
    let setup_opamp = |source_id: &str| {
        let mut doc = Doc::new();
        let u1 = place_builtin(
            &mut doc,
            &catalog,
            source_id,
            pt(0, 0),
            Orient::IDENTITY,
            "U1",
            None,
        );
        let gnd = place_builtin(
            &mut doc,
            &catalog,
            "omnia:ground",
            pt(-12, 12),
            Orient::IDENTITY,
            "",
            None,
        );
        let r_load = place_builtin(
            &mut doc,
            &catalog,
            "omnia:resistor",
            pt(14, 0),
            Orient::IDENTITY,
            "R1",
            Some("10k"),
        );
        let def = doc.part_def(doc.part_def_id(u1).unwrap()).unwrap().clone();
        let u_pins = doc.pins(u1).unwrap().to_vec();
        let g_pt = doc.pins(gnd).unwrap()[0];
        let r_pins = doc.pins(r_load).unwrap().to_vec();

        let pin_idx_by_num = |num: &str| {
            def.pins
                .iter()
                .position(|p| &*p.number == num)
                .expect("pin number")
        };
        let inp = pin_idx_by_num("3");
        let inn = pin_idx_by_num("2");
        let vpos = pin_idx_by_num("8");
        let vneg = pin_idx_by_num("4");
        let out = pin_idx_by_num("1");

        // Tie in+ to ground, out -> in- (unity follower) and load resistor to ground.
        wire_manhattan(&mut doc, u_pins[inp], g_pt);
        wire_manhattan(&mut doc, u_pins[out], r_pins[0]);
        wire_manhattan(&mut doc, u_pins[inn], r_pins[0]);
        wire_manhattan(&mut doc, r_pins[1], g_pt);
        (doc, u1, u_pins[vpos], u_pins[vneg])
    };

    // Case 1: Both supplies connected (+12V and -12V rails).
    {
        let (mut doc, u1, vpos_pt, vneg_pt) = setup_opamp("omnia:opamp-generic");
        let r_pos = place_builtin(
            &mut doc,
            &catalog,
            "omnia:rail-pos-12v",
            pt(0, -10),
            Orient::IDENTITY,
            "",
            None,
        );
        let r_neg = place_builtin(
            &mut doc,
            &catalog,
            "omnia:rail-neg-12v",
            pt(0, 10),
            Orient::IDENTITY,
            "",
            None,
        );
        let rp_pt = doc.pins(r_pos).unwrap()[0];
        let rn_pt = doc.pins(r_neg).unwrap()[0];
        wire_manhattan(&mut doc, vpos_pt, rp_pt);
        wire_manhattan(&mut doc, vneg_pt, rn_pt);

        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let def = doc.part_def(doc.part_def_id(u1).unwrap()).unwrap();
        assert_eq!(
            classify_supply_status(def, u1, &bindings).unwrap(),
            Some(SupplyStatus::Connected)
        );
        let (ir, map) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap();
        assert!(ir.implicit_supply_parts().is_empty());
        assert_eq!(map.devices_of_part(u1).len(), 1);
        assert!(
            !ir.emit_netlist().contains("V__sup_"),
            "connected supplies must not emit implicit fallback sources"
        );
    }

    // Case 2: Neither connected, implicit fallback (+15 V / -15 V) present (`opamp-generic`).
    {
        let (doc, u1, _, _) = setup_opamp("omnia:opamp-generic");
        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let def = doc.part_def(doc.part_def_id(u1).unwrap()).unwrap();
        assert_eq!(
            classify_supply_status(def, u1, &bindings).unwrap(),
            Some(SupplyStatus::ImplicitFallback {
                pos_v: FiniteF64::new(15.0).unwrap(),
                neg_v: FiniteF64::new(-15.0).unwrap(),
            })
        );
        let (ir, map) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap();
        assert_eq!(ir.implicit_supply_parts(), &[u1]);
        // u1 owns 3 devices: 2 implicit DC voltage sources + 1 subckt instance.
        assert_eq!(map.devices_of_part(u1).len(), 3);
        let netlist = ir.emit_netlist();
        assert!(netlist.contains("V__sup_pos_U1 "));
        assert!(netlist.contains(" DC 15\n"));
        assert!(netlist.contains("V__sup_neg_U1 "));
        assert!(netlist.contains(" DC -15\n"));
        assert!(netlist.contains("XU1 "));
        assert!(netlist.contains("OPAMP_GENERIC\n"));

        // SINV12: every non-ground NodeId still maps to a live NetId.
        for raw in 1..ir.node_count() {
            let nets = map.nets_of_node(NodeId::GROUND);
            let _ = nets;
            let n = ir
                .devices()
                .iter()
                .flat_map(|d| match &d.kind {
                    DeviceKind::VSource { pos, .. } => vec![*pos],
                    _ => vec![],
                })
                .find(|node| node.index() == raw);
            if let Some(node) = n {
                assert!(!map.nets_of_node(node).is_empty());
            }
        }
    }

    // Case 3a: Only positive supply connected -> PartialSupply Error.
    {
        let (mut doc, u1, vpos_pt, _) = setup_opamp("omnia:opamp-generic");
        let r_pos = place_builtin(
            &mut doc,
            &catalog,
            "omnia:rail-pos-12v",
            pt(0, -10),
            Orient::IDENTITY,
            "",
            None,
        );
        let rp_pt = doc.pins(r_pos).unwrap()[0];
        wire_manhattan(&mut doc, vpos_pt, rp_pt);

        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let err = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap_err();
        assert_eq!(
            err,
            LowerError::PartialSupply {
                part: u1,
                pos_connected: true,
                neg_connected: false,
            }
        );
    }

    // Case 3b: Only negative supply connected -> PartialSupply Error.
    {
        let (mut doc, u1, _, vneg_pt) = setup_opamp("omnia:opamp-generic");
        let r_neg = place_builtin(
            &mut doc,
            &catalog,
            "omnia:rail-neg-12v",
            pt(0, 10),
            Orient::IDENTITY,
            "",
            None,
        );
        let rn_pt = doc.pins(r_neg).unwrap()[0];
        wire_manhattan(&mut doc, vneg_pt, rn_pt);

        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let err = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap_err();
        assert_eq!(
            err,
            LowerError::PartialSupply {
                part: u1,
                pos_connected: false,
                neg_connected: true,
            }
        );
    }

    // Case 4: Neither connected and no implicit fallback (`opamp-jfet` and `opamp-gp`) -> MissingSupply Error.
    for id in ["omnia:opamp-jfet", "omnia:opamp-gp"] {
        let (doc, u1, _, _) = setup_opamp(id);
        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let err = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap_err();
        assert_eq!(err, LowerError::MissingSupply { part: u1 }, "{id}");
    }
}

/// Defensive S1.2 check: a previously embedded pulse source with `period <= 0` is diagnosed before
/// emitting any deck.
#[test]
fn s1_2_non_positive_pulse_period_diagnosed() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();

    let base_pulse = catalog.resolve("omnia:vsource-pulse").unwrap();
    let mut legacy_pulse = (*base_pulse.embedded).clone();
    legacy_pulse.source_id = "custom:legacy-pulse-zero-period".into();
    legacy_pulse.content_hash = None;
    let period_spec = legacy_pulse
        .params
        .iter_mut()
        .find(|p| &*p.name == "period")
        .unwrap();
    period_spec.kind = ParamKind::Real {
        unit: Some("s".into()),
        min: Some(FiniteF64::new(0.0).unwrap()),
        max: None,
    };
    period_spec.default = ParamValue::Real {
        raw: "0".into(),
        value: FiniteF64::new(0.0).unwrap(),
    };
    omnia_doc::part_def::validate(&legacy_pulse).unwrap();

    let mut doc = Doc::new();
    let sym = legacy_pulse.symbol;
    let lp = legacy_pulse.local_pins.clone();
    let lb = legacy_pulse.local_bounds;
    let change = doc
        .apply(Command::PlacePart {
            part: Part {
                symbol: sym,
                at: pt(0, 0),
                orient: Orient::IDENTITY,
                designator: "V1".into(),
                value: "5".into(),
            },
            local_pins: lp,
            local_bounds: lb,
            def: PlaceDef::Embed(Arc::new(legacy_pulse)),
            params: Params::new(),
        })
        .unwrap();
    let [ItemId::Part(v1)] = change.added.as_slice() else {
        panic!("expected one part");
    };

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let err = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap_err();
    assert_eq!(
        err,
        LowerError::InvalidPulsePeriod {
            part: *v1,
            period: 0.0,
        }
    );
}

/// `SD3` / `SD2` / `SINV6` / `SINV12`: exercises passives (`10M` -> `1e7`, `tc1`, `ic`,
/// potentiometer split including wiper extremes), sources (`DC`/`SIN`/`PULSE`/`AC`, `I`),
/// dependent sources (`E`, `G`, `F`, `H`), switch (`S`), models (`D`, `Q`), subckts (`M`, op-amp),
/// deck deduplication, all 4 analyses, and complete `SourceMap` invariants.
#[test]
fn sd3_all_device_kinds_analyses_and_sinv12_source_map() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();

    let mut doc = Doc::new();
    let r_10m = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(0, 0),
        Orient::IDENTITY,
        "R1",
        Some("10M"),
    );
    set_real_param(&mut doc, r_10m, "tc1", "1e-4", Some("1/K"));

    let c1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:capacitor",
        pt(10, 0),
        Orient::IDENTITY,
        "C1",
        Some("22n"),
    );
    set_real_param(&mut doc, c1, "ic", "1m", Some("V"));

    let l1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:inductor",
        pt(20, 0),
        Orient::IDENTITY,
        "L1",
        Some("10m"),
    );
    set_real_param(&mut doc, l1, "ic", "2m", Some("A"));

    let pot = place_builtin(
        &mut doc,
        &catalog,
        "omnia:potentiometer",
        pt(30, 0),
        Orient::IDENTITY,
        "R2",
        Some("20k"),
    );
    set_real_param(&mut doc, pot, "wiper", "25%", Some("ratio"));

    let v_dc = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-dc",
        pt(0, 12),
        Orient::IDENTITY,
        "V1",
        Some("5"),
    );
    let v_ac = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-ac",
        pt(10, 12),
        Orient::IDENTITY,
        "V2",
        Some("2"),
    );
    let v_pulse = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-pulse",
        pt(20, 12),
        Orient::IDENTITY,
        "V3",
        Some("5"),
    );
    let i_dc = place_builtin(
        &mut doc,
        &catalog,
        "omnia:isource-dc",
        pt(30, 12),
        Orient::IDENTITY,
        "I1",
        Some("1m"),
    );
    let e1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vcvs",
        pt(0, 24),
        Orient::IDENTITY,
        "E1",
        Some("10"),
    );
    let g1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vccs",
        pt(12, 24),
        Orient::IDENTITY,
        "G1",
        Some("2m"),
    );
    // Two diodes sharing the same embedded deck -> must deduplicate to 1 .model card.
    let d1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:diode-signal",
        pt(24, 24),
        Orient::IDENTITY,
        "D1",
        None,
    );
    let d2 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:diode-signal",
        pt(34, 24),
        Orient::IDENTITY,
        "D2",
        None,
    );
    let q1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:bjt-npn-gp",
        pt(0, 36),
        Orient::IDENTITY,
        "Q1",
        None,
    );
    let m1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:mosfet-nmos-enh",
        pt(12, 36),
        Orient::IDENTITY,
        "M1",
        None,
    );

    // Custom 4-terminal CCCS, CCVS, Switch, and a 0-pin mechanical annotation part (binding None).
    let vcvs_def = catalog.resolve("omnia:vcvs").unwrap();
    let make_4pin_part = |doc: &mut Doc,
                          source_id: &str,
                          kind: PrimitiveKind,
                          param_name: &str,
                          param_raw: &str,
                          at: Pt,
                          desig: &str| {
        let mut def = (*vcvs_def.embedded).clone();
        def.source_id = source_id.into();
        def.content_hash = None;
        def.primary_param = None;
        def.params = vec![EmbeddedParamSpec {
            name: param_name.into(),
            label: param_name.into(),
            kind: ParamKind::Real {
                unit: None,
                min: None,
                max: None,
            },
            default: ParamValue::Real {
                raw: param_raw.into(),
                value: parse_value(param_raw, None).unwrap(),
            },
            optional: false,
        }];
        def.sim = EmbeddedSimBinding::Primitive {
            kind,
            terminals: vec![0, 1, 2, 3],
        };
        omnia_doc::part_def::validate(&def).unwrap();
        let sym = def.symbol;
        let lp = def.local_pins.clone();
        let lb = def.local_bounds;
        let ch = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: sym,
                    at,
                    orient: Orient::IDENTITY,
                    designator: desig.into(),
                    value: "".into(),
                },
                local_pins: lp,
                local_bounds: lb,
                def: PlaceDef::Embed(Arc::new(def)),
                params: Params::new(),
            })
            .unwrap();
        let [ItemId::Part(id)] = ch.added.as_slice() else {
            panic!("expected 1 part");
        };
        *id
    };

    let f1 = make_4pin_part(
        &mut doc,
        "custom:cccs",
        PrimitiveKind::Cccs,
        "gain",
        "50",
        pt(24, 36),
        "F1",
    );
    let h1 = make_4pin_part(
        &mut doc,
        "custom:ccvs",
        PrimitiveKind::Ccvs,
        "rm",
        "1k",
        pt(36, 36),
        "H1",
    );
    let sw1 = make_4pin_part(
        &mut doc,
        "custom:switch",
        PrimitiveKind::Switch,
        "ron",
        "2",
        pt(48, 36),
        "S1",
    );

    // 0-pin mechanical part with EmbeddedSimBinding::None — skipped cleanly, 0 devices.
    let mech_def = EmbeddedPartDef {
        source_id: "custom:mounting-hole".into(),
        content_hash: None,
        name: "Mounting hole".into(),
        category: "Mechanical".into(),
        description: "Non-electrical mounting hole".into(),
        designator_prefix: "MH".into(),
        symbol: symbols.by_name("Ground-COM-General").unwrap(),
        local_pins: Vec::new(),
        local_bounds: Rect::new(pt(-1, -1), pt(1, 1)).unwrap(),
        pins: Vec::new(),
        params: Vec::new(),
        primary_param: None,
        sim: EmbeddedSimBinding::None,
    };
    omnia_doc::part_def::validate(&mech_def).unwrap();
    let mech_id = {
        let ch = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: mech_def.symbol,
                    at: pt(60, 0),
                    orient: Orient::IDENTITY,
                    designator: "MH1".into(),
                    value: "".into(),
                },
                local_pins: Vec::new(),
                local_bounds: mech_def.local_bounds,
                def: PlaceDef::Embed(Arc::new(mech_def)),
                params: Params::new(),
            })
            .unwrap();
        let [ItemId::Part(id)] = ch.added.as_slice() else {
            panic!("expected 1 part");
        };
        *id
    };

    let gnd = place_builtin(
        &mut doc,
        &catalog,
        "omnia:ground",
        pt(0, 48),
        Orient::IDENTITY,
        "",
        None,
    );
    let g_pt = doc.pins(gnd).unwrap()[0];
    let vdc_neg = doc.pins(v_dc).unwrap()[1];
    let r10m_p0 = doc.pins(r_10m).unwrap()[0];
    wire_manhattan(&mut doc, vdc_neg, g_pt);
    add_label(&mut doc, r10m_p0, "out");

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();

    // Test OP, DC, AC (dec/oct/lin), and TRAN analyses + probes.
    let probes = vec![
        ProbeSpec::net_voltage("v_out", "out"),
        ProbeSpec::diff_voltage("v_diff", "out", "0"),
        ProbeSpec::branch_current("i_v1", v_dc),
        ProbeSpec::branch_current("i_f1_sense", f1),
    ];

    let (ir_op, map) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &probes).unwrap();
    let op_text = emit_netlist(&ir_op, &SolverOptions::INTERACTIVE).unwrap();

    // SINV6: 10M reaches netlist as `1e7`, never `10M`.
    assert!(
        op_text.contains(" 1e7 tc1=1e-4\n"),
        "expected 10M -> 1e7 with tc1:\n{op_text}"
    );
    assert!(!op_text.contains("10M"));
    assert!(op_text.contains("2.2e-8 IC=0.001\n"));
    assert!(op_text.contains("0.01 IC=0.002\n"));
    // Potentiometer 20k @ 25% -> upper leg (1-0.25)*20k = 15000, lower leg 0.25*20k = 5000.
    assert!(op_text.contains("R2__a "));
    assert!(op_text.contains(" 15000\n"));
    assert!(op_text.contains("R2__b "));
    assert!(op_text.contains(" 5000\n"));
    // Sources, dependent sources, switch, deduplicated diode model, BJT, MOSFET subckt.
    assert!(op_text.contains("V1 "));
    assert!(op_text.contains("V2 "));
    assert!(op_text.contains(" AC 1 0 SIN(0 2 1000 0)\n"));
    assert!(op_text.contains(" PULSE(0 5 0 1e-6 1e-6 5e-4 0.001)\n"));
    assert!(op_text.contains("I1 "));
    assert!(op_text.contains("E1 "));
    assert!(op_text.contains("G1 "));
    assert!(op_text.contains("V__sense_F1 "));
    assert!(op_text.contains("F1 "));
    assert!(op_text.contains("V__sense_H1 "));
    assert!(op_text.contains("H1 "));
    assert!(op_text.contains(".model SW_MOD_1 SW(RON=2 ROFF=1e9 VT=0.5 VH=0)\n"));
    assert!(op_text.contains("S1 "));
    assert_eq!(
        op_text.matches(".model DIODE_SIGNAL").count(),
        1,
        "shared diode deck must be deduplicated"
    );
    assert!(op_text.contains("Q1 "));
    assert!(op_text.contains("XM1 "));
    assert!(op_text.contains(".options reltol=0.001 abstol=1e-12 vntol=1e-6 itl1=100\n"));
    assert!(op_text.contains(".temp 27\n"));
    assert!(op_text.contains("\n.op\n.end\n"));

    // Verify SINV12 SourceMap completeness across every live net and modelled part.
    for bnet in bindings.nets() {
        let node = map
            .node_of_net(bnet.net)
            .expect("every live net maps to a solver NodeId");
        assert!(
            map.nets_of_node(node).contains(&bnet.net),
            "inverse node_nets must contain NetId"
        );
    }
    for raw in 1..ir_op.node_count() {
        let node_nets_len = map.net_mappings().filter(|(_, n)| n.index() == raw).count();
        assert!(node_nets_len >= 1, "every non-ground node maps to >=1 net");
    }
    for idx in 0..ir_op.devices().len() {
        let dev_idx = omnia_sim::DeviceIdx::new(idx as u32);
        let owner = map
            .part_of_device(dev_idx)
            .expect("every device maps to a live PartId");
        assert!(doc.part(owner).is_some());
        assert!(map.devices_of_part(owner).contains(&dev_idx));
    }
    for modelled in [
        r_10m, c1, l1, pot, v_dc, v_ac, v_pulse, i_dc, e1, g1, d1, d2, q1, m1, f1, h1, sw1,
    ] {
        assert!(
            !map.devices_of_part(modelled).is_empty(),
            "modelled part {modelled:?} must map to >=1 device"
        );
    }
    assert_eq!(map.devices_of_part(pot).len(), 2);
    assert_eq!(map.devices_of_part(f1).len(), 2);
    assert_eq!(map.devices_of_part(h1).len(), 2);
    assert!(map.devices_of_part(mech_id).is_empty());
    assert!(map.devices_of_part(gnd).is_empty());

    // Verify DC, AC, and TRAN analysis netlist directives.
    let (ir_dc, _) = CircuitIr::lower(
        &doc,
        &bindings,
        &Analysis::Dc {
            source: v_dc,
            start: -2.0,
            stop: 5.0,
            step: 0.1,
        },
        &[],
    )
    .unwrap();
    assert!(matches!(
        ir_dc.analysis().kind(),
        LoweredAnalysisKind::Dc { source_name, .. } if source_name == "V1"
    ));
    assert!(ir_dc.emit_netlist().contains("\n.dc V1 -2 5 0.1\n.end\n"));

    for (sweep, kw) in [
        (AcSweep::Dec, "dec"),
        (AcSweep::Oct, "oct"),
        (AcSweep::Lin, "lin"),
    ] {
        let (ir_ac, _) = CircuitIr::lower(
            &doc,
            &bindings,
            &Analysis::Ac {
                sweep,
                points: 50,
                f_start_hz: 10.0,
                f_stop_hz: 1e6,
            },
            &[],
        )
        .unwrap();
        assert!(
            ir_ac
                .emit_netlist()
                .contains(&format!("\n.ac {kw} 50 10 1e6\n.end\n"))
        );
    }

    let (ir_tran, _) = CircuitIr::lower(
        &doc,
        &bindings,
        &Analysis::Tran {
            step_s: 1e-5,
            stop_s: 0.04,
            start_s: 0.001,
            max_step_s: Some(5e-6),
            uic: true,
        },
        &[],
    )
    .unwrap();
    assert!(
        ir_tran
            .emit_netlist_with_options(&SolverOptions::DIFFERENTIAL)
            .unwrap()
            .contains(".options reltol=1e-6 abstol=1e-13 vntol=1e-7 itl1=100\n")
    );
    assert!(
        ir_tran
            .emit_netlist()
            .contains("\n.tran 1e-5 0.04 0.001 5e-6 uic\n.end\n")
    );

    // Invalid DC source (resistor) and missing probe net / probe cap refusals.
    assert!(matches!(
        CircuitIr::lower(
            &doc,
            &bindings,
            &Analysis::Dc {
                source: r_10m,
                start: 0.0,
                stop: 5.0,
                step: 1.0,
            },
            &[],
        ),
        Err(LowerError::InvalidAnalysis { .. })
    ));
    assert!(matches!(
        CircuitIr::lower(
            &doc,
            &bindings,
            &Analysis::Op,
            &[ProbeSpec::net_voltage("missing", "NO_SUCH_NET")],
        ),
        Err(LowerError::InvalidProbe { .. })
    ));
    let too_many_probes: Vec<ProbeSpec> = (0..=MAX_PROBES)
        .map(|i| ProbeSpec::net_voltage(format!("p{i}"), "out"))
        .collect();
    assert!(matches!(
        CircuitIr::lower(&doc, &bindings, &Analysis::Op, &too_many_probes),
        Err(LowerError::LimitExceeded { kind: "probes", .. })
    ));
}

/// Potentiometer wiper endpoints `0.0` and `1.0` stay strictly positive and finite (no 0-ohm
/// SPICE resistor).
#[test]
fn potentiometer_wiper_extremes_stay_positive() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();

    for wiper in ["0", "0.5", "1"] {
        let mut doc = Doc::new();
        let pot = place_builtin(
            &mut doc,
            &catalog,
            "omnia:potentiometer",
            pt(0, 0),
            Orient::IDENTITY,
            "R3",
            Some("20k"),
        );
        set_real_param(&mut doc, pot, "wiper", wiper, Some("ratio"));
        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let (ir, _) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap();
        assert_eq!(ir.devices().len(), 2);
        for dev in ir.devices() {
            match dev.kind {
                DeviceKind::Resistor { resistance, .. } => {
                    assert!(
                        resistance.get() > 0.0,
                        "wiper={wiper} gave non-positive leg"
                    );
                }
                _ => panic!("expected resistor leg"),
            }
        }
    }
}

/// Unmodelled connected `Component` is refused (`ERC009` / `UnmodelledPart`), while an empty doc
/// lowers cleanly.
#[test]
fn unmodelled_connected_component_refused_and_empty_doc_ok() {
    let symbols = SymbolLibrary::builtin();

    let empty = Doc::new();
    let c_empty = Circuit::build(&empty, &symbols);
    let b_empty = c_empty.bindings(&empty).unwrap();
    let (ir_empty, map_empty) = CircuitIr::lower(&empty, &b_empty, &Analysis::Op, &[]).unwrap();
    assert_eq!(ir_empty.node_count(), 1);
    assert!(ir_empty.devices().is_empty());
    assert!(map_empty.nets_of_node(NodeId::GROUND).is_empty());

    let mut doc = Doc::new();
    let res_sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
    let ch = doc
        .apply(symbols.place_command(
            res_sym,
            pt(0, 0),
            Orient::IDENTITY,
            "R1".into(),
            "10k".into(),
        ))
        .unwrap();
    let [ItemId::Part(r1)] = ch.added.as_slice() else {
        panic!("expected one part");
    };
    let p0 = doc.pins(*r1).unwrap()[0];
    add_label(&mut doc, p0, "IN");

    let c = Circuit::build(&doc, &symbols);
    let b = c.bindings(&doc).unwrap();
    assert_eq!(
        CircuitIr::lower(&doc, &b, &Analysis::Op, &[]).unwrap_err(),
        LowerError::UnmodelledPart { part: *r1 }
    );
}

/// `SINV6` spot checks on key engineering values (including `10M` -> `1e7`, `-0.0` -> `"0"`,
/// AC source specs).
#[test]
fn sinv6_key_engineering_values_format_plain() {
    let ten_meg = parse_value("10M", Some("ohm")).unwrap();
    assert_eq!(format_finite_number(ten_meg), "1e7");
    assert_eq!(format_finite_number(FiniteF64::new(-0.0).unwrap()), "0");
    assert_eq!(
        format_finite_number(parse_value("22nF", Some("F")).unwrap()),
        "2.2e-8"
    );
    let _ = SourceAc {
        mag: FiniteF64::new(1.0).unwrap(),
        phase_deg: FiniteF64::new(0.0).unwrap(),
    };
    let _ = SourceWaveform::Dc(FiniteF64::new(5.0).unwrap());
}

/// Pass-1 review fix 1a (`SD10` / `ERC004`): a supply rail wired onto `NodeId::GROUND` is refused
/// with `LowerError::RailShortedToGround` naming the rail and its `PartId`s deterministically
/// rather than emitting a shorted `V__rail 0 0 DC v` source.
#[test]
fn sd10_rail_on_ground_net_refused_with_part_attribution() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();

    let mut doc = Doc::new();
    let rail_a = place_builtin(
        &mut doc,
        &catalog,
        "omnia:rail-pos-5v",
        pt(0, 0),
        Orient::IDENTITY,
        "",
        Some("+5V"),
    );
    let rail_b = place_builtin(
        &mut doc,
        &catalog,
        "omnia:rail-pos-5v",
        pt(16, 0),
        Orient::IDENTITY,
        "",
        Some("+5v"),
    );
    let gnd = place_builtin(
        &mut doc,
        &catalog,
        "omnia:ground",
        pt(16, 8),
        Orient::IDENTITY,
        "",
        None,
    );
    let rb_p = doc.pins(rail_b).unwrap()[0];
    let gnd_p = doc.pins(gnd).unwrap()[0];
    // Short only the second +5V rail to ground: rail joining pulls the entire +5V group to node 0.
    wire_manhattan(&mut doc, rb_p, gnd_p);

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let err = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap_err();
    assert_eq!(
        err,
        LowerError::RailShortedToGround {
            rail_name: "+5V".to_owned(),
            parts: vec![rail_a, rail_b],
        }
    );
}

/// Pass-1 review fix 1b (`SD10` / `ERC004`): two distinct rail names shorted onto the same solver
/// node (even at equal voltage) are refused with `LowerError::ShortedRails` naming both rails and
/// their `PartId`s rather than emitting parallel ideal voltage sources.
#[test]
fn sd10_distinct_rails_shorted_on_one_node_refused_even_at_equal_voltage() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();

    let mut doc = Doc::new();
    let rail_5v = place_builtin(
        &mut doc,
        &catalog,
        "omnia:rail-pos-5v",
        pt(0, 0),
        Orient::IDENTITY,
        "",
        Some("+5V"),
    );
    let rail_vcc = place_builtin(
        &mut doc,
        &catalog,
        "omnia:rail-pos-5v",
        pt(12, 0),
        Orient::IDENTITY,
        "",
        Some("VCC"),
    );
    let r1_p = doc.pins(rail_5v).unwrap()[0];
    let r2_p = doc.pins(rail_vcc).unwrap()[0];
    wire_manhattan(&mut doc, r1_p, r2_p);

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let err = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap_err();
    assert_eq!(
        err,
        LowerError::ShortedRails {
            rail_names: vec!["+5V".to_owned(), "VCC".to_owned()],
            parts: vec![rail_5v, rail_vcc],
        }
    );
}

/// Pass-1 review fix 2: top-level `.model` / `.subckt` symbol clashes across distinct embedded
/// decks or against synthesized switch models (`SW_MOD_*`) are refused with
/// `LowerError::ConflictingSpiceDefinition`, while identical embedded decks deduplicate cleanly
/// and nested `.model` definitions inside `.subckt` blocks do not clash.
#[test]
fn embedded_deck_symbol_clashes_refused_and_identical_decks_deduplicated() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();
    let base_diode = catalog.resolve("omnia:diode-signal").unwrap();

    let place_custom_diode =
        |doc: &mut Doc, source_id: &str, entry: &str, spice: &str, at: Pt, desig: &str| {
            let mut def = (*base_diode.embedded).clone();
            def.source_id = source_id.into();
            def.content_hash = None;
            def.sim = EmbeddedSimBinding::Model {
                spice_prefix: 'D',
                entry: entry.into(),
                terminals: vec![0, 1],
                spice: spice.into(),
                supply: None,
            };
            omnia_doc::part_def::validate(&def).unwrap();
            let sym = def.symbol;
            let lp = def.local_pins.clone();
            let lb = def.local_bounds;
            let ch = doc
                .apply(Command::PlacePart {
                    part: Part {
                        symbol: sym,
                        at,
                        orient: Orient::IDENTITY,
                        designator: desig.into(),
                        value: "".into(),
                    },
                    local_pins: lp,
                    local_bounds: lb,
                    def: PlaceDef::Embed(Arc::new(def)),
                    params: Params::new(),
                })
                .unwrap();
            let [ItemId::Part(id)] = ch.added.as_slice() else {
                panic!("expected one part");
            };
            *id
        };

    // (a1) Two differing embedded decks declaring the same top-level `.model` name (case-folded).
    {
        let mut doc = Doc::new();
        let d1 = place_custom_diode(
            &mut doc,
            "custom:diode-rev1",
            "D_SHARED",
            ".model D_SHARED D(IS=1e-9 N=1.5)\n",
            pt(0, 0),
            "D1",
        );
        let d2 = place_custom_diode(
            &mut doc,
            "custom:diode-rev2",
            "d_shared",
            ".model d_shared D(IS=2e-9 N=1.8)\n",
            pt(10, 0),
            "D2",
        );
        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let err = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap_err();
        assert_eq!(
            err,
            LowerError::ConflictingSpiceDefinition {
                kind: DeckSymbolKind::Model,
                name: "d_shared".to_owned(),
                parts: vec![d1, d2],
            }
        );
    }

    // (a2) Two differing embedded decks declaring the same top-level `.subckt` name are refused,
    //      while distinct `.subckt`s with identically named nested `.model`s inside them succeed.
    {
        let base_mos = catalog.resolve("omnia:mosfet-nmos-enh").unwrap();
        let place_custom_subckt =
            |doc: &mut Doc, source_id: &str, entry: &str, spice: &str, at: Pt, desig: &str| {
                let mut def = (*base_mos.embedded).clone();
                def.source_id = source_id.into();
                def.content_hash = None;
                def.sim = EmbeddedSimBinding::Subckt {
                    entry: entry.into(),
                    terminals: vec![0, 1, 2],
                    spice: spice.into(),
                    supply: None,
                };
                omnia_doc::part_def::validate(&def).unwrap();
                let sym = def.symbol;
                let lp = def.local_pins.clone();
                let lb = def.local_bounds;
                let ch = doc
                    .apply(Command::PlacePart {
                        part: Part {
                            symbol: sym,
                            at,
                            orient: Orient::IDENTITY,
                            designator: desig.into(),
                            value: "".into(),
                        },
                        local_pins: lp,
                        local_bounds: lb,
                        def: PlaceDef::Embed(Arc::new(def)),
                        params: Params::new(),
                    })
                    .unwrap();
                let [ItemId::Part(id)] = ch.added.as_slice() else {
                    panic!("expected one part");
                };
                *id
            };

        let mut clash_doc = Doc::new();
        let m1 = place_custom_subckt(
            &mut clash_doc,
            "custom:sub-v1",
            "SUB_X",
            ".subckt SUB_X d g s\nR1 d s 100\n.ends SUB_X\n",
            pt(0, 0),
            "M1",
        );
        let m2 = place_custom_subckt(
            &mut clash_doc,
            "custom:sub-v2",
            "sub_x",
            ".subckt sub_x d g s\nR1 d s 200\n.ends sub_x\n",
            pt(12, 0),
            "M2",
        );
        let c = Circuit::build(&clash_doc, &symbols);
        let b = c.bindings(&clash_doc).unwrap();
        assert_eq!(
            CircuitIr::lower(&clash_doc, &b, &Analysis::Op, &[]).unwrap_err(),
            LowerError::ConflictingSpiceDefinition {
                kind: DeckSymbolKind::Subckt,
                name: "sub_x".to_owned(),
                parts: vec![m1, m2],
            }
        );

        // Nested `.model LOCAL_D` inside two distinct top-level `.subckt` blocks must NOT clash.
        let mut nested_doc = Doc::new();
        place_custom_subckt(
            &mut nested_doc,
            "custom:sub-a",
            "SUB_A",
            ".subckt SUB_A d g s\n.model LOCAL_D D(IS=1e-12)\nD1 d s LOCAL_D\n.ends SUB_A\n",
            pt(0, 0),
            "M1",
        );
        place_custom_subckt(
            &mut nested_doc,
            "custom:sub-b",
            "SUB_B",
            ".subckt SUB_B d g s\n.model LOCAL_D D(IS=2e-12)\nD1 d s LOCAL_D\n.ends SUB_B\n",
            pt(12, 0),
            "M2",
        );
        let c_n = Circuit::build(&nested_doc, &symbols);
        let b_n = c_n.bindings(&nested_doc).unwrap();
        let (ir_n, _) = CircuitIr::lower(&nested_doc, &b_n, &Analysis::Op, &[]).unwrap();
        assert_eq!(ir_n.decks().len(), 2);
    }

    // (b) Identical embedded decks deduplicate cleanly into one deck.
    {
        let mut doc = Doc::new();
        let deck = ".model D_IDENTICAL D(IS=1e-9 N=1.5)\n";
        place_custom_diode(
            &mut doc,
            "custom:diode-a",
            "D_IDENTICAL",
            deck,
            pt(0, 0),
            "D1",
        );
        place_custom_diode(
            &mut doc,
            "custom:diode-b",
            "D_IDENTICAL",
            deck,
            pt(10, 0),
            "D2",
        );
        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let (ir, _) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap();
        assert_eq!(ir.decks().len(), 1);
    }

    // (c) Embedded `.model SW_MOD_1` colliding with a synthesized switch model name is refused.
    {
        let mut doc = Doc::new();
        let d1 = place_custom_diode(
            &mut doc,
            "custom:diode-sw-clash",
            "SW_MOD_1",
            ".model SW_MOD_1 D(IS=1e-12)\n",
            pt(0, 0),
            "D1",
        );

        let vcvs_def = catalog.resolve("omnia:vcvs").unwrap();
        let mut sw_def = (*vcvs_def.embedded).clone();
        sw_def.source_id = "custom:switch-clash".into();
        sw_def.content_hash = None;
        sw_def.primary_param = None;
        sw_def.params.clear();
        sw_def.sim = EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::Switch,
            terminals: vec![0, 1, 2, 3],
        };
        omnia_doc::part_def::validate(&sw_def).unwrap();
        let sym = sw_def.symbol;
        let lp = sw_def.local_pins.clone();
        let lb = sw_def.local_bounds;
        let ch = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: sym,
                    at: pt(16, 0),
                    orient: Orient::IDENTITY,
                    designator: "S1".into(),
                    value: "".into(),
                },
                local_pins: lp,
                local_bounds: lb,
                def: PlaceDef::Embed(Arc::new(sw_def)),
                params: Params::new(),
            })
            .unwrap();
        let [ItemId::Part(s1)] = ch.added.as_slice() else {
            panic!("expected one switch part");
        };

        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let err = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap_err();
        assert_eq!(
            err,
            LowerError::ConflictingSpiceDefinition {
                kind: DeckSymbolKind::Model,
                name: "SW_MOD_1".to_owned(),
                parts: vec![d1, *s1],
            }
        );
    }
}

/// Pass-1 review fix 3: invalid `SolverOptions` return typed `EmitError` instead of silently
/// substituting defaults, and `emit_netlist_with` refuses a DC analysis from a different circuit.
#[test]
fn emit_netlist_validates_solver_options_and_analysis_source() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();

    let mut doc = Doc::new();
    let v1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-dc",
        pt(0, 0),
        Orient::IDENTITY,
        "V1",
        Some("5"),
    );
    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let (ir_dc, _) = CircuitIr::lower(
        &doc,
        &bindings,
        &Analysis::Dc {
            source: v1,
            start: 0.0,
            stop: 5.0,
            step: 1.0,
        },
        &[],
    )
    .unwrap();

    for (bad_opt, expected_field) in [
        (
            SolverOptions {
                reltol: f64::NAN,
                ..SolverOptions::INTERACTIVE
            },
            "reltol",
        ),
        (
            SolverOptions {
                reltol: 0.0,
                ..SolverOptions::INTERACTIVE
            },
            "reltol",
        ),
        (
            SolverOptions {
                abstol: -1e-12,
                ..SolverOptions::INTERACTIVE
            },
            "abstol",
        ),
        (
            SolverOptions {
                vntol: f64::INFINITY,
                ..SolverOptions::INTERACTIVE
            },
            "vntol",
        ),
        (
            SolverOptions {
                itl1: 0,
                ..SolverOptions::INTERACTIVE
            },
            "itl1",
        ),
        (
            SolverOptions {
                temp_c: -300.0,
                ..SolverOptions::INTERACTIVE
            },
            "temp_c",
        ),
    ] {
        assert!(
            matches!(
                ir_dc.emit_netlist_with_options(&bad_opt),
                Err(EmitError::InvalidSolverOption { option, .. }) if option == expected_field
            ),
            "expected InvalidSolverOption({expected_field}) for {bad_opt:?}"
        );
    }

    // Passing a DC analysis lowered for `ir_dc` into a different circuit without `V1` is refused.
    let empty = Doc::new();
    let c_empty = Circuit::build(&empty, &symbols);
    let b_empty = c_empty.bindings(&empty).unwrap();
    let (ir_empty, _) = CircuitIr::lower(&empty, &b_empty, &Analysis::Op, &[]).unwrap();
    assert_eq!(
        emit_netlist_with(&ir_empty, ir_dc.analysis(), &SolverOptions::INTERACTIVE),
        Err(EmitError::AnalysisSourceMismatch {
            source_name: "V1".to_owned(),
        })
    );

    // N1: even a different circuit that ALSO has `V1` at `DeviceIdx(0)` is refused because the
    // lowered DC analysis is bound to `ir_dc`'s `(lineage, revision)` and `source_part`.
    let mut doc_other = Doc::new();
    let _v1_other = place_builtin(
        &mut doc_other,
        &catalog,
        "omnia:vsource-dc",
        pt(0, 0),
        Orient::IDENTITY,
        "V1",
        Some("12"),
    );
    let c_other = Circuit::build(&doc_other, &symbols);
    let b_other = c_other.bindings(&doc_other).unwrap();
    let (ir_other, _) = CircuitIr::lower(&doc_other, &b_other, &Analysis::Op, &[]).unwrap();
    assert_eq!(
        emit_netlist_with(&ir_other, ir_dc.analysis(), &SolverOptions::INTERACTIVE),
        Err(EmitError::AnalysisSourceMismatch {
            source_name: "V1".to_owned(),
        })
    );
}

/// Pass-2 review fix (`B1`): embedded decks cannot inject top-level devices, top-level `.param`,
/// or global-effect SPICE directives at any depth (`.end`, `.options`, `.temp`, analysis cards,
/// `.ic`, `.nodeset`, `.global`).
#[test]
fn embedded_deck_disallowed_cards_and_global_directives_refused() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();
    let base_diode = catalog.resolve("omnia:diode-signal").unwrap();
    let base_mos = catalog.resolve("omnia:mosfet-nmos-enh").unwrap();

    let assert_model_deck_refused = |label: &str, spice: &str, expected_card: &str| {
        let mut def = (*base_diode.embedded).clone();
        def.source_id = format!("custom:bad-model-{label}").into();
        def.content_hash = None;
        def.sim = EmbeddedSimBinding::Model {
            spice_prefix: 'D',
            entry: "D_TEST".into(),
            terminals: vec![0, 1],
            spice: spice.into(),
            supply: None,
        };
        omnia_doc::part_def::validate(&def).unwrap();
        let mut doc = Doc::new();
        let sym = def.symbol;
        let lp = def.local_pins.clone();
        let lb = def.local_bounds;
        let ch = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: sym,
                    at: pt(0, 0),
                    orient: Orient::IDENTITY,
                    designator: "D1".into(),
                    value: "".into(),
                },
                local_pins: lp,
                local_bounds: lb,
                def: PlaceDef::Embed(Arc::new(def)),
                params: Params::new(),
            })
            .unwrap();
        let [ItemId::Part(d1)] = ch.added.as_slice() else {
            panic!("expected one part");
        };
        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let err = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap_err();
        assert_eq!(
            err,
            LowerError::DisallowedDeckCard {
                card: expected_card.to_owned(),
                parts: vec![*d1],
            },
            "model case `{label}`"
        );
    };

    let assert_subckt_deck_refused = |label: &str, spice: &str, expected_card: &str| {
        let mut def = (*base_mos.embedded).clone();
        def.source_id = format!("custom:bad-subckt-{label}").into();
        def.content_hash = None;
        def.sim = EmbeddedSimBinding::Subckt {
            entry: "SUB_TEST".into(),
            terminals: vec![0, 1, 2],
            spice: spice.into(),
            supply: None,
        };
        omnia_doc::part_def::validate(&def).unwrap();
        let mut doc = Doc::new();
        let sym = def.symbol;
        let lp = def.local_pins.clone();
        let lb = def.local_bounds;
        let ch = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: sym,
                    at: pt(0, 0),
                    orient: Orient::IDENTITY,
                    designator: "M1".into(),
                    value: "".into(),
                },
                local_pins: lp,
                local_bounds: lb,
                def: PlaceDef::Embed(Arc::new(def)),
                params: Params::new(),
            })
            .unwrap();
        let [ItemId::Part(m1)] = ch.added.as_slice() else {
            panic!("expected one part");
        };
        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let err = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap_err();
        assert_eq!(
            err,
            LowerError::DisallowedDeckCard {
                card: expected_card.to_owned(),
                parts: vec![*m1],
            },
            "subckt case `{label}`"
        );
    };

    // Top-level injections on a `.model` deck:
    assert_model_deck_refused("end", ".model D_TEST D(IS=1e-12)\n.end\n", ".end");
    assert_model_deck_refused(
        "options",
        ".model D_TEST D(IS=1e-12)\n.options reltol=0.5\n",
        ".options",
    );
    assert_model_deck_refused("temp", ".model D_TEST D(IS=1e-12)\n.temp 150\n", ".temp");
    assert_model_deck_refused(
        "stray_device",
        ".model D_TEST D(IS=1e-12)\nR1 0 1 1\n",
        "R1",
    );
    assert_model_deck_refused("tran", ".model D_TEST D(IS=1e-12)\n.tran 1 2\n", ".tran");
    assert_model_deck_refused(
        "top_param",
        ".param G=1\n.model D_TEST D(IS=1e-12)\n",
        ".param",
    );

    // Global-effect directive injections INSIDE `.subckt ... .ends`:
    assert_subckt_deck_refused(
        "sub_end",
        ".subckt SUB_TEST d g s\nR1 d s 100\n.end\n.ends SUB_TEST\n",
        ".end",
    );
    assert_subckt_deck_refused(
        "sub_options",
        ".subckt SUB_TEST d g s\n.options reltol=0.5\nR1 d s 100\n.ends SUB_TEST\n",
        ".options",
    );
    assert_subckt_deck_refused(
        "sub_temp",
        ".subckt SUB_TEST d g s\n.temp 150\nR1 d s 100\n.ends SUB_TEST\n",
        ".temp",
    );
    assert_subckt_deck_refused(
        "sub_tran",
        ".subckt SUB_TEST d g s\n.tran 1 2\nR1 d s 100\n.ends SUB_TEST\n",
        ".tran",
    );
    assert_subckt_deck_refused(
        "sub_ic",
        ".subckt SUB_TEST d g s\n.ic V(d)=5\nR1 d s 100\n.ends SUB_TEST\n",
        ".ic",
    );
    assert_subckt_deck_refused(
        "sub_nodeset",
        ".subckt SUB_TEST d g s\n.nodeset V(d)=1\nR1 d s 100\n.ends SUB_TEST\n",
        ".nodeset",
    );
    assert_subckt_deck_refused(
        "sub_global",
        ".subckt SUB_TEST d g s\n.global VCC\nR1 d s 100\n.ends SUB_TEST\n",
        ".global",
    );
    // Pass-3 review fix (`B1-a`): vertical-tab whitespace, prefix-matched directive variants,
    // `.pss`, and output cards inside `.subckt` are all refused by the subckt dot-card allow-list.
    assert_subckt_deck_refused(
        "sub_temp_vtab",
        ".subckt SUB_TEST d g s\n.temp\x0b150\nR1 d s 100\n.ends SUB_TEST\n",
        ".temp",
    );
    assert_subckt_deck_refused(
        "sub_temp_prefix",
        ".subckt SUB_TEST d g s\n.tempX 150\nR1 d s 100\n.ends SUB_TEST\n",
        ".tempX",
    );
    assert_subckt_deck_refused(
        "sub_meas_prefix",
        ".subckt SUB_TEST d g s\n.measX tran vavg AVG v(d)\nR1 d s 100\n.ends SUB_TEST\n",
        ".measX",
    );
    assert_subckt_deck_refused(
        "sub_save",
        ".subckt SUB_TEST d g s\n.save v(d)\nR1 d s 100\n.ends SUB_TEST\n",
        ".save",
    );
    assert_subckt_deck_refused(
        "sub_print",
        ".subckt SUB_TEST d g s\n.print dc v(d)\nR1 d s 100\n.ends SUB_TEST\n",
        ".print",
    );
    assert_subckt_deck_refused(
        "sub_pss",
        ".subckt SUB_TEST d g s\n.pss 1k 1n 100 10\nR1 d s 100\n.ends SUB_TEST\n",
        ".pss",
    );
    assert_subckt_deck_refused(
        "sub_temp_comma",
        ".subckt SUB_TEST d g s\n.temp,150\nR1 d s 100\n.ends SUB_TEST\n",
        ".temp",
    );
    // Pass-4 review fixes (`B1-b`, `N1`): delimiter-leading lines and empty-name `.model`/`.subckt`
    // cards fail closed, and `.model(X` / `.model,X` / `.subckt,X` still extract `X` for clash detection.
    assert_model_deck_refused(
        "leading_paren_line",
        ".model D_TEST D(IS=1e-12)\n(stray)\n",
        "(stray)",
    );
    assert_model_deck_refused(
        "empty_model_name",
        ".model D_TEST D(IS=1e-12)\n.model()\n",
        ".model()",
    );
    assert_subckt_deck_refused(
        "empty_subckt_name",
        ".subckt SUB_TEST d g s\n.subckt()\n.ends SUB_TEST\n",
        ".subckt()",
    );

    // Clash regression for `.model(X`, `.model,X`, and `.subckt,X` across two distinct decks:
    for (label, spice_a, spice_b, expected_kind, expected_name) in [
        (
            "model_paren",
            ".model D_CLASH D(IS=1e-12)\n",
            ".model D_TEST D(IS=1e-12)\n.model(D_CLASH D(IS=2e-12))\n",
            DeckSymbolKind::Model,
            "D_CLASH",
        ),
        (
            "model_comma",
            ".model D_CLASH D(IS=1e-12)\n",
            ".model D_TEST D(IS=1e-12)\n.model,D_CLASH D(IS=2e-12)\n",
            DeckSymbolKind::Model,
            "D_CLASH",
        ),
        (
            "subckt_comma",
            ".subckt SUB_CLASH a b\nR1 a b 10\n.ends SUB_CLASH\n",
            ".model D_TEST D(IS=1e-12)\n.subckt,SUB_CLASH a b\nR1 a b 20\n.ends,SUB_CLASH\n",
            DeckSymbolKind::Subckt,
            "SUB_CLASH",
        ),
    ] {
        let mut def_a = (*base_diode.embedded).clone();
        def_a.source_id = format!("custom:clash-a-{label}").into();
        def_a.content_hash = None;
        def_a.sim = if expected_kind == DeckSymbolKind::Subckt {
            EmbeddedSimBinding::Subckt {
                entry: "SUB_CLASH".into(),
                terminals: vec![0, 1],
                spice: spice_a.into(),
                supply: None,
            }
        } else {
            EmbeddedSimBinding::Model {
                spice_prefix: 'D',
                entry: "D_CLASH".into(),
                terminals: vec![0, 1],
                spice: spice_a.into(),
                supply: None,
            }
        };
        omnia_doc::part_def::validate(&def_a).unwrap();

        let mut def_b = (*base_diode.embedded).clone();
        def_b.source_id = format!("custom:clash-b-{label}").into();
        def_b.content_hash = None;
        def_b.sim = EmbeddedSimBinding::Model {
            spice_prefix: 'D',
            entry: "D_TEST".into(),
            terminals: vec![0, 1],
            spice: spice_b.into(),
            supply: None,
        };
        omnia_doc::part_def::validate(&def_b).unwrap();

        let mut doc = Doc::new();
        let sym = def_a.symbol;
        let lp = def_a.local_pins.clone();
        let lb = def_a.local_bounds;
        let ch1 = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: sym,
                    at: pt(0, 0),
                    orient: Orient::IDENTITY,
                    designator: "D1".into(),
                    value: "".into(),
                },
                local_pins: lp.clone(),
                local_bounds: lb,
                def: PlaceDef::Embed(Arc::new(def_a)),
                params: Params::new(),
            })
            .unwrap();
        let ch2 = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: sym,
                    at: pt(4, 0),
                    orient: Orient::IDENTITY,
                    designator: "D2".into(),
                    value: "".into(),
                },
                local_pins: lp,
                local_bounds: lb,
                def: PlaceDef::Embed(Arc::new(def_b)),
                params: Params::new(),
            })
            .unwrap();
        let [ItemId::Part(p1)] = ch1.added.as_slice() else {
            panic!()
        };
        let [ItemId::Part(p2)] = ch2.added.as_slice() else {
            panic!()
        };
        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let err = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap_err();
        let expected_parts = if expected_kind == DeckSymbolKind::Subckt {
            // Deck `.model D_TEST...` sorts lexicographically before `.subckt SUB_CLASH...`.
            vec![*p2, *p1]
        } else {
            vec![*p1, *p2]
        };
        assert_eq!(
            err,
            LowerError::ConflictingSpiceDefinition {
                kind: expected_kind,
                name: expected_name.to_owned(),
                parts: expected_parts,
            },
            "clash case `{label}`"
        );
    }

    // Positive check: `.param` and `.func` inside `.subckt ... .ends` remain permitted.
    {
        let mut def = (*base_mos.embedded).clone();
        def.source_id = "custom:ok-subckt-param-func".into();
        def.content_hash = None;
        def.sim = EmbeddedSimBinding::Subckt {
            entry: "SUB_OK".into(),
            terminals: vec![0, 1, 2],
            spice: ".subckt SUB_OK d g s\n.param rval=100\n.func dbl(x)={2*x}\nR1 d s {dbl(rval)}\n.ends SUB_OK\n".into(),
            supply: None,
        };
        omnia_doc::part_def::validate(&def).unwrap();
        let mut doc = Doc::new();
        let sym = def.symbol;
        let lp = def.local_pins.clone();
        let lb = def.local_bounds;
        doc.apply(Command::PlacePart {
            part: Part {
                symbol: sym,
                at: pt(0, 0),
                orient: Orient::IDENTITY,
                designator: "M1".into(),
                value: "".into(),
            },
            local_pins: lp,
            local_bounds: lb,
            def: PlaceDef::Embed(Arc::new(def)),
            params: Params::new(),
        })
        .unwrap();
        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[])
            .expect("subckt with local .param and .func must lower");
    }
}

/// Confirms every single built-in library model and subcircuit part under `library/` passes
/// embedded-deck screening and lowers cleanly into a valid SPICE netlist.
#[test]
fn all_builtin_library_models_pass_deck_screening_and_lower() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();

    for source_id in [
        "omnia:diode-signal",
        "omnia:bjt-npn-gp",
        "omnia:bjt-pnp-gp",
        "omnia:mosfet-nmos-enh",
        "omnia:mosfet-pmos-enh",
        "omnia:opamp-generic",
        "omnia:opamp-gp",
        "omnia:opamp-jfet",
    ] {
        let mut doc = Doc::new();
        let part = place_builtin(
            &mut doc,
            &catalog,
            source_id,
            pt(0, 0),
            Orient::IDENTITY,
            "U1",
            None,
        );
        let def = doc
            .part_def(doc.part_def_id(part).unwrap())
            .unwrap()
            .clone();
        if let Some(supply) = def.sim.supply() {
            let pins = doc.pins(part).unwrap().to_vec();
            let pos_pt = pins[usize::from(supply.pos)];
            let neg_pt = pins[usize::from(supply.neg)];
            let r_pos = place_builtin(
                &mut doc,
                &catalog,
                "omnia:rail-pos-12v",
                pt(0, -12),
                Orient::IDENTITY,
                "",
                None,
            );
            let r_neg = place_builtin(
                &mut doc,
                &catalog,
                "omnia:rail-neg-12v",
                pt(0, 12),
                Orient::IDENTITY,
                "",
                None,
            );
            let rp = doc.pins(r_pos).unwrap()[0];
            let rn = doc.pins(r_neg).unwrap()[0];
            wire_manhattan(&mut doc, pos_pt, rp);
            wire_manhattan(&mut doc, neg_pt, rn);
        }
        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let (ir, _) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[])
            .unwrap_or_else(|e| panic!("built-in part {source_id} failed lowering: {e}"));
        assert!(
            !ir.decks().is_empty(),
            "built-in model/subckt {source_id} must emit its embedded deck"
        );
        let netlist = ir.emit_netlist();
        assert!(
            netlist.ends_with("\n.op\n.end\n"),
            "{source_id}:\n{netlist}"
        );
    }
}

#[test]
fn sd10_sq5_scope_input_load_can_be_opened() {
    let mut doc = Doc::new();
    let catalog = Catalog::builtin();
    let scope = place_builtin(
        &mut doc,
        &catalog,
        "omnia:oscilloscope",
        Pt::ZERO,
        Orient::IDENTITY,
        "XSC1",
        None,
    );
    let pin = doc.pins(scope).unwrap()[0];
    let ground = doc.pins(scope).unwrap()[1];
    add_label(&mut doc, ground, "0");
    let resistor = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(12, 0),
        Orient::IDENTITY,
        "R1",
        Some("1k"),
    );
    let terminals = [
        doc.pins(resistor).unwrap()[0],
        doc.pins(resistor).unwrap()[1],
    ];
    wire_manhattan(&mut doc, pin, terminals[0]);
    add_label(&mut doc, terminals[1], "0");

    let lower = |doc: &Doc| {
        let symbols = SymbolLibrary::builtin();
        let circuit = Circuit::build(doc, &symbols);
        let bindings = circuit.bindings(doc).unwrap();
        let (ir, map) = CircuitIr::lower(doc, &bindings, &Analysis::Op, &[]).unwrap();
        (ir, map)
    };
    let (ir, map) = lower(&doc);
    assert_eq!(map.devices_of_part(scope).len(), 1);
    assert!(ir.devices().iter().any(|device| {
        matches!(device.kind, DeviceKind::Resistor { resistance, neg: NodeId::GROUND, .. }
            if resistance.get() == 10_000_000.0)
    }));

    doc.apply(Command::SetParam {
        part: scope,
        name: "ideal_open".into(),
        value: Some(ParamValue::Bool(true)),
    })
    .unwrap();
    let (_, map) = lower(&doc);
    assert!(map.devices_of_part(scope).is_empty());
}

#[test]
fn s5_1_xmm_current_lowering_erc_and_branch_probe() {
    use omnia_sim::{
        DeviceOrigin, ErcCode, LowerOptions, MultimeterFunction, ResolvedProbeTarget,
        run_erc_with_options, validate_probes_with_options,
    };

    let catalog = Catalog::builtin();
    let symbols = SymbolLibrary::builtin();

    // 1. Series ammeter: V1 (5 V) -> XMM1 (+ to -) -> R1 (1 kΩ) -> GND.
    let build_series = |reverse_insertion: bool| {
        let mut doc = Doc::new();
        let place_gnd = |doc: &mut Doc| {
            let g = place_builtin(
                doc,
                &catalog,
                "omnia:ground",
                pt(0, 12),
                Orient::IDENTITY,
                "",
                None,
            );
            let g_pin = doc.pins(g).unwrap()[0];
            add_label(doc, g_pin, "0");
        };
        let place_v1 = |doc: &mut Doc| {
            let v1 = place_builtin(
                doc,
                &catalog,
                "omnia:vsource-dc",
                pt(0, 0),
                Orient::IDENTITY,
                "V1",
                Some("5"),
            );
            let pins = doc.pins(v1).unwrap().to_vec();
            add_label(doc, pins[0], "VIN");
            add_label(doc, pins[1], "0");
            v1
        };
        let place_xmm = |doc: &mut Doc| {
            let xmm = place_builtin(
                doc,
                &catalog,
                "omnia:multimeter",
                pt(12, 0),
                Orient::IDENTITY,
                "XMM1",
                None,
            );
            let pins = doc.pins(xmm).unwrap().to_vec();
            add_label(doc, pins[0], "VIN");
            add_label(doc, pins[1], "LOAD");
            xmm
        };
        let place_r1 = |doc: &mut Doc| {
            let r1 = place_builtin(
                doc,
                &catalog,
                "omnia:resistor",
                pt(24, 0),
                Orient::IDENTITY,
                "R1",
                Some("1k"),
            );
            let pins = doc.pins(r1).unwrap().to_vec();
            add_label(doc, pins[0], "LOAD");
            add_label(doc, pins[1], "0");
            r1
        };

        let xmm = if reverse_insertion {
            place_r1(&mut doc);
            let xmm = place_xmm(&mut doc);
            place_v1(&mut doc);
            place_gnd(&mut doc);
            xmm
        } else {
            place_gnd(&mut doc);
            place_v1(&mut doc);
            let xmm = place_xmm(&mut doc);
            place_r1(&mut doc);
            xmm
        };
        (doc, xmm)
    };

    let (doc_a, xmm_a) = build_series(false);
    let circuit_a = Circuit::build(&doc_a, &symbols);
    let bindings_a = circuit_a.bindings(&doc_a).unwrap();

    // Default Voltage function refuses BranchCurrent on XMM1.
    let probe_a = [ProbeSpec::branch_current("I(XMM1)", xmm_a)];
    let voltage_probe_diags =
        validate_probes_with_options(&doc_a, &bindings_a, &probe_a, &LowerOptions::default())
            .unwrap();
    assert!(
        voltage_probe_diags
            .iter()
            .any(|d| d.code == ErcCode::Erc005),
        "Voltage-mode XMM1 must not accept BranchCurrent probe: {voltage_probe_diags:?}"
    );

    // Current function passes ERC, accepts BranchCurrent, lowers to V = 0 CurrentSense, and obeys SINV2.
    let mut opts_a = LowerOptions::default();
    opts_a
        .multimeter_functions
        .insert(xmm_a, MultimeterFunction::Current);
    let erc_diags = run_erc_with_options(&doc_a, &bindings_a, &opts_a).unwrap();
    assert!(
        erc_diags.is_empty(),
        "expected clean ERC, got {erc_diags:?}"
    );
    let cur_probe_diags =
        validate_probes_with_options(&doc_a, &bindings_a, &probe_a, &opts_a).unwrap();
    assert!(
        cur_probe_diags.is_empty(),
        "Current-mode XMM1 must accept BranchCurrent probe: {cur_probe_diags:?}"
    );

    let (ir_a, map_a) =
        CircuitIr::lower_with_options(&doc_a, &bindings_a, &Analysis::Op, &probe_a, &opts_a)
            .unwrap();
    let xmm_devs = map_a.devices_of_part(xmm_a);
    assert_eq!(xmm_devs.len(), 1);
    let dev = ir_a.device(xmm_devs[0]).unwrap();
    assert_eq!(dev.origin, DeviceOrigin::CurrentSense);
    assert_eq!(dev.spice_name, "V__sense_XMM1");
    assert!(matches!(
        &ir_a.probes()[0].target,
        ResolvedProbeTarget::BranchCurrent { spice_name, .. } if spice_name == "V__sense_XMM1"
    ));
    let netlist_a = emit_netlist(&ir_a, &SolverOptions::INTERACTIVE).unwrap();

    let (doc_b, xmm_b) = build_series(true);
    let circuit_b = Circuit::build(&doc_b, &symbols);
    let bindings_b = circuit_b.bindings(&doc_b).unwrap();
    let mut opts_b = LowerOptions::default();
    opts_b
        .multimeter_functions
        .insert(xmm_b, MultimeterFunction::Current);
    let probe_b = [ProbeSpec::branch_current("I(XMM1)", xmm_b)];
    let (ir_b, _) =
        CircuitIr::lower_with_options(&doc_b, &bindings_b, &Analysis::Op, &probe_b, &opts_b)
            .unwrap();
    assert_eq!(
        netlist_a,
        emit_netlist(&ir_b, &SolverOptions::INTERACTIVE).unwrap(),
        "SINV2: ammeter lowering must be insertion-order independent"
    );

    // 2. ERC004 catches XMM1 ammeter wired directly across ideal V1.
    let mut doc_loop = Doc::new();
    let g = place_builtin(
        &mut doc_loop,
        &catalog,
        "omnia:ground",
        pt(0, 12),
        Orient::IDENTITY,
        "",
        None,
    );
    let g_pin = doc_loop.pins(g).unwrap()[0];
    add_label(&mut doc_loop, g_pin, "0");
    let v1 = place_builtin(
        &mut doc_loop,
        &catalog,
        "omnia:vsource-dc",
        pt(0, 0),
        Orient::IDENTITY,
        "V1",
        Some("5"),
    );
    let v1_pins = doc_loop.pins(v1).unwrap().to_vec();
    add_label(&mut doc_loop, v1_pins[0], "VIN");
    add_label(&mut doc_loop, v1_pins[1], "0");
    let xmm_loop = place_builtin(
        &mut doc_loop,
        &catalog,
        "omnia:multimeter",
        pt(12, 0),
        Orient::IDENTITY,
        "XMM1",
        None,
    );
    let xmm_pins = doc_loop.pins(xmm_loop).unwrap().to_vec();
    add_label(&mut doc_loop, xmm_pins[0], "VIN");
    add_label(&mut doc_loop, xmm_pins[1], "0");

    let mut opts_loop = LowerOptions::default();
    opts_loop
        .multimeter_functions
        .insert(xmm_loop, MultimeterFunction::Current);
    let c_loop = Circuit::build(&doc_loop, &symbols);
    let b_loop = c_loop.bindings(&doc_loop).unwrap();
    let loop_diags = run_erc_with_options(&doc_loop, &b_loop, &opts_loop).unwrap();
    assert!(
        loop_diags
            .iter()
            .any(|d| d.code == ErcCode::Erc004 && d.message.contains("\"XMM1\" (ammeter)")),
        "expected ERC004 voltage-source loop for ammeter across V1, got {loop_diags:?}"
    );

    // 3. ERC004 catches XMM1 ammeter shorted to the same node.
    let mut doc_short = Doc::new();
    let g = place_builtin(
        &mut doc_short,
        &catalog,
        "omnia:ground",
        pt(0, 12),
        Orient::IDENTITY,
        "",
        None,
    );
    let g_pin = doc_short.pins(g).unwrap()[0];
    add_label(&mut doc_short, g_pin, "0");
    let xmm_short = place_builtin(
        &mut doc_short,
        &catalog,
        "omnia:multimeter",
        pt(12, 0),
        Orient::IDENTITY,
        "XMM1",
        None,
    );
    let s_pins = doc_short.pins(xmm_short).unwrap().to_vec();
    add_label(&mut doc_short, s_pins[0], "0");
    add_label(&mut doc_short, s_pins[1], "0");
    let mut opts_short = LowerOptions::default();
    opts_short
        .multimeter_functions
        .insert(xmm_short, MultimeterFunction::Current);
    let c_short = Circuit::build(&doc_short, &symbols);
    let b_short = c_short.bindings(&doc_short).unwrap();
    let short_diags = run_erc_with_options(&doc_short, &b_short, &opts_short).unwrap();
    assert!(
        short_diags
            .iter()
            .any(|d| d.code == ErcCode::Erc004 && d.message.contains("shorted to the same node")),
        "expected ERC004 self-short for ammeter on one node, got {short_diags:?}"
    );
}

#[test]
fn s5_1_xmm_resistance_lowering_erc_and_conversion() {
    use omnia_sim::{
        ErcCode, LowerOptions, MultimeterFunction, OHMMETER_BLEED_OHM, OHMMETER_TEST_CURRENT_A,
        ohmmeter_resistance_from_voltage, run_erc_with_options,
    };

    let catalog = Catalog::builtin();
    let symbols = SymbolLibrary::builtin();

    let mut doc = Doc::new();
    let g = place_builtin(
        &mut doc,
        &catalog,
        "omnia:ground",
        pt(0, 24),
        Orient::IDENTITY,
        "",
        None,
    );
    let g_pin = doc.pins(g).unwrap()[0];
    add_label(&mut doc, g_pin, "0");
    let v1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-dc",
        pt(0, 0),
        Orient::IDENTITY,
        "V1",
        Some("5"),
    );
    let v1_pins = doc.pins(v1).unwrap().to_vec();
    add_label(&mut doc, v1_pins[0], "VIN");
    add_label(&mut doc, v1_pins[1], "0");
    let r1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(12, 0),
        Orient::IDENTITY,
        "R1",
        Some("10k"),
    );
    let r1_pins = doc.pins(r1).unwrap().to_vec();
    add_label(&mut doc, r1_pins[0], "VIN");
    add_label(&mut doc, r1_pins[1], "A");
    let r2 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(24, 0),
        Orient::IDENTITY,
        "R2",
        Some("20k"),
    );
    let r2_pins = doc.pins(r2).unwrap().to_vec();
    add_label(&mut doc, r2_pins[0], "A");
    add_label(&mut doc, r2_pins[1], "B");
    let r3 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(36, 0),
        Orient::IDENTITY,
        "R3",
        Some("10k"),
    );
    let r3_pins = doc.pins(r3).unwrap().to_vec();
    add_label(&mut doc, r3_pins[0], "B");
    add_label(&mut doc, r3_pins[1], "0");
    let xmm = place_builtin(
        &mut doc,
        &catalog,
        "omnia:multimeter",
        pt(24, 12),
        Orient::IDENTITY,
        "XMM1",
        None,
    );
    let xmm_pins = doc.pins(xmm).unwrap().to_vec();
    add_label(&mut doc, xmm_pins[0], "A");
    add_label(&mut doc, xmm_pins[1], "B");

    let mut opts = LowerOptions::default();
    opts.multimeter_functions
        .insert(xmm, MultimeterFunction::Resistance);

    // Energized V1 = 5 V must be rejected by ERC005.
    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let diags = run_erc_with_options(&doc, &bindings, &opts).unwrap();
    assert!(
        diags.iter().any(|d| d.code == ErcCode::Erc005
            && d.parts == vec![xmm]
            && d.message.contains("V1")
            && d.message.contains("cannot measure resistance")),
        "expected ERC005 blocking energized resistance run, got {diags:?}"
    );

    // Setting V1 = 0 V de-energizes the circuit: ERC passes and ohmmeter lowers cleanly.
    doc.apply(Command::SetParam {
        part: v1,
        name: "dc".into(),
        value: Some(ParamValue::Real {
            raw: "0".into(),
            value: FiniteF64::new(0.0).unwrap(),
        }),
    })
    .unwrap();
    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let diags = run_erc_with_options(&doc, &bindings, &opts).unwrap();
    assert!(
        diags.is_empty(),
        "expected clean ERC when V1=0, got {diags:?}"
    );

    let (ir, map) =
        CircuitIr::lower_with_options(&doc, &bindings, &Analysis::Op, &[], &opts).unwrap();
    // ISource + parallel bleed + non-ground reference bleed = 3 devices.
    assert_eq!(map.devices_of_part(xmm).len(), 3);
    assert!(
        ir.devices()
            .iter()
            .any(|d| matches!(d.kind, DeviceKind::ISource { .. }))
    );

    // Verify conversion math across short, finite resistor, and open circuit (GMIN = 1e-12 S).
    assert_eq!(ohmmeter_resistance_from_voltage(0.0), Some(0.0));
    let r_eq = 20_000.0;
    let v_20k = OHMMETER_TEST_CURRENT_A * (r_eq * OHMMETER_BLEED_OHM) / (r_eq + OHMMETER_BLEED_OHM);
    let measured = ohmmeter_resistance_from_voltage(v_20k).unwrap();
    assert!(
        (measured - r_eq).abs() < 1e-6,
        "expected 20000 Ω, got {measured}"
    );
    let r_gmin = 1e12;
    let v_open =
        OHMMETER_TEST_CURRENT_A * (r_gmin * OHMMETER_BLEED_OHM) / (r_gmin + OHMMETER_BLEED_OHM);
    assert_eq!(
        ohmmeter_resistance_from_voltage(v_open),
        Some(f64::INFINITY)
    );
    assert_eq!(ohmmeter_resistance_from_voltage(f64::NAN), None);
}

#[test]
fn s5_2_pin_current_and_diff_net_id_lowering_dedup_and_sinv2_sinv12() {
    use omnia_doc::NetId;
    use omnia_sim::{DeviceIdx, DeviceOrigin, run_erc, validate_probes};

    let catalog = Catalog::builtin();
    let symbols = SymbolLibrary::builtin();

    // Build Item 9 loop (V1 = 6 V -> R1 = 390 -> R2 = 560 -> R3 = 1.2k -> GND) on unlabeled nets
    // (only GND has label "0"), plus an NPN BJT Q1 tap to exercise multi-pin components.
    let build_loop = |reverse_order: bool| {
        let mut doc = Doc::new();
        let make_gnd = |doc: &mut Doc| {
            let g = place_builtin(
                doc,
                &catalog,
                "omnia:ground",
                pt(80, 60),
                Orient::IDENTITY,
                "",
                None,
            );
            let gp = doc.pins(g).unwrap()[0];
            add_label(doc, gp, "0");
            g
        };
        let make_v1 = |doc: &mut Doc| {
            place_builtin(
                doc,
                &catalog,
                "omnia:vsource-dc",
                pt(0, 20),
                Orient::IDENTITY,
                "V1",
                Some("6"),
            )
        };
        let make_r1 = |doc: &mut Doc| {
            place_builtin(
                doc,
                &catalog,
                "omnia:resistor",
                pt(20, 0),
                Orient::IDENTITY,
                "R1",
                Some("390"),
            )
        };
        let make_r2 = |doc: &mut Doc| {
            place_builtin(
                doc,
                &catalog,
                "omnia:resistor",
                pt(40, 0),
                Orient::IDENTITY,
                "R2",
                Some("560"),
            )
        };
        let make_r3 = |doc: &mut Doc| {
            place_builtin(
                doc,
                &catalog,
                "omnia:resistor",
                pt(60, 0),
                Orient::IDENTITY,
                "R3",
                Some("1.2k"),
            )
        };
        let make_q1 = |doc: &mut Doc| {
            place_builtin(
                doc,
                &catalog,
                "omnia:bjt-npn-gp",
                pt(40, 40),
                Orient::IDENTITY,
                "Q1",
                None,
            )
        };
        let make_rb = |doc: &mut Doc| {
            place_builtin(
                doc,
                &catalog,
                "omnia:resistor",
                pt(20, 40),
                Orient::IDENTITY,
                "RB",
                Some("100k"),
            )
        };

        let (g, v1, r1, r2, r3, q1, rb) = if reverse_order {
            let rb = make_rb(&mut doc);
            let q1 = make_q1(&mut doc);
            let r3 = make_r3(&mut doc);
            let r2 = make_r2(&mut doc);
            let r1 = make_r1(&mut doc);
            let v1 = make_v1(&mut doc);
            let g = make_gnd(&mut doc);
            (g, v1, r1, r2, r3, q1, rb)
        } else {
            let g = make_gnd(&mut doc);
            let v1 = make_v1(&mut doc);
            let r1 = make_r1(&mut doc);
            let r2 = make_r2(&mut doc);
            let r3 = make_r3(&mut doc);
            let q1 = make_q1(&mut doc);
            let rb = make_rb(&mut doc);
            (g, v1, r1, r2, r3, q1, rb)
        };

        let _gp = doc.pins(g).unwrap()[0];
        let v1p = doc.pins(v1).unwrap().to_vec();
        let r1p = doc.pins(r1).unwrap().to_vec();
        let r2p = doc.pins(r2).unwrap().to_vec();
        let r3p = doc.pins(r3).unwrap().to_vec();
        let q1p = doc.pins(q1).unwrap().to_vec();
        let rbp = doc.pins(rb).unwrap().to_vec();

        add_label(&mut doc, v1p[1], "0");
        add_label(&mut doc, r3p[1], "0");
        add_label(&mut doc, q1p[2], "0");
        let wires = [
            (v1p[0], r1p[0]),
            (r1p[1], r2p[0]),
            (r2p[1], r3p[0]),
            (r1p[0], rbp[0]),
            (rbp[1], q1p[1]),
            (q1p[0], r2p[1]),
        ];
        if reverse_order {
            for &(a, b) in wires.iter().rev() {
                wire_manhattan(&mut doc, a, b);
            }
        } else {
            for &(a, b) in &wires {
                wire_manhattan(&mut doc, a, b);
            }
        }
        (doc, v1, r1, r2, r3, q1)
    };

    let (doc_a, v1_a, r1_a, r2_a, _r3_a, q1_a) = build_loop(false);
    let rev_before = doc_a.revision();
    let circuit_a = Circuit::build(&doc_a, &symbols);
    let bindings_a = circuit_a.bindings(&doc_a).unwrap();

    // Unlabeled nets between R1-R2 and R2-R3.
    let net_n1 = bindings_a.net_of_pin(r1_a, 1).unwrap().net;
    let net_n2 = bindings_a.net_of_pin(r2_a, 1).unwrap().net;
    let net_v1_pos = bindings_a.net_of_pin(v1_a, 0).unwrap().net;

    let probes_a = [
        ProbeSpec::pin_current("i_r1_fwd", r1_a, 0, false),
        // Duplicate pin target with opposite direction must reuse the same V__probe_R1_p0 source.
        ProbeSpec::pin_current("i_r1_rev", r1_a, 0, true),
        ProbeSpec::pin_current("i_v1_p0", v1_a, 0, false),
        ProbeSpec::branch_current("i_v1_branch", v1_a),
        ProbeSpec::pin_current("i_q1_c", q1_a, 0, false),
        ProbeSpec::pin_current("i_q1_e", q1_a, 2, false),
        ProbeSpec::diff_net_id_voltage("v_r2_diff", Some(net_n1), Some(net_n2)),
        ProbeSpec::diff_net_id_voltage("v_top_gnd", Some(net_v1_pos), None),
    ];

    // ERC and probe validation pass with zero diagnostics (no false ERC004 loops).
    let erc_diags = run_erc(&doc_a, &bindings_a).unwrap();
    assert!(
        erc_diags.is_empty(),
        "expected clean ERC, got {erc_diags:?}"
    );
    let probe_diags = validate_probes(&doc_a, &bindings_a, &probes_a).unwrap();
    assert!(
        probe_diags.is_empty(),
        "expected clean probe validation, got {probe_diags:?}"
    );

    let (ir_a, map_a) = CircuitIr::lower(&doc_a, &bindings_a, &Analysis::Op, &probes_a).unwrap();
    assert_eq!(doc_a.revision(), rev_before, "SINV3: Doc must not mutate");

    // 4 distinct (part, pin) probes => 4 V__probe_* sense sources (not 5!).
    let probe_sense_count = ir_a
        .devices()
        .iter()
        .filter(|d| d.origin == DeviceOrigin::ProbeCurrentSense)
        .count();
    assert_eq!(probe_sense_count, 4);

    // Verify shared sense device on (r1_a, 0) with opposite `negated` flags.
    let (dev_fwd, name_fwd, neg_fwd) = match &ir_a.probes()[0].target {
        ResolvedProbeTarget::BranchCurrent {
            device,
            spice_name,
            negated,
        } => (*device, spice_name.as_str(), *negated),
        other => panic!("expected BranchCurrent, got {other:?}"),
    };
    let (dev_rev, name_rev, neg_rev) = match &ir_a.probes()[1].target {
        ResolvedProbeTarget::BranchCurrent {
            device,
            spice_name,
            negated,
        } => (*device, spice_name.as_str(), *negated),
        other => panic!("expected BranchCurrent, got {other:?}"),
    };
    assert_eq!(dev_fwd, dev_rev);
    assert_eq!(name_fwd, "V__probe_R1_p0");
    assert_eq!(name_rev, "V__probe_R1_p0");
    assert!(!neg_fwd);
    assert!(neg_rev);
    assert_eq!(ir_a.pin_sense_device(r1_a, 0), Some(dev_fwd));

    // BranchCurrent(V1) still resolves to V1 itself (DeviceOrigin::Component), not V__probe_V1_p0.
    match &ir_a.probes()[3].target {
        ResolvedProbeTarget::BranchCurrent {
            device,
            spice_name,
            negated,
        } => {
            assert_eq!(spice_name, "V1");
            assert!(!*negated);
            assert_eq!(
                ir_a.device(*device).unwrap().origin,
                DeviceOrigin::Component
            );
        }
        other => panic!("expected BranchCurrent for V1, got {other:?}"),
    }

    // DiffNetIdVoltage lowers to ResolvedProbeTarget::DiffVoltage.
    assert!(matches!(
        ir_a.probes()[6].target,
        ResolvedProbeTarget::DiffVoltage { pos, neg } if pos != NodeId::GROUND && neg != NodeId::GROUND
    ));
    assert!(matches!(
        ir_a.probes()[7].target,
        ResolvedProbeTarget::DiffVoltage { pos, neg } if pos != NodeId::GROUND && neg == NodeId::GROUND
    ));

    // SINV12 completeness: every non-ground NodeId maps to >=1 live NetId, every DeviceIdx maps
    // to a live PartId, and every spliced PinCurrent node maps back to its live NetId.
    let mut covered_non_ground_nodes = std::collections::BTreeSet::new();
    for (_, node) in map_a.net_mappings() {
        if !node.is_ground() {
            covered_non_ground_nodes.insert(node);
            assert!(
                !map_a.nets_of_node(node).is_empty(),
                "SINV12: net node {node} must map to >=1 live NetId"
            );
        }
    }
    for dev in ir_a.devices() {
        if dev.origin == DeviceOrigin::ProbeCurrentSense
            && let DeviceKind::VSource { neg, .. } = dev.kind
        {
            assert!(!neg.is_ground());
            covered_non_ground_nodes.insert(neg);
            assert!(
                !map_a.nets_of_node(neg).is_empty(),
                "SINV12: spliced pin node {neg} must map to >=1 live NetId"
            );
        }
    }
    assert_eq!(covered_non_ground_nodes.len(), ir_a.node_count() - 1);
    for idx in 0..ir_a.devices().len() {
        let dev_idx = DeviceIdx::new(idx as u32);
        let owner = map_a.part_of_device(dev_idx).expect("device owner");
        assert!(doc_a.part(owner).is_some());
        assert!(map_a.devices_of_part(owner).contains(&dev_idx));
    }

    // SINV2: reverse insertion order AND reverse probe list order must produce identical netlist.
    let netlist_a = emit_netlist(&ir_a, &SolverOptions::INTERACTIVE).unwrap();
    let (doc_b, v1_b, r1_b, r2_b, _r3_b, q1_b) = build_loop(true);
    let circuit_b = Circuit::build(&doc_b, &symbols);
    let bindings_b = circuit_b.bindings(&doc_b).unwrap();
    let net_n1_b = bindings_b.net_of_pin(r1_b, 1).unwrap().net;
    let net_n2_b = bindings_b.net_of_pin(r2_b, 1).unwrap().net;
    let net_v1_pos_b = bindings_b.net_of_pin(v1_b, 0).unwrap().net;
    let probes_b = [
        ProbeSpec::diff_net_id_voltage("v_top_gnd", Some(net_v1_pos_b), None),
        ProbeSpec::diff_net_id_voltage("v_r2_diff", Some(net_n1_b), Some(net_n2_b)),
        ProbeSpec::pin_current("i_q1_e", q1_b, 2, false),
        ProbeSpec::pin_current("i_q1_c", q1_b, 0, false),
        ProbeSpec::branch_current("i_v1_branch", v1_b),
        ProbeSpec::pin_current("i_v1_p0", v1_b, 0, false),
        ProbeSpec::pin_current("i_r1_rev", r1_b, 0, true),
        ProbeSpec::pin_current("i_r1_fwd", r1_b, 0, false),
    ];
    let (ir_b, _) = CircuitIr::lower(&doc_b, &bindings_b, &Analysis::Op, &probes_b).unwrap();
    let netlist_b = emit_netlist(&ir_b, &SolverOptions::INTERACTIVE).unwrap();
    assert_eq!(
        netlist_a, netlist_b,
        "SINV2: PinCurrent lowering must be independent of arena insertion and probe ordering"
    );

    // Unused net id sanity check (missing net in DiffNetIdVoltage fails).
    let missing_net = NetId(99_999);
    assert!(matches!(
        CircuitIr::lower(
            &doc_a,
            &bindings_a,
            &Analysis::Op,
            &[ProbeSpec::diff_net_id_voltage(
                "bad",
                Some(missing_net),
                None
            )],
        ),
        Err(LowerError::InvalidProbe { .. })
    ));
}

#[test]
fn s5_2_erc005_pin_current_diff_net_id_and_sk12_limits() {
    use omnia_doc::NetId;
    use omnia_sim::{ErcCode, blocks_run, validate_probes_with_options};

    let catalog = Catalog::builtin();
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();

    let g = place_builtin(
        &mut doc,
        &catalog,
        "omnia:ground",
        pt(0, 12),
        Orient::IDENTITY,
        "",
        None,
    );
    let gp = doc.pins(g).unwrap()[0];
    add_label(&mut doc, gp, "0");

    let v1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-dc",
        pt(0, 0),
        Orient::IDENTITY,
        "V1",
        Some("5"),
    );
    let r1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(12, 0),
        Orient::IDENTITY,
        "R1",
        Some("1k"),
    );
    // Floating resistor R2 (pin 1 unwired).
    let r2 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(24, 0),
        Orient::IDENTITY,
        "R2",
        Some("1k"),
    );
    // Op-amp U1 using implicit supply (pins 2 and 3 unwired).
    let u1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:opamp-generic",
        pt(36, 0),
        Orient::IDENTITY,
        "U1",
        None,
    );
    let rail = place_builtin(
        &mut doc,
        &catalog,
        "omnia:rail-pos-5v",
        pt(48, 0),
        Orient::IDENTITY,
        "",
        None,
    );
    let xmm = place_builtin(
        &mut doc,
        &catalog,
        "omnia:multimeter",
        pt(48, 12),
        Orient::IDENTITY,
        "XMM1",
        None,
    );

    let vp = doc.pins(v1).unwrap().to_vec();
    let r1p = doc.pins(r1).unwrap().to_vec();
    let r2p = doc.pins(r2).unwrap().to_vec();
    let u1p = doc.pins(u1).unwrap().to_vec();
    let rail_p = doc.pins(rail).unwrap()[0];
    let xmmp = doc.pins(xmm).unwrap().to_vec();

    add_label(&mut doc, vp[0], "VIN");
    add_label(&mut doc, r1p[0], "VIN");
    add_label(&mut doc, r1p[1], "0");
    add_label(&mut doc, vp[1], "0");
    add_label(&mut doc, r2p[0], "VIN"); // r2p[1] intentionally unwired!
    let u1_def = doc.part_def(doc.part_def_id(u1).unwrap()).unwrap().clone();
    let u1_supply = u1_def.sim.supply().unwrap();
    let u1_in_pos = u1_def
        .pins
        .iter()
        .position(|p| p.role == PinRole::Input && p.name.contains('+'))
        .unwrap_or(0);
    let u1_in_neg = u1_def
        .pins
        .iter()
        .position(|p| p.role == PinRole::Input && p.name.contains('-'))
        .unwrap_or(1);
    let u1_out = u1_def
        .pins
        .iter()
        .position(|p| p.role == PinRole::Output)
        .unwrap();
    add_label(&mut doc, u1p[u1_in_pos], "VIN");
    add_label(&mut doc, u1p[u1_in_neg], "U1_FB");
    add_label(&mut doc, u1p[u1_out], "U1_FB"); // supply pins intentionally unwired!
    add_label(&mut doc, rail_p, "RAIL5");
    add_label(&mut doc, xmmp[0], "RAIL5");
    add_label(&mut doc, xmmp[1], "0");

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let opts = omnia_sim::LowerOptions::default();

    // Missing part, out-of-range pin, unwired resistor pin, unwired op-amp supply pin,
    // Ground/PowerRail/Instrument parts, and missing NetId in DiffNetIdVoltage all trigger ERC005.
    let bad_probes = [
        ProbeSpec::pin_current("missing_part", PartId(99_999), 0, false),
        ProbeSpec::pin_current("bad_pin", r1, 9, false),
        ProbeSpec::pin_current("unwired_r2", r2, 1, false),
        ProbeSpec::pin_current("unwired_u1_sup", u1, u32::from(u1_supply.pos), false),
        ProbeSpec::pin_current("gnd_pin", g, 0, false),
        ProbeSpec::pin_current("rail_pin", rail, 0, false),
        ProbeSpec::pin_current("xmm_pin", xmm, 0, false),
        ProbeSpec::diff_net_id_voltage("bad_pos_net", Some(NetId(99_999)), None),
        ProbeSpec::diff_net_id_voltage("bad_neg_net", None, Some(NetId(99_999))),
    ];
    for probe in &bad_probes {
        let diags =
            validate_probes_with_options(&doc, &bindings, std::slice::from_ref(probe), &opts)
                .unwrap();
        assert!(
            blocks_run(&diags) && diags.iter().all(|d| d.code == ErcCode::Erc005),
            "expected ERC005 for {:?}, got {diags:?}",
            probe.name
        );
        let lower_res = CircuitIr::lower_with_options(
            &doc,
            &bindings,
            &Analysis::Op,
            std::slice::from_ref(probe),
            &opts,
        );
        assert!(
            matches!(lower_res, Err(LowerError::InvalidProbe { .. })),
            "expected LowerError::InvalidProbe for {:?}, got {lower_res:?}",
            probe.name
        );
    }

    // Valid ground-only DiffNetIdVoltage (None, None) passes ERC and lowers cleanly.
    let gnd_diff = [ProbeSpec::diff_net_id_voltage("gnd_diff", None, None)];
    assert!(
        validate_probes_with_options(&doc, &bindings, &gnd_diff, &opts)
            .unwrap()
            .is_empty()
    );

    // SK12: MAX_PROBES (64) allowed, 65 rejected by both validate_probes and CircuitIr::lower.
    let sixty_four: Vec<ProbeSpec> = (0..MAX_PROBES)
        .map(|i| ProbeSpec::pin_current(format!("p{i}"), r1, (i % 2) as u32, i % 2 == 1))
        .collect();
    assert!(
        validate_probes_with_options(&doc, &bindings, &sixty_four, &opts)
            .unwrap()
            .is_empty()
    );
    let (ir64, _) =
        CircuitIr::lower_with_options(&doc, &bindings, &Analysis::Op, &sixty_four, &opts).unwrap();
    assert_eq!(ir64.probes().len(), MAX_PROBES);

    let mut sixty_five = sixty_four;
    sixty_five.push(ProbeSpec::pin_current("p64", v1, 0, false));
    let diags65 = validate_probes_with_options(&doc, &bindings, &sixty_five, &opts).unwrap();
    assert!(diags65.iter().any(|d| d.code == ErcCode::Erc005));
    assert!(matches!(
        CircuitIr::lower_with_options(&doc, &bindings, &Analysis::Op, &sixty_five, &opts),
        Err(LowerError::LimitExceeded {
            kind: "probes",
            count: 65,
            max: MAX_PROBES,
        })
    ));
}
