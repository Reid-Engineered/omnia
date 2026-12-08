//! Off-UI-thread First-boot simulator self-test (`S4.3`, `STC-lin-01`, `SK4`, `D8`, `UINV14`).
//!
//! Loads the canonical `STC-lin-01` reference circuit (resistive divider + Wheatstone bridge,
//! `10 V`, `1k`/`2k`/`3k`/`4k`) via [`Doc::load`], lowers it, runs DC operating-point analysis
//! on the target [`SimEngine`], verifies all closed-form nodal voltages and branch currents within
//! [`SK4`], and reports the elapsed duration and status.

use omnia_circuit::Circuit;
use omnia_doc::Doc;
use omnia_sim::{
    Analysis, CircuitIr, EngineKind, ProbeSpec, SimEngine, SimError, SimResult, Trace, blocks_run,
    run_erc, validate_probes,
};
use omnia_sim_ngspice::NgspiceEngine;
use omnia_sim_risc::RiscEngine;
use omnia_symbols::SymbolLibrary;
use std::{
    io::Cursor,
    sync::Arc,
    time::{Duration, Instant},
};

/// Closed-form `STC-lin-01` OP expectations (`10 V`, `1k`/`2k`/`3k`/`4k`).
const EXPECTED_OP: [(&str, f64); 6] = [
    ("vin", 10.0),
    ("vdiv", 10.0 * 2.0 / 3.0),
    ("vleft", 10.0 * 2.0 / 3.0),
    ("vright", 10.0 * 4.0 / 7.0),
    ("vbridge", 10.0 * (2.0 / 3.0 - 4.0 / 7.0)),
    ("i_v1", -10.0 * (2.0 / 3000.0 + 1.0 / 7000.0)),
];

