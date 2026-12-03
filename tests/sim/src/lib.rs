//! Shared harness for the dual-engine differential parity suite (`omnia-sim-tests`, `S2.1`).
//!
//! Every reference circuit (`STC-*`) is built through public `omnia-doc` commands and the
//! built-in `omnia-parts` catalog, lowered once through `omnia-sim`, and run on **both**
//! `omnia-sim-risc` (`RIS-C`) and `omnia-sim-ngspice` (`ngspice`) under the tightened `SK2`
//! differential options ([`SolverOptions::DIFFERENTIAL`]). Results are compared with the `SB7`
//! gates: `SK4` for linear `OP`/`DC`, `SK5` for nonlinear `OP`/`DC` and `TRAN`, and
//! `0.05 dB` / `0.5°` for `AC` (`SINV8`).
//!
//! `ngspice` runs out of process through `omnia-ngspice-worker` and a replaceable `libngspice`
//! (`SD5`, `SD12`). When neither `OMNIA_NGSPICE_LIB` nor a bundled library is available, the
//! parity tests skip locally; with `CI` or `OMNIA_NGSPICE_REQUIRED` set they fail instead, so a
//! missing library can never turn the gate green.

use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::{Arc, OnceLock};

use omnia_circuit::Circuit;
use omnia_doc::{
    Command, Doc, ItemId, Label, Orient, PIN_LATTICE_NM, ParamValue, PartId, Pt, parse_value,
};
use omnia_parts::Catalog;
use omnia_sim::{
    AcSample, Analysis, CircuitIr, ErcDiagnostic, ProbeSpec, Sample, SimError, SimResult,
    SolverOptions, Trace, blocks_run, run_erc, validate_probes,
};
use omnia_sim_ngspice::{NgspiceConfig, NgspiceEngine};
use omnia_sim_risc::RiscEngine;
use omnia_symbols::SymbolLibrary;

pub use omnia_sim_ngspice::pid_is_alive;

/// Label text shared by every pin tied to reference ground in the fixtures.
pub const GROUND: &str = "com";

/// `SK4`: `|a - b| <= 1e-7 * max(|a|, |b|) + 1e-12`.
pub fn sk4_ok(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-7 * a.abs().max(b.abs()) + 1e-12
}

/// `SK5`: `|a - b| <= 1e-4 * max(|a|, |b|) + 1e-6` (volts and amperes).
pub fn sk5_ok(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-4 * a.abs().max(b.abs()) + 1e-6
}

/// `SB7` AC magnitude gate in decibels.
pub const AC_DB_TOL: f64 = 0.05;
/// `SB7` AC phase gate in degrees.
pub const AC_PHASE_TOL_DEG: f64 = 0.5;

/// Which `SB7` gate applies to a real-valued comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// Linear `OP`/`DC` (`SK4`).
    Sk4,
    /// Nonlinear `OP`/`DC` and `TRAN` (`SK5`).
    Sk5,
}

impl Gate {
    pub fn ok(self, a: f64, b: f64) -> bool {
        match self {
            Self::Sk4 => sk4_ok(a, b),
            Self::Sk5 => sk5_ok(a, b),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Sk4 => "SK4",
            Self::Sk5 => "SK5",
        }
    }
}

/// Asserts one pair of scalars meets `gate`.
#[track_caller]
pub fn assert_gate(gate: Gate, risc: f64, ngspice: f64, label: &str) {
    assert!(
        risc.is_finite() && ngspice.is_finite(),
        "{label}: non-finite result (RIS-C {risc}, ngspice {ngspice})"
    );
    assert!(
        gate.ok(risc, ngspice),
        "{label}: RIS-C {risc} vs ngspice {ngspice} differ by {} (outside {})",
        (risc - ngspice).abs(),
        gate.name()
    );
}

/// Asserts a result against a closed-form expectation under `gate`.
#[track_caller]
pub fn assert_expected(gate: Gate, actual: f64, expected: f64, label: &str) {
    assert!(
        gate.ok(actual, expected),
        "{label}: actual {actual}, expected {expected}, diff {} (outside {})",
        (actual - expected).abs(),
        gate.name()
    );
}

// ---------------------------------------------------------------------------------------------
// Engines
// ---------------------------------------------------------------------------------------------

pub fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("tests/sim sits two levels below the workspace root")
}

