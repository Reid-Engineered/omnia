//! CPU-only simulation benchmarks (`SB3`, `SB4`, `XD9`; `S2.3`).
//!
//! Supports:
//! - `bench sim --circuit wien --engine ngspice|risc` (`SB3`: Run click through `Doc::fork`,
//!   `Circuit::build` / `Circuit::bindings`, ERC preflight, `CircuitIr::lower`, engine start,
//!   to first sample in `SampleRing`).
//! - `bench sim --script cancel [--engine ngspice|risc|both]` (`SB4`: mid-run Stop on a heavy
//!   16-stage diode-RC ladder transient returning to `Idle` / `Cancelled` with zero orphan worker
//!   processes).

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use omnia_circuit::Circuit;
use omnia_doc::{
    Command, Doc, ItemId, Label, Orient, PIN_LATTICE_NM, ParamValue, PartId, Pt, parse_value,
};
use omnia_parts::Catalog;
use omnia_sim::{
    Analysis, CircuitIr, EngineKind, ProbeSpec, Sample, SampleRing, SampleRingConsumer,
    SampleRingProducer, SimError, SimRunHandle, SimState, SolverOptions, SourceMap, blocks_run,
    run_erc, validate_probes,
};
use omnia_sim_ngspice::{NgspiceConfig, NgspiceEngine, pid_is_alive};
use omnia_sim_risc::RiscEngine;
use omnia_symbols::SymbolLibrary;
use serde_json::{Map, Value, json};

use crate::compare::SCHEMA;
use crate::stats::{Summary, round};

const WIEN_FIXTURE_BYTES: &[u8] =
    include_bytes!("../../../tests/sim/fixtures/wien-oscillator-sim.ron");
const WIEN_STEP_S: f64 = 20e-6;
const WIEN_STOP_S: f64 = 40e-3;
const CANCEL_STEP_S: f64 = 1e-6;
const CANCEL_STOP_S: f64 = 5.0;
const FIRST_SAMPLE_TIMEOUT: Duration = Duration::from_secs(15);
const CANCEL_WAIT_RUNNING_TIMEOUT: Duration = Duration::from_secs(10);

/// Engine selection for `bench sim`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimEngineArg {
    Ngspice,
    RisC,
    Both,
}

impl SimEngineArg {
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "ngspice" => Ok(Self::Ngspice),
            "risc" => Ok(Self::RisC),
            "both" => Ok(Self::Both),
            _ => Err(format!(
                "unknown engine `{name}` (expected ngspice, risc, or both)"
            )),
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Ngspice => "ngspice",
            Self::RisC => "risc",
            Self::Both => "both",
        }
    }
}

/// Target workload for `bench sim`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimTarget {
    Wien(EngineKind),
    Cancel(SimEngineArg),
}

/// Configuration for `bench sim`.
#[derive(Debug, Clone)]
pub struct SimConfig {
    pub target: SimTarget,
    pub iterations: u32,
    pub warmup: u32,
    pub csv: Option<PathBuf>,
    pub worker_bin: Option<PathBuf>,
    pub lib_path: Option<PathBuf>,
}

/// Runs the requested `SB3` or `SB4` benchmark and returns a `bench compare`-compatible JSON report.
pub fn run(config: SimConfig) -> Result<Value, String> {
    if config.iterations == 0 {
        return Err("--iterations must be at least 1".into());
    }
    match config.target {
        SimTarget::Wien(engine) => run_wien(engine, &config),
        SimTarget::Cancel(engines) => run_cancel(engines, &config),
    }
}

fn engine_name(kind: EngineKind) -> &'static str {
    match kind {
        EngineKind::Ngspice => "ngspice",
        EngineKind::RisC => "risc",
    }
}

fn load_wien_doc() -> Result<Doc, String> {
    Doc::load(WIEN_FIXTURE_BYTES)
        .map_err(|e| format!("failed to load wien-oscillator-sim.ron: {e:?}"))
}