const STC_LIN_01_RON: &str = r#"(
    version: 3,
    revision: 23,
    part_defs: [
        Some((
            source_id: "omnia:ground",
            content_hash: Some("9e5c6cf72b1b09704f4f02da1eb73c4712708c63b98b662663428e9e943cf11f"),
            name: "Ground",
            category: "Sources",
            description: "Reference ground node (SPICE node 0)",
            designator_prefix: "",
            symbol: 2,
            local_pins: [
                (0, 0),
            ],
            local_bounds: ((-3048000, 0), (3048000, 6096000)),
            pins: [
                (
                    number: "1",
                    name: "gnd",
                    role: Ground,
                ),
            ],
            params: [],
            primary_param: None,
            sim: Primitive(
                kind: Ground,
                terminals: [
                    0,
                ],
            ),
        )),
        Some((
            source_id: "omnia:vsource-dc",
            content_hash: Some("10e0a4b31b970de8e3cb238638b74e7ffc57056c9f3419848f93fcc265530882"),
            name: "DC voltage source",
            category: "Sources",
            description: "Independent voltage source defaulting to a DC waveform",
            designator_prefix: "V",
            symbol: 7,
            local_pins: [
                (5080000, 0),
                (-5080000, 0),
            ],
            local_bounds: ((-5080000, -5080000), (5080000, 5080000)),
            pins: [
                (
                    number: "1",
                    name: "+",
                    role: Power,
                ),
                (
                    number: "2",
                    name: "-",
                    role: Power,
                ),
            ],
            params: [
                (
                    name: "ac_mag",
                    label: "AC magnitude",
                    kind: Real(
                        unit: Some("V"),
                        min: Some(0.0),
                        max: None,
                    ),
                    default: Real(
                        raw: "0",
                        value: 0.0,
                    ),
                    optional: true,
                ),
                (
                    name: "ac_phase",
                    label: "AC phase (deg)",
                    kind: Real(
                        unit: None,
                        min: None,
                        max: None,
                    ),
                    default: Real(
                        raw: "0",
                        value: 0.0,
                    ),
                    optional: true,
                ),
                (
                    name: "ampl",
                    label: "Sine amplitude",
                    kind: Real(
                        unit: Some("V"),
                        min: None,
                        max: None,
                    ),
                    default: Real(
                        raw: "0",
                        value: 0.0,
                    ),
                    optional: true,
                ),
                (
                    name: "dc",
                    label: "DC voltage",
                    kind: Real(
                        unit: Some("V"),
                        min: None,
                        max: None,
                    ),
                    default: Real(
                        raw: "5",
                        value: 5.0,
                    ),
                    optional: false,
                ),
                (
                    name: "delay",
                    label: "Delay",
                    kind: Real(
                        unit: Some("s"),
                        min: Some(0.0),
                        max: None,
                    ),
                    default: Real(
                        raw: "0",
                        value: 0.0,
                    ),
                    optional: true,
                ),
                (
                    name: "fall",
                    label: "Pulse fall time",
                    kind: Real(
                        unit: Some("s"),
                        min: Some(0.0),
                        max: None,
                    ),
                    default: Real(
                        raw: "1u",
                        value: 1e-6,
                    ),
                    optional: true,
                ),
                (
                    name: "freq",
                    label: "Sine frequency",
                    kind: Real(
                        unit: Some("Hz"),
                        min: Some(0.0),
                        max: None,
                    ),
                    default: Real(
                        raw: "1k",
                        value: 1000.0,
                    ),
                    optional: true,
                ),
                (
                    name: "offset",
                    label: "Sine offset",
                    kind: Real(
                        unit: Some("V"),
                        min: None,
                        max: None,
                    ),
                    default: Real(
                        raw: "0",
                        value: 0.0,
                    ),
                    optional: true,
                ),
                (
                    name: "period",
                    label: "Pulse period",
                    kind: Real(
                        unit: Some("s"),
                        min: Some(1e-12),
                        max: None,
                    ),
                    default: Real(
                        raw: "1m",
                        value: 0.001,
                    ),
                    optional: true,
                ),
                (
                    name: "rise",
                    label: "Pulse rise time",
                    kind: Real(
                        unit: Some("s"),
                        min: Some(0.0),
                        max: None,
                    ),
                    default: Real(
                        raw: "1u",
                        value: 1e-6,
                    ),
                    optional: true,
                ),
                (
                    name: "v1",
                    label: "Pulse initial value",
                    kind: Real(
                        unit: Some("V"),
                        min: None,
                        max: None,
                    ),
                    default: Real(
                        raw: "0",
                        value: 0.0,
                    ),
                    optional: true,
                ),
                (
                    name: "v2",
                    label: "Pulse pulsed value",
                    kind: Real(
                        unit: Some("V"),
                        min: None,
                        max: None,
                    ),
                    default: Real(
                        raw: "5",
                        value: 5.0,
                    ),
                    optional: true,
                ),
                (
                    name: "waveform",
                    label: "Waveform",
                    kind: Enum([
                        "dc",
                        "sin",
                        "pulse",
                    ]),
                    default: Enum("dc"),
                    optional: false,
                ),
                (
                    name: "width",
                    label: "Pulse width",
                    kind: Real(
                        unit: Some("s"),
                        min: Some(0.0),
                        max: None,
                    ),
                    default: Real(
                        raw: "500u",
                        value: 0.0005,
                    ),
                    optional: true,
                ),
            ],
            primary_param: Some("dc"),
            sim: Primitive(
                kind: VSource,
                terminals: [
                    0,
                    1,
                ],
            ),
        )),
        Some((
            source_id: "omnia:resistor",
            content_hash: Some("9380e9b2ba061b2e7e74376795e9dc5150fef758933f7b7981e0d50ffa126e3d"),
            name: "Resistor",
            category: "Passives",
            description: "Ideal linear two-terminal resistor",
            designator_prefix: "R",
            symbol: 5,
            local_pins: [
                (-5080000, 0),
                (5080000, 0),
            ],
            local_bounds: ((-5080000, -5080000), (5080000, 5080000)),
            pins: [
                (
                    number: "1",
                    name: "a",
                    role: Passive,
                ),
                (
                    number: "2",
                    name: "b",
                    role: Passive,
                ),
            ],
            params: [
                (
                    name: "resistance",
                    label: "Resistance",
                    kind: Real(
                        unit: Some("ohm"),
                        min: Some(1e-6),
                        max: None,
                    ),
                    default: Real(
                        raw: "10k",
                        value: 10000.0,
                    ),
                    optional: false,
                ),
                (
                    name: "tc1",
                    label: "Linear tempco",
                    kind: Real(
                        unit: Some("1/K"),
                        min: None,
                        max: None,
                    ),
                    default: Real(
                        raw: "0",
                        value: 0.0,
                    ),
                    optional: true,
                ),
            ],
            primary_param: Some("resistance"),
            sim: Primitive(
                kind: Resistor,
                terminals: [
                    0,
                    1,
                ],
            ),
        )),
    ],
    parts: [
        Some((
            symbol: 2,
            at: (0, 0),
            orient: 0,
            designator: "",
            value: "",
            def: 0,
            params: {},
        )),
        Some((
            symbol: 7,
            at: (30480000, 0),
            orient: 0,
            designator: "V1",
            value: "10",
            def: 1,
            params: {
                "dc": Real(
                    raw: "10",
                    value: 10.0,
                ),
            },
        )),
        Some((
            symbol: 5,
            at: (60960000, 0),
            orient: 0,
            designator: "R1",
            value: "1k",
            def: 2,
            params: {
                "resistance": Real(
                    raw: "1k",
                    value: 1000.0,
                ),
            },
        )),
        Some((
            symbol: 5,
            at: (91440000, 0),
            orient: 0,
            designator: "R2",
            value: "2k",
            def: 2,
            params: {
                "resistance": Real(
                    raw: "2k",
                    value: 2000.0,
                ),
            },
        )),
        Some((
            symbol: 5,
            at: (121920000, 0),
            orient: 0,
            designator: "R3",
            value: "1k",
            def: 2,
            params: {
                "resistance": Real(
                    raw: "1k",
                    value: 1000.0,
                ),
            },
        )),
        Some((
            symbol: 5,
            at: (152400000, 0),
            orient: 0,
            designator: "R4",
            value: "2k",
            def: 2,
            params: {
                "resistance": Real(
                    raw: "2k",
                    value: 2000.0,
                ),
            },
        )),
        Some((
            symbol: 5,
            at: (182880000, 0),
            orient: 0,
            designator: "R5",
            value: "3k",
            def: 2,
            params: {
                "resistance": Real(
                    raw: "3k",
                    value: 3000.0,
                ),
            },
        )),
        Some((
            symbol: 5,
            at: (213360000, 0),
            orient: 0,
            designator: "R6",
            value: "4k",
            def: 2,
            params: {
                "resistance": Real(
                    raw: "4k",
                    value: 4000.0,
                ),
            },
        )),
    ],
    wires: [],
    labels: [
        Some(((0, 0), "com")),
        Some(((35560000, 0), "vin")),
        Some(((25400000, 0), "com")),
        Some(((55880000, 0), "vin")),
        Some(((66040000, 0), "vdiv")),
        Some(((86360000, 0), "vdiv")),
        Some(((96520000, 0), "com")),
        Some(((116840000, 0), "vin")),
        Some(((127000000, 0), "vleft")),
        Some(((147320000, 0), "vleft")),
        Some(((157480000, 0), "com")),
        Some(((177800000, 0), "vin")),
        Some(((187960000, 0), "vright")),
        Some(((208280000, 0), "vright")),
        Some(((218440000, 0), "com")),
    ],
)"#;