/// Builds the current worker once per test process, unless explicitly overridden.
pub fn worker_bin() -> PathBuf {
    static WORKER: OnceLock<PathBuf> = OnceLock::new();
    WORKER
        .get_or_init(|| {
            if let Some(path) = std::env::var_os("OMNIA_NGSPICE_WORKER") {
                let path = PathBuf::from(path);
                assert!(
                    path.is_file(),
                    "OMNIA_NGSPICE_WORKER={} does not exist",
                    path.display()
                );
                return path;
            }
            // Always ask Cargo to check freshness, even when a worker already exists. Its
            // artifact message is authoritative for custom target/build directories and for
            // the platform's executable suffix; searching ancestors can select stale output.
            let cross = env!("OMNIA_TEST_CROSS_TARGET");
            let target_args = (!cross.is_empty()).then_some(["--target", cross]);
            let output = ProcessCommand::new(env!("CARGO"))
                .current_dir(workspace_root())
                .args([
                    "build",
                    "--locked",
                    "--bin",
                    "omnia-ngspice-worker",
                    "--profile",
                    env!("OMNIA_TEST_PROFILE"),
                    "--message-format=json-render-diagnostics",
                ])
                .args(target_args.iter().flatten())
                .stderr(std::process::Stdio::inherit())
                .output()
                .expect("build omnia-ngspice-worker");
            assert!(
                output.status.success(),
                "building omnia-ngspice-worker failed"
            );
            String::from_utf8(output.stdout)
                .expect("Cargo emits UTF-8 JSON")
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .find_map(|message| {
                    (message["reason"] == "compiler-artifact"
                        && message["target"]["name"] == "omnia-ngspice-worker")
                        .then(|| message["executable"].as_str().map(PathBuf::from))
                        .flatten()
                })
                .expect("Cargo reported no omnia-ngspice-worker executable")
        })
        .clone()
}

fn ngspice_required() -> bool {
    std::env::var_os("CI").is_some() || std::env::var_os("OMNIA_NGSPICE_REQUIRED").is_some()
}

fn ngspice_lib() -> Option<PathBuf> {
    for var in ["OMNIA_NGSPICE_LIB", "NGSPICE_LIB"] {
        if let Some(value) = std::env::var_os(var) {
            let path = PathBuf::from(value);
            assert!(
                path.is_file(),
                "{var}={} does not point to a library file",
                path.display()
            );
            return Some(path);
        }
    }
    let probe = NgspiceEngine::with_config(NgspiceConfig {
        worker_bin: Some(worker_bin()),
        ..NgspiceConfig::default()
    })
    .expect("default NgspiceConfig is valid");
    if let Ok((_, lib)) = probe.resolve_paths() {
        return Some(lib);
    }
    assert!(
        !ngspice_required(),
        "CI or OMNIA_NGSPICE_REQUIRED is set but no libngspice was found \
         (set OMNIA_NGSPICE_LIB; scripts/build-ngspice.sh or .ps1 builds one)"
    );
    None
}

/// Both engines configured with the same solver options (`SK2`).
pub struct Engines {
    pub risc: RiscEngine,
    pub ngspice: NgspiceEngine,
}

impl Engines {
    /// Both engines under `options`, or `None` (with a message) when `libngspice` is absent
    /// outside CI / required mode.
    pub fn with_options(options: SolverOptions) -> Option<Self> {
        let Some(lib) = ngspice_lib() else {
            eprintln!(
                "skipping dual-engine parity test: libngspice not found \
                 (set OMNIA_NGSPICE_LIB; scripts/build-ngspice.sh or .ps1 builds one)"
            );
            return None;
        };
        let risc = RiscEngine::with_options(options).expect("valid SK2 options");
        let ngspice = NgspiceEngine::with_config(NgspiceConfig {
            worker_bin: Some(worker_bin()),
            lib_path: Some(lib),
            options,
            batch_size: 128,
        })
        .expect("valid NgspiceConfig");
        assert_eq!(risc.options(), ngspice.options(), "SK2: identical options");
        Some(Self { risc, ngspice })
    }

    /// Both engines under the tightened `SK2` differential tolerances (`SB7`).
    pub fn differential() -> Option<Self> {
        Self::with_options(SolverOptions::DIFFERENTIAL)
    }

    /// Lowers `fixture` once (after asserting it passes ERC and probe validation) and runs the
    /// same `CircuitIr` on both engines.
    pub fn run(&self, fixture: &Fixture, analysis: &Analysis, probes: &[ProbeSpec]) -> Pair {
        let lowered = fixture.lower(analysis, probes);
        let risc = self.run_risc(&lowered, analysis);
        let ngspice = self.run_ngspice(&lowered, analysis);
        Pair {
            risc: risc.unwrap_or_else(|e| panic!("RIS-C {analysis:?} failed: {e:?}")),
            ngspice: ngspice.unwrap_or_else(|e| panic!("ngspice {analysis:?} failed: {e:?}")),
        }
    }