fn build_ngspice_engine(config: &SimConfig) -> Result<NgspiceEngine, String> {
    let ngspice_cfg = NgspiceConfig {
        worker_bin: config.worker_bin.clone(),
        lib_path: config.lib_path.clone(),
        options: SolverOptions::INTERACTIVE,
        batch_size: 256,
    };
    let engine = NgspiceEngine::with_config(ngspice_cfg)
        .map_err(|e| format!("invalid ngspice config: {e:?}"))?;
    engine.resolve_paths().map_err(|_| {
        "ngspice worker or library not found; set OMNIA_NGSPICE_WORKER / OMNIA_NGSPICE_LIB \
         or pass --worker / --lib"
            .to_owned()
    })?;
    Ok(engine)
}

fn wien_analysis() -> Analysis {
    Analysis::Tran {
        step_s: WIEN_STEP_S,
        stop_s: WIEN_STOP_S,
        start_s: 0.0,
        max_step_s: Some(WIEN_STEP_S),
        uic: true,
    }
}

fn wien_probes() -> Vec<ProbeSpec> {
    vec![
        ProbeSpec::net_voltage("out", "OUT"),
        ProbeSpec::net_voltage("n_plus", "N+"),
    ]
}

struct WienSample {
    first_sample_ns: u64,
    snapshot_bindings_ns: u64,
    preflight_lower_ns: u64,
    total_run_ns: u64,
}

enum ActiveEngine {
    Ngspice(NgspiceEngine),
    RisC(RiscEngine),
}

impl ActiveEngine {
    fn start(
        &self,
        ir: Arc<CircuitIr>,
        source_map: Arc<SourceMap>,
        analysis: Analysis,
        rings: Vec<SampleRingProducer>,
    ) -> Result<Box<dyn SimRunHandle>, SimError> {
        match self {
            Self::Ngspice(e) => {
                e.start_with_source_map(ir, source_map, analysis, Vec::new(), rings)
            }
            Self::RisC(e) => e.start_with_source_map(ir, source_map, analysis, Vec::new(), rings),
        }
    }
}

fn duration_ns(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX).max(1)
}

fn run_wien_once(
    live_doc: &Doc,
    symbols: &SymbolLibrary,
    tran: &Analysis,
    probes: &[ProbeSpec],
    engine: &ActiveEngine,
) -> Result<WienSample, String> {
    let t_start = Instant::now();
    let snap = live_doc.fork();
    let circuit = Circuit::build(&snap, symbols);
    let bindings = circuit
        .bindings(&snap)
        .map_err(|e| format!("bindings failed: {e}"))?;
    let t_after_bindings = Instant::now();

    let mut diags = run_erc(&snap, &bindings).map_err(|e| format!("ERC failed: {e}"))?;
    diags.extend(
        validate_probes(&snap, &bindings, probes)
            .map_err(|e| format!("probe validation failed: {e}"))?,
    );
    if blocks_run(&diags) {
        return Err(format!("Wien fixture failed ERC preflight: {diags:?}"));
    }
    let (ir, source_map) = CircuitIr::lower(&snap, &bindings, tran, probes)
        .map_err(|e| format!("lowering failed: {e:?}"))?;
    let t_after_lower = Instant::now();

    let ir = Arc::new(ir);
    let source_map = Arc::new(source_map);
    let (tx0, mut rx0) = SampleRing::split();
    let (tx1, _rx1) = SampleRing::split();
    let rings = vec![tx0, tx1];

    let handle = engine
        .start(ir, source_map, tran.clone(), rings)
        .map_err(|e| format!("engine start failed: {e:?}"))?;

    let deadline = Instant::now() + FIRST_SAMPLE_TIMEOUT;
    let first: Sample = loop {
        if let Some(sample) = rx0.pop() {
            break sample;
        }
        match handle.state() {
            SimState::Failed(err) => {
                return Err(format!("Wien run failed before first sample: {err:?}"));
            }
            SimState::Completed => {
                if let Some(sample) = rx0.pop() {
                    break sample;
                }
                return Err("Wien run completed without emitting a sample to SampleRing".into());
            }
            _ => {}
        }
        if Instant::now() >= deadline {
            handle.cancel();
            return Err("timed out waiting for first sample in SampleRing".into());
        }
        std::thread::yield_now();
    };
    let first_sample_elapsed = t_start.elapsed();
    if !first.t.is_finite() || !first.y.is_finite() {
        handle.cancel();
        return Err(format!("non-finite first sample: {first:?}"));
    }

    let result = handle
        .wait()
        .map_err(|e| format!("Wien run failed before completion: {e:?}"))?;
    let total_run_elapsed = t_start.elapsed();
    if result.trace("out").is_err() {
        return Err("Wien result missing `out` trace".into());
    }

    Ok(WienSample {
        first_sample_ns: duration_ns(first_sample_elapsed),
        snapshot_bindings_ns: duration_ns(t_after_bindings.duration_since(t_start)),
        preflight_lower_ns: duration_ns(t_after_lower.duration_since(t_after_bindings)),
        total_run_ns: duration_ns(total_run_elapsed),
    })
}

