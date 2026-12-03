//! `SD13`: mapping the node `RIS-C` could not settle (`Error::Convergence::signal`) back to
//! schematic nets and parts. No solver run and no `libngspice` is needed.

use omnia_doc::PartId;
use omnia_sim::{Analysis, DeviceKind, ProbeSpec, SimError, SimNodeDiagnostic, SimPhase};
use omnia_sim_risc::error::map_core_error;
use omnia_sim_tests::{Fixture, GROUND, Lowered};

struct Circuit {
    lowered: Lowered,
    probes: Vec<ProbeSpec>,
    source: PartId,
    resistor: PartId,
    transistor: PartId,
    amplifier: PartId,
}

/// A transistor with its base on `base` and emitter grounded, and a follower subcircuit.
fn circuit() -> Circuit {
    let mut fx = Fixture::new();
    let source = fx.part("omnia:vsource-dc", "V1", Some("1"), &["base", GROUND]);
    let resistor = fx.part("omnia:resistor", "R1", Some("1k"), &["base", "col"]);
    let transistor = fx.part("omnia:bjt-npn-gp", "Q1", None, &["col", "base", GROUND]);
    let amplifier = fx.part_by_number(
        "omnia:opamp-generic",
        "U1",
        None,
        &[("3", "base"), ("2", "out"), ("1", "out")],
    );
    let probes = vec![ProbeSpec::net_voltage("base", "base")];
    let lowered = fx.lower(&Analysis::Op, &probes);
    Circuit {
        lowered,
        probes,
        source,
        resistor,
        transistor,
        amplifier,
    }
}

impl Circuit {
    fn attribute(&self, signal: &str) -> Vec<SimNodeDiagnostic> {
        let error = risc_c::Error::Convergence {
            iterations: 100,
            residual: 1.0,
            signal: signal.into(),
        };
        let mapped = map_core_error(
            &error,
            SimPhase::OperatingPoint,
            None,
            &self.lowered.ir,
            &self.probes,
            Some(&self.lowered.source_map),
        );
        match mapped {
            SimError::NoConvergence { nodes, .. } => nodes,
            other => panic!("expected NoConvergence, got {other:?}"),
        }
    }

    /// Lower-cased device name, as `RIS-C` reports it, and the device's terminal nodes.
    fn device(&self, subcircuit: bool) -> (String, Vec<String>) {
        self.lowered
            .ir
            .devices()
            .iter()
            .find_map(|d| match &d.kind {
                DeviceKind::ModelInstance { nodes, .. } if !subcircuit => Some((d, nodes)),
                DeviceKind::SubcktInstance { nodes, .. } if subcircuit => Some((d, nodes)),
                _ => None,
            })
            .map(|(d, nodes)| {
                (
                    d.spice_name.to_ascii_lowercase(),
                    nodes.iter().map(|n| n.spice_name()).collect(),
                )
            })
            .expect("device in fixture")
    }
}

#[test]
fn sd13_circuit_node_names_every_net_and_part_on_it() {
    let c = circuit();
    let (_, terminals) = c.device(false);
    let nodes = c.attribute(&format!("v({})", terminals[1]));
    assert_eq!(nodes.len(), 1, "{nodes:?}");
    assert!(nodes[0].nets.iter().any(|n| n == "base"), "{nodes:?}");
    for part in [c.source, c.resistor, c.transistor, c.amplifier] {
        assert!(nodes[0].parts.contains(&part), "{part:?}: {nodes:?}");
    }
}

#[test]
fn sd13_device_internal_node_names_the_device_and_that_terminal() {
    let c = circuit();
    let (name, terminals) = c.device(false);
    let base = c.attribute(&format!("v({name}#1)"));
    assert_eq!(base.len(), 1, "{base:?}");
    assert_eq!(base[0].parts, [c.transistor]);
    // The nets are those of the base node, as reporting that node directly gives them.
    assert_eq!(
        base[0].nets,
        c.attribute(&format!("v({})", terminals[1]))[0].nets
    );
    // The emitter is ground, and an index past the terminals has no net: the part remains.
    for signal in [format!("v({name}#2)"), format!("v({name}#9)")] {
        let nodes = c.attribute(&signal);
        assert_eq!(nodes.len(), 1, "{signal}: {nodes:?}");
        assert!(nodes[0].nets.is_empty(), "{signal}: {nodes:?}");
        assert_eq!(nodes[0].parts, [c.transistor], "{signal}");
    }
}

#[test]
fn sd13_subcircuit_node_names_the_instance_and_no_net() {
    let c = circuit();
    let (name, _) = c.device(true);
    let (_, transistor) = c.device(false);
    // A local node spelled like a top-level node, a nested instance and a device inside the
    // subcircuit all belong to the instance.
    for local in ["gain", &transistor[1], "x9:mid", "q7#0"] {
        let signal = format!("v({name}:{local})");
        let nodes = c.attribute(&signal);
        assert_eq!(nodes.len(), 1, "{signal}: {nodes:?}");
        assert!(nodes[0].nets.is_empty(), "{signal}: {nodes:?}");
        assert_eq!(nodes[0].parts, [c.amplifier], "{signal}");
    }
}

#[test]
fn sd13_unrecognised_signal_is_attributed_to_nothing() {
    let c = circuit();
    for signal in [
        "v(0)",
        "v(n999)",
        "v(absent#0)",
        "v(absent:n1)",
        "i(v1)",
        "n1",
        "",
    ] {
        assert!(c.attribute(signal).is_empty(), "{signal:?}");
    }
}