    pub fn run_risc(&self, lowered: &Lowered, analysis: &Analysis) -> Result<SimResult, SimError> {
        self.risc
            .start_with_source_map(
                Arc::clone(&lowered.ir),
                Arc::clone(&lowered.source_map),
                analysis.clone(),
                Vec::new(),
                Vec::new(),
            )?
            .wait()
    }

    pub fn run_ngspice(
        &self,
        lowered: &Lowered,
        analysis: &Analysis,
    ) -> Result<SimResult, SimError> {
        self.ngspice
            .start_with_source_map(
                Arc::clone(&lowered.ir),
                Arc::clone(&lowered.source_map),
                analysis.clone(),
                Vec::new(),
                Vec::new(),
            )?
            .wait()
    }
}

/// One lowered circuit shared by both engines.
pub struct Lowered {
    pub ir: Arc<CircuitIr>,
    pub source_map: Arc<omnia_sim::SourceMap>,
}

/// The two engines' results for one run.
pub struct Pair {
    pub risc: SimResult,
    pub ngspice: SimResult,
}

impl Pair {
    /// Single operating-point value of `name` from both engines.
    pub fn op(&self, name: &str) -> (f64, f64) {
        (op_value(&self.risc, name), op_value(&self.ngspice, name))
    }

    /// Asserts the `OP` value of `name` agrees across engines under `gate`; returns
    /// `(risc, ngspice)`.
    #[track_caller]
    pub fn assert_op(&self, gate: Gate, name: &str) -> (f64, f64) {
        let (risc, ngspice) = self.op(name);
        assert_gate(gate, risc, ngspice, &format!("OP {name}"));
        (risc, ngspice)
    }

    /// Asserts a `DC` sweep trace agrees point for point (same sweep axis to `SK4`, values to
    /// `gate`); returns the `RIS-C` and `ngspice` samples.
    #[track_caller]
    pub fn assert_dc(&self, gate: Gate, name: &str) -> (&[Sample], &[Sample]) {
        let risc = real_trace(&self.risc, name);
        let ngspice = real_trace(&self.ngspice, name);
        assert_eq!(
            risc.len(),
            ngspice.len(),
            "DC {name}: sweep lengths differ (RIS-C {}, ngspice {})",
            risc.len(),
            ngspice.len()
        );
        assert!(!risc.is_empty(), "DC {name}: empty sweep");
        for (a, b) in risc.iter().zip(ngspice) {
            assert_gate(Gate::Sk4, a.t, b.t, &format!("DC {name} sweep axis"));
            assert_gate(gate, a.y, b.y, &format!("DC {name} at {}", a.t));
        }
        (risc, ngspice)
    }

    /// Asserts an `AC` trace agrees point for point (same frequency grid to `SK4`, magnitude
    /// within `0.05 dB`, phase within `0.5°`); returns the `RIS-C` and `ngspice` samples.
    #[track_caller]
    pub fn assert_ac(&self, name: &str) -> (&[AcSample], &[AcSample]) {
        let risc = ac_trace(&self.risc, name);
        let ngspice = ac_trace(&self.ngspice, name);
        assert_eq!(
            risc.len(),
            ngspice.len(),
            "AC {name}: grid lengths differ (RIS-C {}, ngspice {})",
            risc.len(),
            ngspice.len()
        );
        assert!(!risc.is_empty(), "AC {name}: empty sweep");
        for (a, b) in risc.iter().zip(ngspice) {
            assert_gate(Gate::Sk4, a.hz, b.hz, &format!("AC {name} frequency axis"));
            let (db_a, db_b) = (db(a.magnitude), db(b.magnitude));
            assert!(
                (db_a - db_b).abs() <= AC_DB_TOL,
                "AC {name} at {} Hz: RIS-C {db_a} dB vs ngspice {db_b} dB (outside 0.05 dB)",
                a.hz
            );
            assert!(
                (a.phase_deg - b.phase_deg).abs() <= AC_PHASE_TOL_DEG,
                "AC {name} at {} Hz: RIS-C {}° vs ngspice {}° (outside 0.5°)",
                a.hz,
                a.phase_deg,
                b.phase_deg
            );
        }
        (risc, ngspice)
    }