fn run_wien(engine_kind: EngineKind, config: &SimConfig) -> Result<Value, String> {
    let live_doc = load_wien_doc()?;
    let symbols = SymbolLibrary::builtin();
    let tran = wien_analysis();
    let probes = wien_probes();

    let engine = match engine_kind {
        EngineKind::Ngspice => ActiveEngine::Ngspice(build_ngspice_engine(config)?),
        EngineKind::RisC => ActiveEngine::RisC(RiscEngine::new()),
    };

    for _ in 0..config.warmup {
        let _ = run_wien_once(&live_doc, &symbols, &tran, &probes, &engine)?;
    }

    let n = config.iterations as usize;
    let mut samples = Vec::with_capacity(n);
    let mut first_ms = Vec::with_capacity(n);
    let mut bind_ms = Vec::with_capacity(n);
    let mut lower_ms = Vec::with_capacity(n);
    let mut total_ms = Vec::with_capacity(n);

    for _ in 0..n {
        let s = run_wien_once(&live_doc, &symbols, &tran, &probes, &engine)?;
        first_ms.push(s.first_sample_ns as f64 / 1e6);
        bind_ms.push(s.snapshot_bindings_ns as f64 / 1e6);
        lower_ms.push(s.preflight_lower_ns as f64 / 1e6);
        total_ms.push(s.total_run_ns as f64 / 1e6);
        samples.push(s);
    }

    if let Some(csv_path) = config.csv.as_deref() {
        write_wien_csv(csv_path, &samples)?;
    }

    let first_summary = Summary::from_samples(&mut first_ms).expect("non-empty samples");
    let bind_summary = Summary::from_samples(&mut bind_ms).expect("non-empty samples");
    let lower_summary = Summary::from_samples(&mut lower_ms).expect("non-empty samples");
    let total_summary = Summary::from_samples(&mut total_ms).expect("non-empty samples");

    let mut metrics = Map::new();
    metrics.insert("first_sample_ms".into(), first_summary.to_json());
    metrics.insert("snapshot_bindings_ms".into(), bind_summary.to_json());
    metrics.insert("preflight_lower_ms".into(), lower_summary.to_json());
    metrics.insert("total_run_ms".into(), total_summary.to_json());

    let budget_ms = match engine_kind {
        EngineKind::Ngspice => 150.0,
        EngineKind::RisC => 50.0,
    };

    Ok(json!({
        "schema": SCHEMA,
        "kind": "sim",
        "config": {
            "budget": "SB3",
            "circuit": "wien",
            "engine": engine_name(engine_kind),
            "iterations": config.iterations,
            "warmup": config.warmup,
            "threshold_p99_ms": budget_ms,
        },
        "environment": environment_json(),
        "parts": live_doc.parts().count(),
        "wires": live_doc.wires().count(),
        "metrics": metrics,
        "reference_machine": false,
        "note": "SB3 requires the Q4 Orion reference machine; this report does not certify the gate"
    }))
}

