//! `PD5` roles of the built-in dependent sources, checked through the Tier 1 rules that read them
//! (context-plan section 9.4, issue #337).
//!
//! These tests live here because they need the shipped catalog definitions, and
//! `omnia-circuit` does not depend on `omnia-parts`.

use std::sync::Arc;

use omnia_circuit::Circuit;
use omnia_doc::{Command, Doc, ItemId, Label, Orient, PartId, PinRole, Pt};
use omnia_parts::Catalog;
use omnia_symbols::SymbolLibrary;

const STEP: i32 = 2_540_000;

/// `(source_id, designator, nets)`, where `nets` lists `(pin number, net name)`.
type PartSpec<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)]);

/// Builds a circuit from built-in parts. Pins sharing a net name are joined by labels; pins not
/// listed stay open.
fn build(parts: &[PartSpec<'_>]) -> (Doc, Circuit, Vec<PartId>) {
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();
    let mut ids = Vec::new();
    for (i, &(source_id, designator, nets)) in parts.iter().enumerate() {
        let at = Pt {
            x: i32::try_from(i).unwrap() * 40 * STEP,
            y: 0,
        };
        let cmd = catalog
            .place_command(source_id, at, Orient::IDENTITY, Arc::from(designator))
            .expect("built-in part resolves");
        let [ItemId::Part(id)] = doc.apply(cmd).expect("place part").added[..] else {
            panic!("expected one placed part");
        };
        let def = catalog.to_embedded(source_id).unwrap();
        for &(number, net) in nets {
            let pin = def
                .pins
                .iter()
                .position(|p| &*p.number == number)
                .expect("pin number exists");
            let at = doc.pins(id).unwrap()[pin];
            doc.apply(Command::AddLabel(Label {
                at,
                text: Arc::from(net),
            }))
            .expect("add label");
        }
        ids.push(id);
    }
    let circuit = Circuit::build(&doc, &SymbolLibrary::builtin());
    (doc, circuit, ids)
}

/// Asserts that every listed pin (by number) of each part is on one shared net, so a missing
/// finding cannot come from a fixture that never joined them.
fn assert_joined(doc: &Doc, pins: &[(PartId, &str)]) {
    let nets: Vec<_> = pins
        .iter()
        .map(|&(part, number)| {
            let def = doc.part_def(doc.part_def_id(part).unwrap()).unwrap();
            let pin = def.pins.iter().position(|p| &*p.number == number).unwrap();
            doc.net_at(doc.pins(part).unwrap()[pin])
                .expect("pin has a net")
        })
        .collect();
    assert!(
        nets.windows(2).all(|w| w[0] == w[1]),
        "not joined: {nets:?}"
    );
}

fn count(circuit: &Circuit, id: &str) -> usize {
    circuit.all_findings().iter().filter(|f| f.id == id).count()
}

/// `PD5` (owner, 2026-12-24): the VCVS drives from `out+` only; the VCCS drives from neither.
#[test]
fn pd5_dependent_source_output_roles() {
    let catalog = Catalog::builtin();
    for (source_id, plus, minus) in [
        ("omnia:vcvs", PinRole::Output, PinRole::Passive),
        ("omnia:vccs", PinRole::Passive, PinRole::Passive),
    ] {
        let def = catalog.to_embedded(source_id).unwrap();
        let pins: Vec<_> = def.pins.iter().map(|p| (&*p.name, p.role)).collect();
        assert_eq!(
            pins,
            [
                ("out+", plus),
                ("out-", minus),
                ("in+", PinRole::Input),
                ("in-", PinRole::Input),
            ],
            "{source_id}"
        );
    }
}

#[test]
fn two_vcvs_sharing_ground_on_out_minus_do_not_conflict() {
    let (doc, circuit, ids) = build(&[
        ("omnia:vcvs", "E1", &[("1", "A"), ("2", "0")]),
        ("omnia:vcvs", "E2", &[("1", "B"), ("2", "0")]),
        ("omnia:ground", "", &[("1", "0")]),
    ]);
    assert_joined(&doc, &[(ids[0], "2"), (ids[1], "2"), (ids[2], "1")]);
    assert_eq!(count(&circuit, "output.conflict"), 0);
}

#[test]
fn vcvs_out_minus_on_opamp_output_does_not_conflict() {
    let (doc, circuit, ids) = build(&[
        ("omnia:vcvs", "E1", &[("1", "A"), ("2", "OUT")]),
        ("omnia:opamp-generic", "U1", &[("1", "OUT")]),
    ]);
    assert_joined(&doc, &[(ids[0], "2"), (ids[1], "1")]);
    assert_eq!(count(&circuit, "output.conflict"), 0);
}

#[test]
fn two_vccs_in_parallel_do_not_conflict() {
    let (doc, circuit, ids) = build(&[
        ("omnia:vccs", "G1", &[("1", "P"), ("2", "N")]),
        ("omnia:vccs", "G2", &[("1", "P"), ("2", "N")]),
    ]);
    assert_joined(&doc, &[(ids[0], "1"), (ids[1], "1")]);
    assert_joined(&doc, &[(ids[0], "2"), (ids[1], "2")]);
    assert_eq!(count(&circuit, "output.conflict"), 0);
}

#[test]
fn two_vcvs_out_plus_on_one_net_still_conflict() {
    let (doc, circuit, ids) = build(&[
        ("omnia:vcvs", "E1", &[("1", "A"), ("2", "0")]),
        ("omnia:vcvs", "E2", &[("1", "A"), ("2", "0")]),
    ]);
    assert_joined(&doc, &[(ids[0], "1"), (ids[1], "1")]);
    // Exactly one: the shared `out+` net, not the shared `out-` net.
    assert_eq!(count(&circuit, "output.conflict"), 1);
}

#[test]
fn two_opamp_outputs_on_one_net_still_conflict() {
    let (doc, circuit, ids) = build(&[
        ("omnia:opamp-generic", "U1", &[("1", "OUT")]),
        ("omnia:opamp-generic", "U2", &[("1", "OUT")]),
    ]);
    assert_joined(&doc, &[(ids[0], "1"), (ids[1], "1")]);
    assert_eq!(count(&circuit, "output.conflict"), 1);
}

/// Section 9.4 (owner, 2026-12-14): `passive` pins drive an input, so each output terminal of
/// either source still clears `input.undriven` when it is the only other pin on the net.
#[test]
fn dependent_source_outputs_still_drive_inputs() {
    let (_, open, _) = build(&[("omnia:opamp-generic", "U1", &[("3", "IN")])]);
    assert_eq!(count(&open, "input.undriven"), 2, "in+ and in- are open");

    for source_id in ["omnia:vcvs", "omnia:vccs"] {
        for terminal in ["1", "2"] {
            let (doc, circuit, ids) = build(&[
                (source_id, "X1", &[(terminal, "IN")]),
                ("omnia:opamp-generic", "U1", &[("3", "IN")]),
            ]);
            assert_joined(&doc, &[(ids[0], terminal), (ids[1], "3")]);
            let undriven: Vec<_> = circuit
                .all_findings()
                .iter()
                .filter(|f| f.id == "input.undriven")
                .map(|f| f.handles[0].clone())
                .collect();
            // The source's own control pins and the op-amp's in- are open; in+ is driven.
            assert_eq!(
                undriven.len(),
                3,
                "{source_id} pin {terminal}: {undriven:?}"
            );
            let def = doc.part_def(doc.part_def_id(ids[1]).unwrap()).unwrap();
            let in_plus = def.pins.iter().position(|p| &*p.number == "3").unwrap();
            let handle = format!("part:{}#{in_plus}", ids[1].0);
            assert!(!undriven.contains(&handle), "{source_id} pin {terminal}");
        }
    }
}