/// Outcome of running the `STC-lin-01` self-test for one engine (`S4.3`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelfTestStatus {
    /// Background self-test is still running (`D8`).
    Running,
    /// `STC-lin-01` completed and all outputs matched closed-form values within `SK4`.
    Passed { elapsed: Duration },
    /// The engine's worker or shared library is not bundled in this build/environment.
    Unavailable,
    /// The circuit failed ERC/lowering, engine execution, or `SK4` verification.
    Failed(String),
}

/// Deterministic self-test status override for scale and golden tests (`S4.3`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelfTestOverride {
    pub ngspice: SelfTestStatus,
    pub risc: SelfTestStatus,
}

impl gpui::Global for SelfTestOverride {}

impl SelfTestStatus {
    /// Formats `elapsed` concisely for First-boot status text.
    pub fn format_elapsed(elapsed: Duration) -> String {
        if elapsed < Duration::from_millis(1) {
            "< 1 ms".to_owned()
        } else if elapsed < Duration::from_secs(1) {
            format!("{} ms", elapsed.as_millis())
        } else {
            format!("{:.2} s", elapsed.as_secs_f64())
        }
    }
}

/// `SK4` linear tolerance: `|a - b| <= 1e-7 * max(|a|, |b|) + 1e-12`.
pub fn sk4_within_tolerance(actual: f64, expected: f64) -> bool {
    actual.is_finite()
        && expected.is_finite()
        && (actual - expected).abs() <= 1e-7 * actual.abs().max(expected.abs()) + 1e-12
}