struct LabelCircuitBuilder {
    doc: Doc,
    catalog: Catalog,
    symbols: Arc<SymbolLibrary>,
    next_slot: i32,
}

impl LabelCircuitBuilder {
    fn new() -> Self {
        let mut builder = Self {
            doc: Doc::new(),
            catalog: Catalog::builtin(),
            symbols: SymbolLibrary::builtin(),
            next_slot: 0,
        };
        let gnd = builder.place("omnia:ground", "", None);
        builder.connect(gnd, 0, "0");
        builder
    }

    fn place(&mut self, source_id: &str, designator: &str, value: Option<&str>) -> PartId {
        let slot = self.next_slot;
        self.next_slot += 1;
        let at = Pt {
            x: (slot % 8) * 24 * PIN_LATTICE_NM,
            y: (slot / 8) * 24 * PIN_LATTICE_NM,
        };
        let cmd = self
            .catalog
            .place_command_with_value(source_id, at, Orient::IDENTITY, designator.into(), value)
            .expect("built-in part places");
        let change = self.doc.apply(cmd).expect("PlacePart applies");
        match change.added.as_slice() {
            [ItemId::Part(id)] => *id,
            other => panic!("expected one added part, got {other:?}"),
        }
    }

    fn connect(&mut self, part: PartId, pin_idx: usize, net: &str) {
        let pin_at = self.doc.pins(part).expect("placed part has pins")[pin_idx];
        self.doc
            .apply(Command::AddLabel(Label {
                at: pin_at,
                text: Arc::from(net),
            }))
            .expect("AddLabel applies");
    }

    fn part(
        &mut self,
        source_id: &str,
        designator: &str,
        value: Option<&str>,
        nets: &[&str],
    ) -> PartId {
        let part = self.place(source_id, designator, value);
        let count = self.doc.pins(part).expect("part has pins").len();
        assert_eq!(count, nets.len());
        for (idx, net) in nets.iter().enumerate() {
            self.connect(part, idx, net);
        }
        part
    }

    fn set_enum(&mut self, part: PartId, name: &str, variant: &str) {
        self.doc
            .apply(Command::SetParam {
                part,
                name: Arc::from(name),
                value: Some(ParamValue::Enum(Arc::from(variant))),
            })
            .expect("SetParam enum applies");
    }

    fn set_real(&mut self, part: PartId, name: &str, raw: &str, unit: Option<&str>) {
        let value = parse_value(raw, unit).expect("valid real param");
        self.doc
            .apply(Command::SetParam {
                part,
                name: Arc::from(name),
                value: Some(ParamValue::Real {
                    raw: Arc::from(raw),
                    value,
                }),
            })
            .expect("SetParam real applies");
    }

    fn lower(
        self,
        analysis: &Analysis,
        probes: &[ProbeSpec],
    ) -> Result<(Arc<CircuitIr>, Arc<SourceMap>), String> {
        let circuit = Circuit::build(&self.doc, &self.symbols);
        let bindings = circuit
            .bindings(&self.doc)
            .map_err(|e| format!("bindings failed: {e}"))?;
        let mut diags = run_erc(&self.doc, &bindings).map_err(|e| format!("ERC failed: {e}"))?;
        diags.extend(
            validate_probes(&self.doc, &bindings, probes)
                .map_err(|e| format!("probe validation failed: {e}"))?,
        );
        if blocks_run(&diags) {
            return Err(format!("heavy cancel circuit failed ERC: {diags:?}"));
        }
        let (ir, sm) = CircuitIr::lower(&self.doc, &bindings, analysis, probes)
            .map_err(|e| format!("lowering failed: {e:?}"))?;
        Ok((Arc::new(ir), Arc::new(sm)))
    }
}

struct LoweredCircuit {
    ir: Arc<CircuitIr>,
    source_map: Arc<SourceMap>,
    analysis: Analysis,
}

