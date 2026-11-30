//! Property tests for `omnia-sim` invariants `SINV2` (insertion-order determinism) and `SINV6`
//! (SPICE plain-number bit-for-bit round-trip safety).

use omnia_circuit::Circuit;
use omnia_doc::{
    Command, Doc, FiniteF64, ItemId, Label, Orient, PIN_LATTICE_NM, ParamValue, Pt, Wire,
    parse_value,
};
use omnia_parts::Catalog;
use omnia_sim::{
    Analysis, CircuitIr, DeviceIdx, NodeId, ProbeSpec, SolverOptions, emit_netlist,
    format_finite_number,
};
use omnia_symbols::SymbolLibrary;
use proptest::prelude::*;

const G: i32 = PIN_LATTICE_NM;

fn pt(gx: i32, gy: i32) -> Pt {
    Pt {
        x: gx * G,
        y: gy * G,
    }
}

#[derive(Clone, Copy)]
struct PartSpec {
    source_id: &'static str,
    at: Pt,
    orient: Orient,
    designator: &'static str,
    value: Option<&'static str>,
    extra_real: Option<(&'static str, &'static str, Option<&'static str>)>,
}

struct PermutedOutcome {
    ir: CircuitIr,
    netlist: String,
    dc_netlist: String,
    part_devices: Vec<Vec<DeviceIdx>>,
    pin_nodes: Vec<Vec<NodeId>>,
}

/// Builds a rich schematic (passives including duplicate designators, potentiometer, sources,
/// diode, op-amp with implicit supply, multiple ground symbols, `"0"` label, multiple
/// `+12V`/`+12v` rails, named signal labels) by inserting parts, wires, and labels in
/// caller-supplied permutations.
fn build_permuted_circuit(
    part_perm: &[usize],
    wire_perm: &[usize],
    label_perm: &[usize],
) -> PermutedOutcome {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();

    let parts = [
        PartSpec {
            source_id: "omnia:vsource-dc",
            at: pt(0, 0),
            orient: Orient::IDENTITY,
            designator: "V1",
            value: Some("10"),
            extra_real: None,
        },
        PartSpec {
            source_id: "omnia:resistor",
            at: pt(10, 0),
            orient: Orient::IDENTITY,
            designator: "R1",
            value: Some("10M"),
            extra_real: None,
        },
        // Second resistor sharing the same designator `R1` at a different position to exercise
        // geometry tie-breaking under `SINV2`.
        PartSpec {
            source_id: "omnia:resistor",
            at: pt(10, -8),
            orient: Orient::IDENTITY,
            designator: "R1",
            value: Some("4.7k"),
            extra_real: None,
        },
        PartSpec {
            source_id: "omnia:capacitor",
            at: pt(20, 0),
            orient: Orient::IDENTITY,
            designator: "C1",
            value: Some("22n"),
            extra_real: Some(("ic", "1m", Some("V"))),
        },
        PartSpec {
            source_id: "omnia:inductor",
            at: pt(30, 0),
            orient: Orient::IDENTITY,
            designator: "L1",
            value: Some("4.7m"),
            extra_real: None,
        },
        PartSpec {
            source_id: "omnia:potentiometer",
            at: pt(40, 0),
            orient: Orient::IDENTITY,
            designator: "R3",
            value: Some("20k"),
            extra_real: Some(("wiper", "0.5", Some("ratio"))),
        },
        PartSpec {
            source_id: "omnia:diode-signal",
            at: pt(10, 12),
            orient: Orient::IDENTITY,
            designator: "D1",
            value: None,
            extra_real: None,
        },
        PartSpec {
            source_id: "omnia:opamp-generic",
            at: pt(24, 12),
            orient: Orient::IDENTITY,
            designator: "U1",
            value: None,
            extra_real: None,
        },
        PartSpec {
            source_id: "omnia:vcvs",
            at: pt(40, 12),
            orient: Orient::IDENTITY,
            designator: "E1",
            value: Some("2.5"),
            extra_real: None,
        },
        PartSpec {
            source_id: "omnia:ground",
            at: pt(0, 20),
            orient: Orient::IDENTITY,
            designator: "",
            value: None,
            extra_real: None,
        },
        PartSpec {
            source_id: "omnia:ground",
            at: pt(20, 20),
            orient: Orient::IDENTITY,
            designator: "",
            value: None,
            extra_real: None,
        },
        PartSpec {
            source_id: "omnia:rail-pos-12v",
            at: pt(0, -16),
            orient: Orient::IDENTITY,
            designator: "",
            value: Some("+12V"),
            extra_real: None,
        },
        PartSpec {
            source_id: "omnia:rail-pos-12v",
            at: pt(30, -16),
            orient: Orient::IDENTITY,
            designator: "",
            value: Some("+12v"),
            extra_real: None,
        },
    ];

    let mut doc = Doc::new();
    let mut part_ids = vec![None; parts.len()];

    for &idx in part_perm {
        let spec = parts[idx];
        let cmd = catalog
            .place_command_with_value(
                spec.source_id,
                spec.at,
                spec.orient,
                spec.designator.into(),
                spec.value,
            )
            .unwrap();
        let ch = doc.apply(cmd).unwrap();
        let [ItemId::Part(pid)] = ch.added.as_slice() else {
            panic!("expected one part");
        };
        if let Some((pname, praw, punit)) = spec.extra_real {
            let val = parse_value(praw, punit).unwrap();
            doc.apply(Command::SetParam {
                part: *pid,
                name: pname.into(),
                value: Some(ParamValue::Real {
                    raw: praw.into(),
                    value: val,
                }),
            })
            .unwrap();
        }
        part_ids[idx] = Some(*pid);
    }

    let pin_at = |part_idx: usize, pin: usize| -> Pt {
        let pid = part_ids[part_idx].unwrap();
        doc.pins(pid).unwrap()[pin]
    };

    // Orthogonal wire segments connecting parts into a coherent network.
    let mut wires: Vec<Wire> = Vec::new();
    let mut push_l = |a: Pt, b: Pt| {
        if a == b {
            return;
        }
        if a.x == b.x || a.y == b.y {
            wires.push(Wire { a, b });
        } else {
            let mid = Pt { x: b.x, y: a.y };
            wires.push(Wire { a, b: mid });
            wires.push(Wire { a: mid, b });
        }
    };
    push_l(pin_at(0, 0), pin_at(1, 0)); // V1+ -> R1(bottom).1
    push_l(pin_at(1, 1), pin_at(3, 0)); // R1(bottom).2 -> C1.1
    push_l(pin_at(3, 1), pin_at(10, 0)); // C1.2 -> GND2
    push_l(pin_at(0, 1), pin_at(9, 0)); // V1- -> GND1
    push_l(pin_at(11, 0), pin_at(2, 0)); // +12V -> R1(top).1
    push_l(pin_at(12, 0), pin_at(4, 0)); // +12v -> L1.1
    push_l(pin_at(6, 0), pin_at(1, 1)); // D1.a -> R1(bottom).2
    push_l(pin_at(6, 1), pin_at(9, 0)); // D1.k -> GND1

    let labels = [
        (pin_at(0, 0), "VIN"),
        (pin_at(1, 1), "MID"),
        (pin_at(5, 2), "WIPER"),
        (pin_at(4, 1), "0"),
    ];

    for &idx in wire_perm {
        if idx < wires.len() {
            let _ = doc.apply(Command::AddWires(vec![wires[idx]]));
        }
    }

    for &idx in label_perm {
        let (at, text) = labels[idx];
        doc.apply(Command::AddLabel(Label {
            at,
            text: text.into(),
        }))
        .unwrap();
    }

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let v1_id = part_ids[0].unwrap();
    let probes = vec![
        ProbeSpec::net_voltage("in", "VIN"),
        ProbeSpec::net_voltage("mid", "MID"),
        ProbeSpec::net_voltage("wiper", "WIPER"),
        ProbeSpec::net_voltage("rail", "+12V"),
        ProbeSpec::branch_current("iv1", v1_id),
    ];
    let (ir, map) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &probes).unwrap();
    let netlist = emit_netlist(&ir, &SolverOptions::INTERACTIVE).unwrap();