    /// Transient samples of `name` from both engines (each on its own time grid).
    pub fn tran(&self, name: &str) -> (&[Sample], &[Sample]) {
        (
            real_trace(&self.risc, name),
            real_trace(&self.ngspice, name),
        )
    }
}

pub fn op_value(result: &SimResult, name: &str) -> f64 {
    let samples = real_trace(result, name);
    assert_eq!(samples.len(), 1, "OP {name}: expected one sample");
    samples[0].y
}

pub fn real_trace<'a>(result: &'a SimResult, name: &str) -> &'a [Sample] {
    match result.trace(name) {
        Ok(Trace::Real(_, samples)) => samples,
        Ok(other) => panic!("{name}: expected a real trace, got {other:?}"),
        Err(e) => panic!("{name}: {e:?}"),
    }
}

pub fn ac_trace<'a>(result: &'a SimResult, name: &str) -> &'a [AcSample] {
    match result.trace(name) {
        Ok(Trace::Ac(samples)) => samples,
        Ok(other) => panic!("{name}: expected an AC trace, got {other:?}"),
        Err(e) => panic!("{name}: {e:?}"),
    }
}

pub fn db(magnitude: f64) -> f64 {
    20.0 * magnitude.log10()
}

/// Linear interpolation of a transient trace at time `t` (`t` inside the trace's span).
pub fn interpolate(samples: &[Sample], t: f64) -> f64 {
    let idx = samples.partition_point(|s| s.t < t);
    if idx == 0 {
        return samples[0].y;
    }
    if idx == samples.len() {
        return samples[samples.len() - 1].y;
    }
    let (a, b) = (samples[idx - 1], samples[idx]);
    if b.t == a.t {
        return b.y;
    }
    a.y + (b.y - a.y) * (t - a.t) / (b.t - a.t)
}

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

/// A reference-circuit document built through public commands. Parts sit on a sparse grid so
/// no two pins coincide; every connection is made by a net label on the pin (labels with the
/// same text share a net), and [`GROUND`] is the net of one ground part.
pub struct Fixture {
    pub doc: Doc,
    catalog: Catalog,
    symbols: Arc<SymbolLibrary>,
    next_slot: i32,
}

impl Default for Fixture {
    fn default() -> Self {
        Self::new()
    }
}

impl Fixture {
    pub fn new() -> Self {
        let mut fixture = Self {
            doc: Doc::new(),
            catalog: Catalog::builtin(),
            symbols: SymbolLibrary::builtin(),
            next_slot: 0,
        };
        let gnd = fixture.place("omnia:ground", "", None);
        fixture.connect(gnd, 0, GROUND);
        fixture
    }

    /// Places a built-in definition by source id (for example `omnia:resistor`) with an
    /// optional primary-parameter value, returning its id.
    pub fn place(&mut self, source_id: &str, designator: &str, value: Option<&str>) -> PartId {
        let slot = self.next_slot;
        self.next_slot += 1;
        let at = Pt {
            x: (slot % 8) * 24 * PIN_LATTICE_NM,
            y: (slot / 8) * 24 * PIN_LATTICE_NM,
        };
        let cmd = self
            .catalog
            .place_command_with_value(source_id, at, Orient::IDENTITY, designator.into(), value)
            .unwrap_or_else(|e| panic!("place {source_id}: {e}"));
        let change = self
            .doc
            .apply(cmd)
            .unwrap_or_else(|e| panic!("apply {source_id}: {e}"));
        match change.added.as_slice() {
            [ItemId::Part(id)] => *id,
            other => panic!("expected one added part, got {other:?}"),
        }
    }

    /// Places a part and connects its pins, in embedded-definition pin order, to `nets`.
    pub fn part(
        &mut self,
        source_id: &str,
        designator: &str,
        value: Option<&str>,
        nets: &[&str],
    ) -> PartId {
        let part = self.place(source_id, designator, value);
        let count = self.doc.pins(part).expect("placed part has pins").len();
        assert_eq!(
            count,
            nets.len(),
            "{designator}: {count} pins, {} nets given",
            nets.len()
        );
        for (idx, net) in nets.iter().enumerate() {
            self.connect(part, idx, net);
        }
        part
    }

    /// Places a part and connects pins named by their definition pin number.
    pub fn part_by_number(
        &mut self,
        source_id: &str,
        designator: &str,
        value: Option<&str>,
        nets: &[(&str, &str)],
    ) -> PartId {
        let part = self.place(source_id, designator, value);
        for (number, net) in nets {
            let idx = self.pin_index(part, number);
            self.connect(part, idx, net);
        }
        part
    }