fn build_heavy_cancel_circuit() -> Result<LoweredCircuit, String> {
    let mut b = LabelCircuitBuilder::new();
    let v1 = b.part("omnia:vsource-dc", "V1", Some("0"), &["n0", "0"]);
    b.set_enum(v1, "waveform", "pulse");
    b.set_real(v1, "v2", "5", Some("V"));
    b.set_real(v1, "width", "50u", Some("s"));
    b.set_real(v1, "period", "100u", Some("s"));
    for stage in 1..=16 {
        let prev = format!("n{}", stage - 1);
        let node = format!("n{stage}");
        b.part(
            "omnia:resistor",
            &format!("R{stage}"),
            Some("1k"),
            &[&prev, &node],
        );
        b.part(
            "omnia:capacitor",
            &format!("C{stage}"),
            Some("10n"),
            &[&node, "0"],
        );
        b.part(
            "omnia:diode-signal",
            &format!("D{stage}"),
            None,
            &[&node, "0"],
        );
    }
    let probes = vec![ProbeSpec::net_voltage("vout", "n16")];
    let tran = Analysis::Tran {
        step_s: CANCEL_STEP_S,
        stop_s: CANCEL_STOP_S,
        start_s: 0.0,
        max_step_s: Some(CANCEL_STEP_S),
        uic: false,
    };
    let (ir, source_map) = b.lower(&tran, &probes)?;
    Ok(LoweredCircuit {
        ir,
        source_map,
        analysis: tran,
    })
}

#[derive(Debug, Clone, Copy)]
struct CancelObservation {
    cancel_ns: u64,
    t1: f64,
    t2: f64,
    final_t: f64,
}