    let (ir_dc, _) = CircuitIr::lower(
        &doc,
        &bindings,
        &Analysis::Dc {
            source: v1_id,
            start: 0.0,
            stop: 10.0,
            step: 0.5,
        },
        &probes,
    )
    .unwrap();
    let dc_netlist = emit_netlist(&ir_dc, &SolverOptions::INTERACTIVE).unwrap();

    // Project SourceMap into logical-part order so we verify identical device/node mappings
    // independent of PartId / NetId allocation order.
    let part_devices: Vec<Vec<DeviceIdx>> = part_ids
        .iter()
        .map(|pid| map.devices_of_part(pid.unwrap()).to_vec())
        .collect();
    let pin_nodes: Vec<Vec<NodeId>> = part_ids
        .iter()
        .map(|pid| {
            let pid = pid.unwrap();
            let count = doc.pins(pid).unwrap().len();
            (0..count)
                .map(|p| {
                    let net = bindings.net_of_pin(pid, p as u32).unwrap().net;
                    map.node_of_net(net).unwrap()
                })
                .collect()
        })
        .collect();

    PermutedOutcome {
        ir,
        netlist,
        dc_netlist,
        part_devices,
        pin_nodes,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// `SINV2`: inserting parts, wires, and labels in any order produces bit-for-bit identical
    /// solver node numbering, device ordering, SourceMap mappings, embedded decks, resolved
    /// probes, and emitted SPICE netlist text (for both OP and DC analyses).
    #[test]
    fn sinv2_shuffled_insertion_order_produces_identical_ir_and_netlist(
        part_perm in Just((0..13).collect::<Vec<_>>()).prop_shuffle(),
        wire_perm in Just((0..16).collect::<Vec<_>>()).prop_shuffle(),
        label_perm in Just((0..4).collect::<Vec<_>>()).prop_shuffle(),
    ) {
        let base_parts: Vec<usize> = (0..13).collect();
        let base_wires: Vec<usize> = (0..16).collect();
        let base_labels: Vec<usize> = (0..4).collect();
        let ref_out = build_permuted_circuit(&base_parts, &base_wires, &base_labels);
        let perm_out = build_permuted_circuit(&part_perm, &wire_perm, &label_perm);

        prop_assert_eq!(perm_out.ir.node_count(), ref_out.ir.node_count());
        prop_assert_eq!(perm_out.ir.devices(), ref_out.ir.devices());
        prop_assert_eq!(perm_out.ir.decks(), ref_out.ir.decks());
        prop_assert_eq!(perm_out.ir.switch_models(), ref_out.ir.switch_models());
        prop_assert_eq!(perm_out.ir.probes(), ref_out.ir.probes());
        prop_assert_eq!(perm_out.part_devices, ref_out.part_devices);
        prop_assert_eq!(perm_out.pin_nodes, ref_out.pin_nodes);
        prop_assert_eq!(perm_out.netlist, ref_out.netlist);
        prop_assert_eq!(perm_out.dc_netlist, ref_out.dc_netlist);
    }

    /// `SINV6`: every finite IEEE-754 `f64` formats as a plain decimal or exponent number with
    /// zero SPICE SI scale suffixes and parses back bit-for-bit to the exact same `f64`.
    #[test]
    fn sinv6_plain_number_round_trip_bit_for_bit(bits in any::<u64>()) {
        let raw = f64::from_bits(bits);
        prop_assume!(raw.is_finite());

        let finite = FiniteF64::new(raw).unwrap();
        let formatted = format_finite_number(finite);

        // Must contain only ASCII digits, '.', '-', and exponent 'e' — never any SPICE SI suffix.
        prop_assert!(
            formatted
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'e')),
            "unexpected character in formatted SPICE number: {formatted:?}"
        );
        prop_assert!(!formatted.starts_with("-0") || formatted.starts_with("-0."));

        let parsed: f64 = formatted.parse().expect("emitted SPICE number must parse as f64");
        prop_assert_eq!(
            parsed.to_bits(),
            finite.get().to_bits(),
            "bit-for-bit round-trip failed for {:?} -> {:?}",
            finite,
            formatted
        );
    }

    /// `SINV6` + `PK4`: engineering-suffixed user values (including `M` = mega) parse cleanly and
    /// format to plain SPICE numbers that round-trip bit-for-bit.
    #[test]
    fn sinv6_pk4_suffixed_values_format_plain_and_round_trip(
        mantissa in 1u32..9999u32,
        suffix in prop::sample::select(vec!["f", "p", "n", "u", "m", "k", "K", "M", "meg", "G", "T"]),
    ) {
        let input = format!("{mantissa}{suffix}");
        let parsed = parse_value(&input, None).unwrap();
        let emitted = format_finite_number(parsed);
        prop_assert!(
            emitted
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'e')),
            "emitted number {emitted:?} for {input:?} contains forbidden suffix"
        );
        let round_trip: f64 = emitted.parse().unwrap();
        prop_assert_eq!(round_trip.to_bits(), parsed.get().to_bits());
    }
}