    /// Index into `Doc::pins` of the definition pin with `number`.
    pub fn pin_index(&self, part: PartId, number: &str) -> usize {
        let def_id = self.doc.part_def_id(part).expect("part has a definition");
        let def = self.doc.part_def(def_id).expect("embedded definition");
        def.pins
            .iter()
            .position(|p| &*p.number == number)
            .unwrap_or_else(|| panic!("no pin {number}"))
    }

    /// Labels pin `idx` of `part` with `net`.
    pub fn connect(&mut self, part: PartId, idx: usize, net: &str) {
        let at = self.doc.pins(part).expect("part has pins")[idx];
        self.doc
            .apply(Command::AddLabel(Label {
                at,
                text: net.into(),
            }))
            .expect("add label");
    }

    pub fn set_real(&mut self, part: PartId, name: &str, raw: &str, unit: Option<&str>) {
        let value = parse_value(raw, unit).expect("valid PK4 real");
        self.doc
            .apply(Command::SetParam {
                part,
                name: name.into(),
                value: Some(ParamValue::Real {
                    raw: raw.into(),
                    value,
                }),
            })
            .expect("set real parameter");
    }

    pub fn set_enum(&mut self, part: PartId, name: &str, variant: &str) {
        self.doc
            .apply(Command::SetParam {
                part,
                name: name.into(),
                value: Some(ParamValue::Enum(variant.into())),
            })
            .expect("set enum parameter");
    }

    /// Lowers the document after asserting that document ERC and run-request probe validation
    /// raise nothing that blocks Run (`SD8`), so every reference circuit is a valid run.
    pub fn lower(&self, analysis: &Analysis, probes: &[ProbeSpec]) -> Lowered {
        let circuit = Circuit::build(&self.doc, &self.symbols);
        let bindings = circuit.bindings(&self.doc).expect("fresh bindings");
        let mut diagnostics = run_erc(&self.doc, &bindings).expect("fresh bindings");
        diagnostics.extend(validate_probes(&self.doc, &bindings, probes).expect("fresh bindings"));
        assert!(
            !blocks_run(&diagnostics),
            "reference circuit fails ERC: {diagnostics:?}"
        );
        let (ir, source_map) =
            CircuitIr::lower(&self.doc, &bindings, analysis, probes).expect("lowering succeeds");
        Lowered {
            ir: Arc::new(ir),
            source_map: Arc::new(source_map),
        }
    }

    /// Document ERC diagnostics for the current revision (`SD8`).
    pub fn erc(&self) -> Vec<ErcDiagnostic> {
        let circuit = Circuit::build(&self.doc, &self.symbols);
        let bindings = circuit.bindings(&self.doc).expect("fresh bindings");
        run_erc(&self.doc, &bindings).expect("fresh bindings")
    }

    /// Lowers the document without the ERC Run gate, so an engine-level error scenario
    /// (`STC-err-01`) can drive a circuit that ERC would block straight into both solvers.
    pub fn lower_unchecked(&self, analysis: &Analysis, probes: &[ProbeSpec]) -> Lowered {
        let circuit = Circuit::build(&self.doc, &self.symbols);
        let bindings = circuit.bindings(&self.doc).expect("fresh bindings");
        let (ir, source_map) =
            CircuitIr::lower(&self.doc, &bindings, analysis, probes).expect("lowering succeeds");
        Lowered {
            ir: Arc::new(ir),
            source_map: Arc::new(source_map),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sk4_and_sk5_match_the_plan_formulas() {
        // SK4: 1e-7 relative + 1e-12 absolute.
        assert!(sk4_ok(1.0, 1.0 + 0.9e-7));
        assert!(!sk4_ok(1.0, 1.0 + 1.1e-7));
        assert!(sk4_ok(0.0, 0.9e-12));
        assert!(!sk4_ok(0.0, 1.1e-12));
        // SK5: 1e-4 relative + 1e-6 absolute.
        assert!(sk5_ok(10.0, 10.0 + 1.0e-3));
        assert!(!sk5_ok(10.0, 10.0 + 1.1e-3));
        assert!(sk5_ok(0.0, 0.9e-6));
        assert!(!sk5_ok(0.0, 1.1e-6));
    }

    #[test]
    fn interpolation_is_linear_between_samples() {
        let samples = [Sample { t: 0.0, y: 0.0 }, Sample { t: 2.0, y: 4.0 }];
        assert_eq!(interpolate(&samples, 0.5), 1.0);
        assert_eq!(interpolate(&samples, 2.0), 4.0);
    }
}