fn wait_until_active_transient(
    handle: &dyn SimRunHandle,
    rx: &mut SampleRingConsumer,
    timeout: Duration,
    label: &str,
) -> Result<(f64, f64), String> {
    let half_stop = CANCEL_STOP_S * 0.5;
    let deadline = Instant::now() + timeout;
    let mut first_pos_t: Option<f64> = None;
    let mut second_pos_t: Option<f64> = None;

    loop {
        while let Some(sample) = rx.pop() {
            if !sample.t.is_finite() || !sample.y.is_finite() {
                handle.cancel();
                return Err(format!(
                    "{label}: non-finite sample observed before cancel: {sample:?}"
                ));
            }
            if sample.t > 0.0 {
                if sample.t >= half_stop {
                    handle.cancel();
                    return Err(format!(
                        "{label}: transient sample {} s reached >= half_stop ({half_stop} s) before cancel",
                        sample.t
                    ));
                }
                match first_pos_t {
                    None => first_pos_t = Some(sample.t),
                    Some(t1) if sample.t > t1 && second_pos_t.is_none() => {
                        second_pos_t = Some(sample.t);
                    }
                    _ => {}
                }
            }
        }

        let state = handle.state();
        match &state {
            SimState::Failed(err) => {
                return Err(format!(
                    "{label}: run failed before active transient progress: {err:?}"
                ));
            }
            SimState::Completed => {
                return Err(format!("{label}: run completed before cancel could fire"));
            }
            SimState::Running { sim_time_s, .. } => {
                if *sim_time_s >= half_stop {
                    handle.cancel();
                    return Err(format!(
                        "{label}: sim_time_s {sim_time_s} reached >= half_stop ({half_stop} s) before cancel"
                    ));
                }
                if *sim_time_s > 0.0
                    && let (Some(t1), Some(t2)) = (first_pos_t, second_pos_t)
                {
                    return Ok((t1, t2));
                }
            }
            SimState::Idle | SimState::Paused { .. } => {}
        }

        if Instant::now() >= deadline {
            handle.cancel();
            return Err(format!(
                "{label}: timed out waiting for advancing positive transient progress \
                 (state={state:?}, first_pos_t={first_pos_t:?}, second_pos_t={second_pos_t:?})"
            ));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn run_cancel_once(
    engine_kind: EngineKind,
    ir: &Arc<CircuitIr>,
    sm: &Arc<SourceMap>,
    tran: &Analysis,
    ngspice: Option<&NgspiceEngine>,
    risc: Option<&RiscEngine>,
) -> Result<CancelObservation, String> {
    let (tx, mut rx) = SampleRing::split();
    let (handle, pid): (Box<dyn SimRunHandle>, Option<u32>) = match engine_kind {
        EngineKind::Ngspice => {
            let (h, pid) = ngspice
                .expect("ngspice engine present")
                .start_with_pid(
                    Arc::clone(ir),
                    Some(Arc::clone(sm)),
                    tran.clone(),
                    Vec::new(),
                    vec![tx],
                )
                .map_err(|e| format!("ngspice start failed: {e:?}"))?;
            (h, Some(pid))
        }
        EngineKind::RisC => {
            let h = risc
                .expect("risc engine present")
                .start_with_source_map(
                    Arc::clone(ir),
                    Arc::clone(sm),
                    tran.clone(),
                    Vec::new(),
                    vec![tx],
                )
                .map_err(|e| format!("RIS-C start failed: {e:?}"))?;
            (h, None)
        }
    };

    let (t1, t2) = wait_until_active_transient(
        &*handle,
        &mut rx,
        CANCEL_WAIT_RUNNING_TIMEOUT,
        engine_name(engine_kind),
    )?;

    if let Some(worker_pid) = pid {
        let alive = pid_is_alive(worker_pid)
            .map_err(|e| format!("pid_is_alive({worker_pid}) failed before cancel: {e}"))?;
        if !alive {
            let _ = handle.wait();
            return Err(format!(
                "{}: worker pid {worker_pid} exited before cancel",
                engine_name(engine_kind)
            ));
        }
    }

    let t0 = Instant::now();
    handle.cancel();
    let wait_res = handle.wait();
    let cancel_elapsed = t0.elapsed();

    match wait_res {
        Err(SimError::Cancelled) => {}
        other => {
            return Err(format!(
                "{}: expected SimError::Cancelled, got {other:?}",
                engine_name(engine_kind)
            ));
        }
    }

    let half_stop = CANCEL_STOP_S * 0.5;
    let mut final_t = t2;
    while let Some(sample) = rx.pop() {
        if !sample.t.is_finite() || !sample.y.is_finite() {
            return Err(format!(
                "{}: non-finite sample drained after cancel: {sample:?}",
                engine_name(engine_kind)
            ));
        }
        if sample.t > final_t {
            final_t = sample.t;
        }
    }
    if !(final_t > 0.0 && final_t < half_stop) {
        return Err(format!(
            "{}: expected interrupted final_t in (0.0, {half_stop}), got {final_t}",
            engine_name(engine_kind)
        ));
    }

    if let Some(worker_pid) = pid {
        let alive = pid_is_alive(worker_pid)
            .map_err(|e| format!("pid_is_alive({worker_pid}) failed: {e}"))?;
        if alive {
            return Err(format!(
                "SINV5 orphan worker detected: pid {worker_pid} still alive after cancel/wait"
            ));
        }
    }

    Ok(CancelObservation {
        cancel_ns: duration_ns(cancel_elapsed),
        t1,
        t2,
        final_t,
    })
}

fn run_cancel(engine_arg: SimEngineArg, config: &SimConfig) -> Result<Value, String> {
    if config.csv.is_some() && engine_arg == SimEngineArg::Both {
        return Err("--csv requires a single --engine (ngspice or risc)".into());
    }

    let circuit = build_heavy_cancel_circuit()?;
    let need_ngspice = matches!(engine_arg, SimEngineArg::Ngspice | SimEngineArg::Both);
    let need_risc = matches!(engine_arg, SimEngineArg::RisC | SimEngineArg::Both);

    let ngspice = if need_ngspice {
        Some(build_ngspice_engine(config)?)
    } else {
        None
    };
    let risc = if need_risc {
        Some(RiscEngine::new())
    } else {
        None
    };

    let selected: Vec<EngineKind> = match engine_arg {
        SimEngineArg::Ngspice => vec![EngineKind::Ngspice],
        SimEngineArg::RisC => vec![EngineKind::RisC],
        SimEngineArg::Both => vec![EngineKind::Ngspice, EngineKind::RisC],
    };

    let mut metrics = Map::new();
    let mut progress_by_engine = Map::new();
    for kind in selected {
        for _ in 0..config.warmup {
            let _ = run_cancel_once(
                kind,
                &circuit.ir,
                &circuit.source_map,
                &circuit.analysis,
                ngspice.as_ref(),
                risc.as_ref(),
            )?;
        }

        let n = config.iterations as usize;
        let mut samples_ns = Vec::with_capacity(n);
        let mut samples_ms = Vec::with_capacity(n);
        let mut min_t1 = f64::INFINITY;
        let mut min_t2 = f64::INFINITY;
        let mut max_final_t = 0.0_f64;
        for _ in 0..n {
            let obs = run_cancel_once(
                kind,
                &circuit.ir,
                &circuit.source_map,
                &circuit.analysis,
                ngspice.as_ref(),
                risc.as_ref(),
            )?;
            min_t1 = min_t1.min(obs.t1);
            min_t2 = min_t2.min(obs.t2);
            max_final_t = max_final_t.max(obs.final_t);
            samples_ns.push(obs.cancel_ns);
            samples_ms.push(obs.cancel_ns as f64 / 1e6);
        }

        if let Some(csv_path) = config.csv.as_deref() {
            write_simple_csv(csv_path, &samples_ns)?;
        }

        let summary = Summary::from_samples(&mut samples_ms).expect("non-empty samples");
        let metric_key = if engine_arg == SimEngineArg::Both {
            format!("{}_cancel_ms", engine_name(kind))
        } else {
            "cancel_ms".to_owned()
        };
        metrics.insert(metric_key, summary.to_json());
        progress_by_engine.insert(
            engine_name(kind).to_owned(),
            json!({
                "min_t1_s": min_t1,
                "min_t2_s": min_t2,
                "max_final_t_s": max_final_t,
            }),
        );
    }

    Ok(json!({
        "schema": SCHEMA,
        "kind": "sim",
        "config": {
            "budget": "SB4",
            "script": "cancel",
            "engine": engine_arg.name(),
            "iterations": config.iterations,
            "warmup": config.warmup,
            "threshold_p99_ms": 100.0,
        },
        "environment": environment_json(),
        "orphans": 0,
        "transient_progress_s": progress_by_engine,
        "metrics": metrics,
        "reference_machine": false,
        "note": "SB4 requires the Q4 Orion reference machine; this report does not certify the gate"
    }))
}

fn write_wien_csv(path: &Path, samples: &[WienSample]) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?;
    let mut w = BufWriter::new(file);
    writeln!(
        w,
        "sample,ns,snapshot_bindings_ns,preflight_lower_ns,total_run_ns"
    )
    .map_err(|e| format!("write {}: {e}", path.display()))?;
    for (idx, s) in samples.iter().enumerate() {
        writeln!(
            w,
            "{idx},{},{},{},{}",
            s.first_sample_ns, s.snapshot_bindings_ns, s.preflight_lower_ns, s.total_run_ns
        )
        .map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    w.flush()
        .map_err(|e| format!("flush {}: {e}", path.display()))
}

fn write_simple_csv(path: &Path, samples_ns: &[u64]) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?;
    let mut w = BufWriter::new(file);
    writeln!(w, "sample,ns").map_err(|e| format!("write {}: {e}", path.display()))?;
    for (idx, &ns) in samples_ns.iter().enumerate() {
        writeln!(w, "{idx},{ns}").map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    w.flush()
        .map_err(|e| format!("flush {}: {e}", path.display()))
}

fn environment_json() -> Value {
    json!({
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "logical_cpus": std::thread::available_parallelism().map_or(0, |n| n.get()),
        "window": null,
        "round_unit": round(1.0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wien_and_heavy_cancel_fixtures_lower_cleanly() {
        let wien = load_wien_doc().expect("wien fixture loads");
        assert_eq!(wien.parts().count(), 13);
        let symbols = SymbolLibrary::builtin();
        let circuit = Circuit::build(&wien, &symbols);
        let bindings = circuit.bindings(&wien).expect("fresh bindings");
        let tran = wien_analysis();
        let probes = wien_probes();
        let mut diags = run_erc(&wien, &bindings).expect("fresh ERC");
        diags.extend(validate_probes(&wien, &bindings, &probes).expect("fresh probes"));
        assert!(!blocks_run(&diags));
        assert!(CircuitIr::lower(&wien, &bindings, &tran, &probes).is_ok());

        let circuit = build_heavy_cancel_circuit().expect("cancel circuit lowers");
        assert!(circuit.ir.devices().len() > 16);
    }

    #[test]
    fn risc_wien_and_cancel_smoke() {
        let wien_report = run(SimConfig {
            target: SimTarget::Wien(EngineKind::RisC),
            iterations: 1,
            warmup: 0,
            csv: None,
            worker_bin: None,
            lib_path: None,
        })
        .expect("RIS-C wien smoke succeeds");
        assert!(wien_report["metrics"]["first_sample_ms"]["p99"].is_number());

        let cancel_report = run(SimConfig {
            target: SimTarget::Cancel(SimEngineArg::RisC),
            iterations: 1,
            warmup: 0,
            csv: None,
            worker_bin: None,
            lib_path: None,
        })
        .expect("RIS-C cancel smoke succeeds");
        assert!(cancel_report["metrics"]["cancel_ms"]["p99"].is_number());
    }

    #[test]
    fn wait_until_active_transient_rejects_stuck_at_zero() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct StuckZeroHandle {
            cancelled: Arc<AtomicBool>,
        }

        impl SimRunHandle for StuckZeroHandle {
            fn state(&self) -> SimState {
                SimState::Running {
                    sim_time_s: 0.0,
                    progress: Some(0.0),
                }
            }

            fn pause(&self) -> Result<(), SimError> {
                Ok(())
            }

            fn resume(&self) -> Result<(), SimError> {
                Ok(())
            }

            fn cancel(&self) {
                self.cancelled.store(true, Ordering::Relaxed);
            }

            fn wait(self: Box<Self>) -> Result<omnia_sim::SimResult, SimError> {
                Err(SimError::Cancelled)
            }
        }

        let cancelled = Arc::new(AtomicBool::new(false));
        let handle = StuckZeroHandle {
            cancelled: Arc::clone(&cancelled),
        };
        let (mut tx, mut rx) = SampleRing::split();
        assert!(tx.push(Sample { t: 0.0, y: 0.0 }));

        let err =
            wait_until_active_transient(&handle, &mut rx, Duration::from_millis(30), "stuck-zero")
                .expect_err("stuck sim_time_s == 0.0 handle must be rejected");
        assert!(
            err.contains("timed out waiting for advancing positive transient progress"),
            "unexpected error message: {err}"
        );
        assert!(
            cancelled.load(Ordering::Relaxed),
            "timed-out handle should be cancelled"
        );
    }

    #[test]
    fn risc_run_cancel_once_observes_advancing_positive_samples() {
        let circuit = build_heavy_cancel_circuit().expect("cancel circuit lowers");
        let risc = RiscEngine::new();
        let obs = run_cancel_once(
            EngineKind::RisC,
            &circuit.ir,
            &circuit.source_map,
            &circuit.analysis,
            None,
            Some(&risc),
        )
        .expect("run_cancel_once observes advancing transient and interrupts");
        assert!(obs.t1 > 0.0, "expected positive t1, got {}", obs.t1);
        assert!(
            obs.t2 > obs.t1,
            "expected strictly advancing t2 > t1 (t1={}, t2={})",
            obs.t1,
            obs.t2
        );
        assert!(
            obs.final_t >= obs.t2 && obs.final_t < CANCEL_STOP_S * 0.5,
            "expected interruption well before CANCEL_STOP_S ({}), got final_t={}",
            CANCEL_STOP_S,
            obs.final_t
        );
    }
}