/// Runs the `STC-lin-01` self-test synchronously (intended for background threads, `D8`).
pub fn run_selftest(kind: EngineKind) -> SelfTestStatus {
    match kind {
        EngineKind::Ngspice => {
            let engine = NgspiceEngine::new();
            run_selftest_with_engine(&engine)
        }
        EngineKind::RisC => {
            let engine = RiscEngine::new();
            run_selftest_with_engine(&engine)
        }
    }
}

/// Runs the `STC-lin-01` self-test against any [`SimEngine`] implementation (`D8`, `SK4`).
pub fn run_selftest_with_engine(engine: &dyn SimEngine) -> SelfTestStatus {
    let started = Instant::now();
    let (ir, probes) = match lower_stc_lin_01() {
        Ok(lowered) => lowered,
        Err(err) => return SelfTestStatus::Failed(err),
    };
    let handle = match engine.start(Arc::clone(&ir), Analysis::Op, Vec::new(), Vec::new()) {
        Ok(handle) => handle,
        Err(SimError::EngineUnavailable) => return SelfTestStatus::Unavailable,
        Err(err) => return SelfTestStatus::Failed(err.to_string()),
    };
    let result = match handle.wait() {
        Ok(result) => result,
        Err(SimError::EngineUnavailable) => return SelfTestStatus::Unavailable,
        Err(err) => return SelfTestStatus::Failed(err.to_string()),
    };
    if let Err(err) = verify_stc_lin_01(&result, &probes) {
        return SelfTestStatus::Failed(err);
    }
    SelfTestStatus::Passed {
        elapsed: started.elapsed(),
    }
}

/// Loads and lowers `STC-lin-01` (resistive divider + Wheatstone bridge, `10 V`, `1k`/`2k`/`3k`/`4k`).
pub fn lower_stc_lin_01() -> Result<(Arc<CircuitIr>, Vec<ProbeSpec>), String> {
    let doc = Doc::load(Cursor::new(STC_LIN_01_RON.as_bytes()))
        .map_err(|err| format!("failed to load STC-lin-01 fixture: {err}"))?;
    let v1 = doc
        .parts()
        .find(|(_, part)| &*part.designator == "V1")
        .map(|(id, _)| id)
        .ok_or_else(|| "missing V1 in STC-lin-01 fixture".to_owned())?;

    let probes = vec![
        ProbeSpec::net_voltage("vin", "vin"),
        ProbeSpec::net_voltage("vdiv", "vdiv"),
        ProbeSpec::net_voltage("vleft", "vleft"),
        ProbeSpec::net_voltage("vright", "vright"),
        ProbeSpec::diff_voltage("vbridge", "vleft", "vright"),
        ProbeSpec::branch_current("i_v1", v1),
    ];

    let symbols = SymbolLibrary::builtin();
    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit
        .bindings(&doc)
        .map_err(|_| "stale bindings during self-test".to_owned())?;
    let mut diagnostics = run_erc(&doc, &bindings).map_err(|err| format!("ERC error: {err}"))?;
    diagnostics.extend(
        validate_probes(&doc, &bindings, &probes)
            .map_err(|err| format!("probe validation error: {err}"))?,
    );
    if blocks_run(&diagnostics) {
        return Err(format!("ERC blocked self-test: {diagnostics:?}"));
    }

    let (ir, _map) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &probes)
        .map_err(|err| format!("lowering failed: {err}"))?;
    Ok((Arc::new(ir), probes))
}

fn verify_stc_lin_01(result: &SimResult, probes: &[ProbeSpec]) -> Result<(), String> {
    if probes.len() != EXPECTED_OP.len() {
        return Err("probe count mismatch".to_owned());
    }
    for (name, expected) in EXPECTED_OP {
        let trace = result
            .trace(name)
            .map_err(|err| format!("missing trace `{name}`: {err}"))?;
        let Trace::Real(_, samples) = trace else {
            return Err(format!("trace `{name}` is not real-valued"));
        };
        if samples.len() != 1 {
            return Err(format!(
                "OP trace `{name}` expected 1 sample, got {}",
                samples.len()
            ));
        }
        let actual = samples[0].y;
        if !sk4_within_tolerance(actual, expected) {
            return Err(format!(
                "`{name}` mismatch: got {actual}, expected {expected} (outside SK4)"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use omnia_doc::{Command, ItemId, Label, Orient, PIN_LATTICE_NM, PartId, Pt};
    use omnia_parts::Catalog;
    use omnia_sim::{SampleRingProducer, SimRunHandle, SimState};

    #[test]
    fn s4_3_stc_lin_01_ron_matches_catalog_builder() {
        let mut doc = Doc::new();
        let catalog = Catalog::builtin();
        let mut slot = 0i32;
        let mut place = |source_id: &str, des: &str, val: Option<&str>, nets: &[&str]| -> PartId {
            let at = Pt {
                x: (slot % 8) * 24 * PIN_LATTICE_NM,
                y: (slot / 8) * 24 * PIN_LATTICE_NM,
            };
            slot += 1;
            let cmd = catalog
                .place_command_with_value(source_id, at, Orient::IDENTITY, des.into(), val)
                .unwrap();
            let change = doc.apply(cmd).unwrap();
            let [ItemId::Part(part)] = change.added.as_slice() else {
                panic!("one added part");
            };
            let part = *part;
            let pins = doc.pins(part).unwrap().to_vec();
            for (pt, net) in pins.into_iter().zip(nets.iter()) {
                doc.apply(Command::AddLabel(Label {
                    at: pt,
                    text: (*net).into(),
                }))
                .unwrap();
            }
            part
        };
        place("omnia:ground", "", None, &["com"]);
        place("omnia:vsource-dc", "V1", Some("10"), &["vin", "com"]);
        place("omnia:resistor", "R1", Some("1k"), &["vin", "vdiv"]);
        place("omnia:resistor", "R2", Some("2k"), &["vdiv", "com"]);
        place("omnia:resistor", "R3", Some("1k"), &["vin", "vleft"]);
        place("omnia:resistor", "R4", Some("2k"), &["vleft", "com"]);
        place("omnia:resistor", "R5", Some("3k"), &["vin", "vright"]);
        place("omnia:resistor", "R6", Some("4k"), &["vright", "com"]);

        let mut bytes = Vec::new();
        doc.save(&mut bytes).unwrap();
        let built = String::from_utf8(bytes).unwrap();
        let built_lf = built.replace("\r\n", "\n");
        let mismatch = built_lf
            .lines()
            .zip(STC_LIN_01_RON.lines())
            .enumerate()
            .find(|(_, (a, b))| a != b);
        assert_eq!(
            (built_lf.len(), mismatch),
            (STC_LIN_01_RON.len(), None),
            "STC_LIN_01_RON must match Catalog-built STC-lin-01"
        );
        assert_eq!(
            built_lf, STC_LIN_01_RON,
            "STC_LIN_01_RON must match Catalog-built STC-lin-01"
        );
    }

    #[test]
    fn s4_3_risc_selftest_passes_stc_lin_01_within_sk4_under_500ms() {
        let status = run_selftest(EngineKind::RisC);
        match status {
            SelfTestStatus::Passed { elapsed } => {
                assert!(
                    elapsed < Duration::from_millis(500),
                    "RIS-C self-test took {elapsed:?}, expected < 500 ms"
                );
            }
            other => panic!("expected Passed for RIS-C self-test, got {other:?}"),
        }
    }

    #[test]
    fn s4_3_ngspice_selftest_passes_when_bundled_or_reports_unavailable_cleanly() {
        let status = run_selftest(EngineKind::Ngspice);
        match status {
            SelfTestStatus::Passed { elapsed } => {
                assert!(
                    elapsed < Duration::from_millis(500),
                    "ngspice self-test took {elapsed:?}, expected < 500 ms"
                );
            }
            SelfTestStatus::Unavailable => {}
            SelfTestStatus::Running | SelfTestStatus::Failed(_) => {
                panic!("unexpected ngspice self-test status: {status:?}");
            }
        }
    }

    #[test]
    fn s4_3_selftest_reports_unavailable_and_sk4_mismatch_cleanly() {
        use omnia_sim::{Sample, TraceKind};

        struct UnavailableEngine;
        impl SimEngine for UnavailableEngine {
            fn kind(&self) -> EngineKind {
                EngineKind::Ngspice
            }
            fn start(
                &self,
                _ir: Arc<CircuitIr>,
                _analysis: Analysis,
                _probes: Vec<ProbeSpec>,
                _rings: Vec<SampleRingProducer>,
            ) -> Result<Box<dyn SimRunHandle>, SimError> {
                Err(SimError::EngineUnavailable)
            }
        }
        assert_eq!(
            run_selftest_with_engine(&UnavailableEngine),
            SelfTestStatus::Unavailable
        );

        struct StaticHandle {
            ir: Arc<CircuitIr>,
            traces: Vec<(&'static str, f64)>,
        }
        impl SimRunHandle for StaticHandle {
            fn state(&self) -> SimState {
                SimState::Completed
            }
            fn pause(&self) -> Result<(), SimError> {
                Ok(())
            }
            fn resume(&self) -> Result<(), SimError> {
                Ok(())
            }
            fn cancel(&self) {}
            fn wait(self: Box<Self>) -> Result<SimResult, SimError> {
                let mut result = SimResult::new(&self.ir);
                for (name, value) in self.traces {
                    result.store_real(
                        name,
                        TraceKind::OperatingPoint,
                        &[Sample { t: 0.0, y: value }],
                    )?;
                }
                Ok(result)
            }
        }
        struct StaticEngine {
            traces: Vec<(&'static str, f64)>,
        }
        impl SimEngine for StaticEngine {
            fn kind(&self) -> EngineKind {
                EngineKind::RisC
            }
            fn start(
                &self,
                ir: Arc<CircuitIr>,
                _analysis: Analysis,
                _probes: Vec<ProbeSpec>,
                _rings: Vec<SampleRingProducer>,
            ) -> Result<Box<dyn SimRunHandle>, SimError> {
                Ok(Box::new(StaticHandle {
                    ir,
                    traces: self.traces.clone(),
                }))
            }
        }

        // Empty SimResult fails cleanly on the missing trace.
        let empty_engine = StaticEngine { traces: Vec::new() };
        match run_selftest_with_engine(&empty_engine) {
            SelfTestStatus::Failed(msg) => {
                assert!(
                    msg.contains("missing trace `vin`"),
                    "unexpected missing-trace error: {msg}"
                );
            }
            other => panic!("expected Failed on empty SimResult, got {other:?}"),
        }

        // All 6 traces present with one value perturbed outside SK4 fails in sk4_within_tolerance.
        let mut outside_sk4 = EXPECTED_OP.to_vec();
        outside_sk4[1].1 += 1e-4;
        let outside_engine = StaticEngine {
            traces: outside_sk4,
        };
        match run_selftest_with_engine(&outside_engine) {
            SelfTestStatus::Failed(msg) => {
                assert!(
                    msg.contains("outside SK4"),
                    "expected SK4 mismatch failure, got: {msg}"
                );
            }
            other => panic!("expected Failed outside SK4, got {other:?}"),
        }

        // All 6 traces present within SK4 tolerance (non-zero perturbation) passes.
        let mut within_sk4 = EXPECTED_OP.to_vec();
        within_sk4[1].1 += 5e-8 * within_sk4[1].1.abs();
        let within_engine = StaticEngine { traces: within_sk4 };
        assert!(matches!(
            run_selftest_with_engine(&within_engine),
            SelfTestStatus::Passed { .. }
        ));
    }
}
