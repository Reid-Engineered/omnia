//! Simulation operations for `omnia-agent` (`S4.1`, `SD8`, `SD14`, `SQ10`, `XD4`, `XD8`).
//!
//! Exposes four read-only tier-0 operations (`sim_erc`, `sim_run`, `sim_results`, `sim_measure`):
//! - `sim_erc`: runs document ERC (`omnia_sim::run_erc`) over `omnia_circuit::Circuit::bindings`
//!   and returns typed `ErcDiagnosticDto`s with canonical `NetKey`s (never raw `NetId`s or solver
//!   `NodeId`s, `XD4`).
//! - `sim_run`: runs full Run preflight (document ERC + request probe validation + lowering) and
//!   enqueues a cancellable `A3` [`StepJob`] driving `omnia-sim-ngspice` (bounded worker process,
//!   `AD7`, `SK11`/`SK12`) or `omnia-sim-risc` (`SQ10`). Never mutates the document.
//! - `sim_results`: returns a paged/decimated waveform slice or operating-point table for a
//!   completed `sim_run_id`.
//! - `sim_measure`: computes deterministic waveform and AC measurements (`vpp`, `vrms`, `vavg`,
//!   `vmin`, `vmax`, `freq`, `duty`, `rise_time`, `fall_time`, `bandwidth_3db`, `phase_margin`).

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use omnia_circuit::Circuit;
use omnia_doc::{Doc, NetId, PartId};
use omnia_sim::{
    AcSample, AcSweep, Analysis, CircuitIr, ErcCode, ErcDiagnostic, ErcSeverity, LowerError,
    ProbeSpec, Sample, SimError, SimResult, SimRunHandle, SimState, SolverOptions, SourceMap,
    Trace, TraceKind, blocks_run, emit_netlist_with, measure, run_erc, validate_probes,
};
use omnia_sim_ngspice::NgspiceEngine;
use omnia_sim_risc::RiscEngine;
use omnia_symbols::SymbolLibrary;

use crate::{
    AgentError, DEFAULT_PAGE_SIZE, ErrorKind,
    error::SimFailureKind,
    jobs::{CallContext, JobOutcome, StepJob, StepOutcome},
    read::{CURSOR_PATH, net_key_order},
    schema::{
        AcSweepName, DocId, EngineName, ErcCodeDto, ErcDiagnosticDto, ErcSeverityDto, FiniteNum,
        JobId, MeasureName, NetKey, PartRef, PinRef, Progress, SimAcSample, SimAnalysis,
        SimErcResult, SimMeasureArgs, SimMeasureEntry, SimMeasureResult, SimOpEntry, SimProbe,
        SimResultsArgs, SimResultsResult, SimRunArgs, SimSample, SimTraceKind,
    },
};

/// Sleep interval while polling a background solver handle from `StepJob::step`, keeping
/// CPU usage low while remaining responsive to cooperative cancellation (`SK11`).
const POLL_BACKOFF: Duration = Duration::from_millis(5);

/// Session record for one enqueued or completed simulation run.
#[derive(Debug)]
pub(crate) struct SimRunRecord {
    pub doc_id: DocId,
    pub engine: EngineName,
    pub kind: SimTraceKind,
    pub signal_names: Vec<String>,
    pub result: Arc<Mutex<Option<SimResult>>>,
}

/// Prepared simulation inputs after passing Run preflight (`SD8`, `SD14`).
pub(crate) struct PreparedSimRun {
    pub engine: EngineName,
    pub kind: SimTraceKind,
    pub signal_names: Vec<String>,
    pub ir: Arc<CircuitIr>,
    pub source_map: Arc<SourceMap>,
    pub analysis: Analysis,
    pub net_keys: BTreeMap<NetId, NetKey>,
    pub name_to_net_keys: BTreeMap<String, Vec<NetKey>>,
}

/// Maps every live `NetId` of `doc` to its canonical `NetKey` (`AD8`, `XD4`) and back.
fn build_net_key_maps(doc: &Doc) -> (BTreeMap<NetId, NetKey>, BTreeMap<NetKey, NetId>) {
    #[derive(Default)]
    struct Members {
        pins: Vec<PinRef>,
        wires: Vec<omnia_doc::WireId>,
        labels: Vec<omnia_doc::LabelId>,
    }

    let mut groups: BTreeMap<NetId, Members> = BTreeMap::new();
    for (id, _) in doc.parts() {
        for (index, &at) in doc.pins(id).unwrap_or_default().iter().enumerate() {
            if let Some(net) = doc.net_at(at) {
                groups.entry(net).or_default().pins.push(PinRef {
                    part: id.into(),
                    pin: u32::try_from(index).expect("pin index fits u32"),
                });
            }
        }
    }
    for (id, _) in doc.wires() {
        if let Some(net) = doc.net_of(id) {
            groups.entry(net).or_default().wires.push(id);
        }
    }
    for (id, label) in doc.labels() {
        if let Some(net) = doc.net_at(label.at) {
            groups.entry(net).or_default().labels.push(id);
        }
    }

    let mut id_to_key = BTreeMap::new();
    let mut key_to_id = BTreeMap::new();
    for (net_id, members) in groups {
        let key = if let Some(pin) = members.pins.first() {
            NetKey::Pin {
                part: pin.part,
                pin: pin.pin,
            }
        } else if let Some(&wire) = members.wires.first() {
            NetKey::Wire { wire: wire.into() }
        } else {
            let label = *members
                .labels
                .first()
                .expect("a net has at least one member");
            NetKey::Label {
                label: label.into(),
            }
        };
        id_to_key.insert(net_id, key);
        key_to_id.insert(key, net_id);
    }
    (id_to_key, key_to_id)
}

fn map_severity(severity: ErcSeverity) -> ErcSeverityDto {
    match severity {
        ErcSeverity::Error => ErcSeverityDto::Error,
        ErcSeverity::Warning => ErcSeverityDto::Warning,
        ErcSeverity::Info => ErcSeverityDto::Info,
    }
}

fn map_code(code: ErcCode) -> ErcCodeDto {
    match code {
        ErcCode::Erc001 => ErcCodeDto::Erc001,
        ErcCode::Erc002 => ErcCodeDto::Erc002,
        ErcCode::Erc003 => ErcCodeDto::Erc003,
        ErcCode::Erc004 => ErcCodeDto::Erc004,
        ErcCode::Erc005 => ErcCodeDto::Erc005,
        ErcCode::Erc006 => ErcCodeDto::Erc006,
        ErcCode::Erc008 => ErcCodeDto::Erc008,
        ErcCode::Erc009 => ErcCodeDto::Erc009,
        ErcCode::Erc010 => ErcCodeDto::Erc010,
    }
}

fn map_erc_diagnostic(
    diag: &ErcDiagnostic,
    id_to_key: &BTreeMap<NetId, NetKey>,
) -> ErcDiagnosticDto {
    let mut nets: Vec<NetKey> = diag
        .nets
        .iter()
        .filter_map(|net_id| id_to_key.get(net_id).copied())
        .collect();
    nets.sort_unstable_by_key(|k| net_key_order(*k));
    nets.dedup();
    ErcDiagnosticDto {
        severity: map_severity(diag.severity),
        code: map_code(diag.code),
        parts: diag.parts.iter().copied().map(PartRef::from).collect(),
        pin: diag.pin,
        nets,
        probe: diag.probe.clone(),
        requested_net: diag.requested_net.clone(),
        message: diag.message.clone(),
        hint: diag.hint.clone(),
    }
}

/// Runs document ERC for Run preflight (`SD8`, `SD14`). Never mutates `doc` (`AINV3`).
pub fn sim_erc(doc: &Doc, symbols: &SymbolLibrary) -> Result<SimErcResult, AgentError> {
    let circuit = Circuit::build(doc, symbols);
    let bindings = circuit
        .bindings(doc)
        .map_err(|_| AgentError::with_message(ErrorKind::Internal, "circuit bindings stale"))?;
    let raw = run_erc(doc, &bindings)
        .map_err(|_| AgentError::with_message(ErrorKind::Internal, "circuit bindings stale"))?;
    let (id_to_key, _) = build_net_key_maps(doc);
    let diagnostics = raw
        .iter()
        .map(|d| map_erc_diagnostic(d, &id_to_key))
        .collect();
    Ok(SimErcResult {
        diagnostics,
        blocks_run: blocks_run(&raw),
    })
}

fn convert_analysis(analysis: &SimAnalysis) -> Result<(Analysis, SimTraceKind), AgentError> {
    let invalid = |msg: &'static str| {
        Err(AgentError::with_message(
            ErrorKind::SimFailed {
                kind: SimFailureKind::InvalidAnalysis,
                parts: Vec::new(),
                nets: Vec::new(),
            },
            msg,
        ))
    };
    match analysis {
        SimAnalysis::Op {} => Ok((Analysis::Op, SimTraceKind::OperatingPoint)),
        SimAnalysis::Tran {
            step_s,
            stop_s,
            start_s,
            max_step_s,
            uic,
        } => {
            let step = step_s.get();
            let stop = stop_s.get();
            let start = start_s.map_or(0.0, FiniteNum::get);
            let max_step = max_step_s.map(FiniteNum::get);
            if step <= 0.0 || stop <= 0.0 || start < 0.0 || start >= stop {
                return invalid("transient analysis requires 0 <= start_s < stop_s and step_s > 0");
            }
            if max_step.is_some_and(|m| m <= 0.0) {
                return invalid("transient analysis requires max_step_s > 0");
            }
            Ok((
                Analysis::Tran {
                    step_s: step,
                    stop_s: stop,
                    start_s: start,
                    max_step_s: max_step,
                    uic: *uic,
                },
                SimTraceKind::Transient,
            ))
        }
        SimAnalysis::Ac {
            sweep,
            points,
            f_start_hz,
            f_stop_hz,
        } => {
            let f_start = f_start_hz.get();
            let f_stop = f_stop_hz.get();
            if *points == 0 || f_start <= 0.0 || f_stop < f_start {
                return invalid("AC analysis requires points >= 1 and 0 < f_start_hz <= f_stop_hz");
            }
            let sweep = match sweep {
                AcSweepName::Dec => AcSweep::Dec,
                AcSweepName::Oct => AcSweep::Oct,
                AcSweepName::Lin => AcSweep::Lin,
            };
            Ok((
                Analysis::Ac {
                    sweep,
                    points: *points,
                    f_start_hz: f_start,
                    f_stop_hz: f_stop,
                },
                SimTraceKind::Ac,
            ))
        }
        SimAnalysis::Dc {
            source,
            start,
            stop,
            step,
        } => {
            let step_val = step.get();
            if step_val == 0.0 {
                return invalid("DC sweep requires non-zero step");
            }
            Ok((
                Analysis::Dc {
                    source: PartId::from(*source),
                    start: start.get(),
                    stop: stop.get(),
                    step: step_val,
                },
                SimTraceKind::Dc,
            ))
        }
    }
}

/// Runs Run preflight (document ERC + request probe validation + lowering + engine availability
/// check) synchronously before enqueueing a `sim_run` job (`SD8`, `SD14`, `SQ10`).
pub(crate) fn prepare_sim_run(
    doc: &Doc,
    symbols: &SymbolLibrary,
    args: &SimRunArgs,
) -> Result<PreparedSimRun, AgentError> {
    let engine = args.engine.unwrap_or(EngineName::Ngspice);
    let circuit = Circuit::build(doc, symbols);
    let bindings = circuit
        .bindings(doc)
        .map_err(|_| AgentError::with_message(ErrorKind::Internal, "circuit bindings stale"))?;
    let (id_to_key, key_to_id) = build_net_key_maps(doc);

    let mut raw_diags = run_erc(doc, &bindings)
        .map_err(|_| AgentError::with_message(ErrorKind::Internal, "circuit bindings stale"))?;

    let mut probes = Vec::with_capacity(args.probes.len());
    let mut extra_probe_diags = Vec::new();
    for probe in &args.probes {
        match probe {
            SimProbe::NetVoltage { name, net } => {
                probes.push(ProbeSpec::net_voltage(name.clone(), net.clone()));
            }
            SimProbe::NetKeyVoltage { name, net } => {
                if let Some(&net_id) = key_to_id.get(net) {
                    probes.push(ProbeSpec::net_id_voltage(name.clone(), net_id));
                } else {
                    extra_probe_diags.push(ErcDiagnosticDto {
                        severity: ErcSeverityDto::Error,
                        code: ErcCodeDto::Erc005,
                        parts: Vec::new(),
                        pin: None,
                        nets: vec![*net],
                        probe: Some(name.clone()),
                        requested_net: None,
                        message: "Probe references a net key not present in the document"
                            .to_owned(),
                        hint: Some(
                            "Read `omnia_nets` for the current canonical net keys.".to_owned(),
                        ),
                    });
                }
            }
            SimProbe::DiffVoltage { name, pos, neg } => {
                probes.push(ProbeSpec::diff_voltage(
                    name.clone(),
                    pos.clone(),
                    neg.clone(),
                ));
            }
            SimProbe::BranchCurrent { name, part } => {
                probes.push(ProbeSpec::branch_current(name.clone(), PartId::from(*part)));
            }
        }
    }

    let probe_diags = validate_probes(doc, &bindings, &probes)
        .map_err(|_| AgentError::with_message(ErrorKind::Internal, "circuit bindings stale"))?;
    raw_diags.extend(probe_diags);

    let mut diagnostics: Vec<ErcDiagnosticDto> = raw_diags
        .iter()
        .map(|d| map_erc_diagnostic(d, &id_to_key))
        .collect();
    diagnostics.extend(extra_probe_diags);

    if diagnostics
        .iter()
        .any(|d| d.severity == ErcSeverityDto::Error)
    {
        return Err(AgentError::new(ErrorKind::SimErcFailed { diagnostics }));
    }

    let (analysis, kind) = convert_analysis(&args.analysis)?;

    let (ir, source_map) =
        CircuitIr::lower(doc, &bindings, &analysis, &probes).map_err(map_lower_error)?;
    let lowered_analysis = ir
        .resolve_analysis(&analysis, &source_map)
        .map_err(map_lower_error)?;
    emit_netlist_with(&ir, &lowered_analysis, &SolverOptions::INTERACTIVE).map_err(|_| {
        AgentError::new(ErrorKind::SimFailed {
            kind: SimFailureKind::InvalidAnalysis,
            parts: Vec::new(),
            nets: Vec::new(),
        })
    })?;

    if engine == EngineName::Ngspice && NgspiceEngine::new().resolve_paths().is_err() {
        return Err(AgentError::new(ErrorKind::SimEngineUnavailable { engine }));
    }

    let mut signal_names: Vec<String> = probes.iter().map(|p| p.name.clone()).collect();
    signal_names.sort();

    let mut name_to_net_keys: BTreeMap<String, Vec<NetKey>> = BTreeMap::new();
    for (_, label) in doc.labels() {
        if let Some(net_id) = doc.net_at(label.at)
            && let Some(&key) = id_to_key.get(&net_id)
        {
            let entry = name_to_net_keys
                .entry(omnia_sim::fold_ascii_name(&label.text))
                .or_default();
            if !entry.contains(&key) {
                entry.push(key);
            }
        }
    }

    Ok(PreparedSimRun {
        engine,
        kind,
        signal_names,
        ir: Arc::new(ir),
        source_map: Arc::new(source_map),
        analysis,
        net_keys: id_to_key,
        name_to_net_keys,
    })
}

fn map_lower_error(err: LowerError) -> AgentError {
    match err {
        LowerError::InvalidAnalysis { .. } => AgentError::new(ErrorKind::SimFailed {
            kind: SimFailureKind::InvalidAnalysis,
            parts: Vec::new(),
            nets: Vec::new(),
        }),
        _ => AgentError::new(ErrorKind::SimFailed {
            kind: SimFailureKind::LowerError,
            parts: Vec::new(),
            nets: Vec::new(),
        }),
    }
}

fn map_sim_error(
    err: SimError,
    engine: EngineName,
    net_keys: &BTreeMap<NetId, NetKey>,
    name_to_net_keys: &BTreeMap<String, Vec<NetKey>>,
) -> AgentError {
    let collect_attrs = |nodes: &[omnia_sim::SimNodeDiagnostic]| {
        let mut parts = BTreeSet::new();
        let mut nets = BTreeSet::new();
        for node in nodes {
            for &part in &node.parts {
                parts.insert(PartRef::from(part));
            }
            for net_name in &node.nets {
                let folded = omnia_sim::fold_ascii_name(net_name);
                if let Some(keys) = name_to_net_keys.get(&folded) {
                    for &key in keys {
                        nets.insert(key);
                    }
                }
            }
        }
        let parts: Vec<PartRef> = parts.into_iter().collect();
        let mut nets: Vec<NetKey> = nets.into_iter().collect();
        nets.sort_unstable_by_key(|k| net_key_order(*k));
        (parts, nets)
    };

    match err {
        SimError::ErcFailed(diags) => AgentError::new(ErrorKind::SimErcFailed {
            diagnostics: diags
                .iter()
                .map(|d| map_erc_diagnostic(d, net_keys))
                .collect(),
        }),
        SimError::SingularMatrix { nodes } => {
            let (parts, nets) = collect_attrs(&nodes);
            AgentError::new(ErrorKind::SimFailed {
                kind: SimFailureKind::SingularMatrix,
                parts,
                nets,
            })
        }
        SimError::NoConvergence { nodes, .. } => {
            let (parts, nets) = collect_attrs(&nodes);
            AgentError::new(ErrorKind::SimFailed {
                kind: SimFailureKind::NoConvergence,
                parts,
                nets,
            })
        }
        SimError::TimestepTooSmall { .. } => AgentError::new(ErrorKind::SimFailed {
            kind: SimFailureKind::TimestepTooSmall,
            parts: Vec::new(),
            nets: Vec::new(),
        }),
        SimError::WorkerCrashed => AgentError::new(ErrorKind::SimFailed {
            kind: SimFailureKind::WorkerCrashed,
            parts: Vec::new(),
            nets: Vec::new(),
        }),
        SimError::Cancelled => AgentError::new(ErrorKind::Cancelled),
        SimError::ResultCapReached => AgentError::new(ErrorKind::SimFailed {
            kind: SimFailureKind::ResultCapReached,
            parts: Vec::new(),
            nets: Vec::new(),
        }),
        SimError::EngineUnavailable => AgentError::new(ErrorKind::SimEngineUnavailable { engine }),
        SimError::MissingSignal { .. } | SimError::InvalidRequest(_) => {
            AgentError::new(ErrorKind::SimFailed {
                kind: SimFailureKind::InvalidAnalysis,
                parts: Vec::new(),
                nets: Vec::new(),
            })
        }
    }
}

/// Validates that every stored sample value in `result` is finite (`SD14`, `AINV5`).
fn verify_result_finite(result: &SimResult, signal_names: &[String]) -> Result<(), AgentError> {
    for name in signal_names {
        let trace = result.trace(name).map_err(|_| {
            AgentError::with_message(ErrorKind::Internal, "simulation trace missing from result")
        })?;
        match trace {
            Trace::Real(_, samples) => {
                for s in samples {
                    if !s.t.is_finite() || !s.y.is_finite() {
                        return Err(AgentError::with_message(
                            ErrorKind::SimFailed {
                                kind: SimFailureKind::NoConvergence,
                                parts: Vec::new(),
                                nets: Vec::new(),
                            },
                            "simulation produced non-finite sample (NaN/Inf)",
                        ));
                    }
                }
            }
            Trace::Ac(samples) => {
                for s in samples {
                    if !s.hz.is_finite() || !s.magnitude.is_finite() || !s.phase_deg.is_finite() {
                        return Err(AgentError::with_message(
                            ErrorKind::SimFailed {
                                kind: SimFailureKind::NoConvergence,
                                parts: Vec::new(),
                                nets: Vec::new(),
                            },
                            "simulation produced non-finite AC sample (NaN/Inf)",
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

type StartFn = Box<dyn FnOnce() -> Result<Box<dyn SimRunHandle>, SimError> + Send>;

/// Tracks in-flight `EngineName::Ngspice` `sim-start` threads on [`crate::AgentService`] so
/// `AgentService::drop` (e.g., on MCP/JSON-lines EOF) can join bounded startup handshakes and
/// guarantee zero orphaned `omnia-ngspice-worker` subprocesses (`SINV5`, `SK11`).
///
/// Detached in-process `RIS-C` cleanup threads are intentionally never tracked here.
#[derive(Clone, Default)]
pub(crate) struct NgspiceStartupTracker {
    handles: Arc<Mutex<Vec<thread::JoinHandle<()>>>>,
}

impl fmt::Debug for NgspiceStartupTracker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.handles.lock().map(|h| h.len()).unwrap_or(0);
        f.debug_struct("NgspiceStartupTracker")
            .field("in_flight", &count)
            .finish()
    }
}

impl NgspiceStartupTracker {
    fn take_finished(handles: &mut Vec<thread::JoinHandle<()>>) -> Vec<thread::JoinHandle<()>> {
        let mut finished = Vec::new();
        let mut i = 0;
        while i < handles.len() {
            if handles[i].is_finished() {
                finished.push(handles.swap_remove(i));
            } else {
                i += 1;
            }
        }
        finished
    }

    /// Prunes already-finished startup threads so the tracker stays bounded over long sessions.
    pub(crate) fn prune_finished(&self) {
        let finished = {
            let mut guard = self.handles.lock().unwrap_or_else(|e| e.into_inner());
            Self::take_finished(&mut guard)
        };
        for handle in finished {
            let _ = handle.join();
        }
    }

    /// Records a newly spawned `ngspice` startup thread after pruning finished entries.
    pub(crate) fn track(&self, join_handle: thread::JoinHandle<()>) {
        let finished = {
            let mut guard = self.handles.lock().unwrap_or_else(|e| e.into_inner());
            let finished = Self::take_finished(&mut guard);
            guard.push(join_handle);
            finished
        };
        for handle in finished {
            let _ = handle.join();
        }
    }

    /// Joins every tracked in-flight `ngspice` startup thread on `AgentService::drop`.
    pub(crate) fn join_all(&self) {
        let pending = {
            let mut guard = self.handles.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        for handle in pending {
            let _ = handle.join();
        }
    }
}

/// Serialized handoff state between a `sim-start` thread and the dispatch loop.
///
/// Using a single mutex-protected state machine eliminates any race between the starter
/// publishing a handle and dispatch cancelling/dropping the job: every `Ok(handle)` is
/// guaranteed to pass through [`cancel_and_release_handle`] if cancelled, never dropped inline
/// on the dispatch thread.
enum StartupSlot {
    /// Starter thread has not published a result yet.
    Pending,
    /// Starter thread completed and published its result.
    Ready(Result<Box<dyn SimRunHandle>, SimError>),
    /// Starter thread exited abnormally without publishing a result.
    Disconnected,
    /// Job was cancelled or dropped before taking the handle; starter owns cleanup if still in flight.
    Cancelled,
    /// Dispatch consumed the published result.
    Taken,
}

struct StartupPanicGuard(Option<Arc<Mutex<StartupSlot>>>);

impl Drop for StartupPanicGuard {
    fn drop(&mut self) {
        if let Some(slot) = self.0.take() {
            let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(*guard, StartupSlot::Pending) {
                *guard = StartupSlot::Disconnected;
            }
        }
    }
}

enum JobPhaseState {
    Pending(Option<StartFn>),
    Starting {
        slot: Arc<Mutex<StartupSlot>>,
        risc_reaper: Option<mpsc::Sender<Box<dyn SimRunHandle>>>,
    },
    Running {
        handle: Box<dyn SimRunHandle>,
        risc_reaper: Option<mpsc::Sender<Box<dyn SimRunHandle>>>,
    },
    Done,
}

/// Cancels `handle` and releases it without blocking the dispatch loop or spawning threads on
/// cancellation (`S4.1`, `SK11`, `SINV5`).
///
/// For `EngineName::Ngspice` (and already-terminal `RIS-C` handles), drops synchronously so
/// `omnia-ngspice-worker` reaping completes immediately with zero orphans. For still-running
/// `EngineName::Risc` handles, hands drop off to the pre-established per-run `sim-start` reaper
/// thread over `risc_reaper` because `omnia-sim-risc` runs synchronous `risc-c` AC/DC sweeps and
/// joins inside `RiscRunHandle::drop`.
fn cancel_and_release_handle(
    engine: EngineName,
    handle: Box<dyn SimRunHandle>,
    risc_reaper: Option<mpsc::Sender<Box<dyn SimRunHandle>>>,
) {
    handle.cancel();
    if engine == EngineName::Risc
        && !matches!(handle.state(), SimState::Completed | SimState::Failed(_))
        && let Some(reaper) = risc_reaper
    {
        let _ = reaper.send(handle);
        return;
    }
    drop(handle);
}

/// Cancellable `A3` [`StepJob`] driving an out-of-process `ngspice` worker or in-process
/// `RIS-C` simulation run (`SD14`, `SQ10`, `SK11`).
///
/// Startup (`start_with_source_map`) runs on a dedicated thread synchronized through a single
/// [`StartupSlot`] mutex so a slow or stalled worker handshake never blocks MCP/JSON-lines
/// dispatch. Dropping or cancelling while `Starting` or `Running` signals cancellation
/// immediately without stalling the caller, routes every cancelled handle through
/// [`cancel_and_release_handle`], and tracks in-flight `ngspice` startup threads on
/// [`NgspiceStartupTracker`] so `AgentService::drop` reaps them cleanly on EOF (`SINV5`).
pub(crate) struct SimRunJob {
    engine: EngineName,
    signal_names: Vec<String>,
    net_keys: BTreeMap<NetId, NetKey>,
    name_to_net_keys: BTreeMap<String, Vec<NetKey>>,
    result_slot: Arc<Mutex<Option<SimResult>>>,
    ngspice_startups: NgspiceStartupTracker,
    state: JobPhaseState,
    last_percent: Option<u64>,
}

impl SimRunJob {
    pub(crate) fn new(
        prepared: PreparedSimRun,
        result_slot: Arc<Mutex<Option<SimResult>>>,
        ngspice_startups: NgspiceStartupTracker,
    ) -> Self {
        let engine = prepared.engine;
        let signal_names = prepared.signal_names.clone();
        let net_keys = prepared.net_keys.clone();
        let name_to_net_keys = prepared.name_to_net_keys.clone();
        let starter: StartFn = Box::new(move || match prepared.engine {
            EngineName::Ngspice => NgspiceEngine::new().start_with_source_map(
                prepared.ir,
                prepared.source_map,
                prepared.analysis,
                Vec::new(),
                Vec::new(),
            ),
            EngineName::Risc => RiscEngine::new().start_with_source_map(
                prepared.ir,
                prepared.source_map,
                prepared.analysis,
                Vec::new(),
                Vec::new(),
            ),
        });
        Self {
            engine,
            signal_names,
            net_keys,
            name_to_net_keys,
            result_slot,
            ngspice_startups,
            state: JobPhaseState::Pending(Some(starter)),
            last_percent: None,
        }
    }

    #[cfg(test)]
    fn with_starter(
        engine: EngineName,
        signal_names: Vec<String>,
        result_slot: Arc<Mutex<Option<SimResult>>>,
        starter: StartFn,
    ) -> Self {
        Self::with_starter_tracked(
            engine,
            signal_names,
            result_slot,
            NgspiceStartupTracker::default(),
            starter,
        )
    }

    #[cfg(test)]
    fn with_starter_tracked(
        engine: EngineName,
        signal_names: Vec<String>,
        result_slot: Arc<Mutex<Option<SimResult>>>,
        ngspice_startups: NgspiceStartupTracker,
        starter: StartFn,
    ) -> Self {
        Self {
            engine,
            signal_names,
            net_keys: BTreeMap::new(),
            name_to_net_keys: BTreeMap::new(),
            result_slot,
            ngspice_startups,
            state: JobPhaseState::Pending(Some(starter)),
            last_percent: None,
        }
    }

    fn cancel_active(&mut self) {
        match std::mem::replace(&mut self.state, JobPhaseState::Done) {
            JobPhaseState::Pending(_) | JobPhaseState::Done => {}
            JobPhaseState::Starting { slot, risc_reaper } => {
                let prev = {
                    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                    std::mem::replace(&mut *guard, StartupSlot::Cancelled)
                };
                if let StartupSlot::Ready(Ok(handle)) = prev {
                    cancel_and_release_handle(self.engine, handle, risc_reaper);
                }
            }
            JobPhaseState::Running {
                handle,
                risc_reaper,
            } => {
                cancel_and_release_handle(self.engine, handle, risc_reaper);
            }
        }
    }
}

impl Drop for SimRunJob {
    fn drop(&mut self) {
        self.cancel_active();
    }
}

impl StepJob for SimRunJob {
    fn step(&mut self, cx: &mut CallContext<'_>) -> Result<StepOutcome, AgentError> {
        if cx.is_cancelled() {
            self.cancel_active();
            return Err(AgentError::new(ErrorKind::Cancelled));
        }

        match &mut self.state {
            JobPhaseState::Pending(slot_fn) => {
                let starter = slot_fn.take().ok_or_else(|| {
                    AgentError::with_message(ErrorKind::Internal, "sim job spent")
                })?;
                let slot = Arc::new(Mutex::new(StartupSlot::Pending));
                let thread_slot = Arc::clone(&slot);
                let (reap_tx, reap_rx) = if self.engine == EngineName::Risc {
                    let (tx, rx) = mpsc::channel::<Box<dyn SimRunHandle>>();
                    (Some(tx), Some(rx))
                } else {
                    (None, None)
                };
                let join_handle = thread::Builder::new()
                    .name("sim-start".into())
                    .spawn(move || {
                        let mut panic_guard = StartupPanicGuard(Some(Arc::clone(&thread_slot)));
                        {
                            let guard = thread_slot.lock().unwrap_or_else(|e| e.into_inner());
                            if !matches!(*guard, StartupSlot::Pending) {
                                panic_guard.0 = None;
                                return;
                            }
                        }
                        let result = starter();
                        let (published_ok, cancelled_handle) = {
                            let mut guard = thread_slot.lock().unwrap_or_else(|e| e.into_inner());
                            panic_guard.0 = None;
                            if matches!(*guard, StartupSlot::Pending) {
                                let ok = result.is_ok();
                                *guard = StartupSlot::Ready(result);
                                (ok, None)
                            } else {
                                (false, result.ok())
                            }
                        };
                        if let Some(handle) = cancelled_handle {
                            // Already off the dispatch thread: cancel and drop directly without
                            // spawning another thread.
                            handle.cancel();
                            drop(handle);
                            return;
                        }
                        if published_ok
                            && let Some(rx) = reap_rx
                            && let Ok(handle) = rx.recv()
                        {
                            drop(handle);
                        }
                    })
                    .map_err(|_| {
                        AgentError::with_message(
                            ErrorKind::Internal,
                            "failed to spawn simulation startup thread",
                        )
                    })?;
                if self.engine == EngineName::Ngspice {
                    self.ngspice_startups.track(join_handle);
                }
                self.state = JobPhaseState::Starting {
                    slot,
                    risc_reaper: reap_tx,
                };
                self.last_percent = Some(0);
                cx.report(Progress::new(0, Some(100), "percent").with_message("starting"));
                Ok(StepOutcome::Continue)
            }
            JobPhaseState::Starting { slot, risc_reaper } => {
                let taken = {
                    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                    match *guard {
                        StartupSlot::Pending => None,
                        StartupSlot::Ready(_)
                        | StartupSlot::Disconnected
                        | StartupSlot::Cancelled
                        | StartupSlot::Taken => {
                            Some(std::mem::replace(&mut *guard, StartupSlot::Taken))
                        }
                    }
                };
                match taken {
                    None => {
                        thread::sleep(POLL_BACKOFF);
                        Ok(StepOutcome::Continue)
                    }
                    Some(StartupSlot::Ready(Ok(handle))) => {
                        let risc_reaper = risc_reaper.take();
                        self.ngspice_startups.prune_finished();
                        self.state = JobPhaseState::Running {
                            handle,
                            risc_reaper,
                        };
                        self.last_percent = Some(0);
                        cx.report(Progress::new(0, Some(100), "percent").with_message("running"));
                        Ok(StepOutcome::Continue)
                    }
                    Some(StartupSlot::Ready(Err(sim_err))) => {
                        self.ngspice_startups.prune_finished();
                        self.state = JobPhaseState::Done;
                        Err(map_sim_error(
                            sim_err,
                            self.engine,
                            &self.net_keys,
                            &self.name_to_net_keys,
                        ))
                    }
                    Some(StartupSlot::Disconnected) => {
                        self.ngspice_startups.prune_finished();
                        self.state = JobPhaseState::Done;
                        Err(AgentError::with_message(
                            ErrorKind::SimFailed {
                                kind: SimFailureKind::WorkerCrashed,
                                parts: Vec::new(),
                                nets: Vec::new(),
                            },
                            "simulation startup thread terminated unexpectedly",
                        ))
                    }
                    Some(StartupSlot::Cancelled | StartupSlot::Taken | StartupSlot::Pending) => {
                        self.state = JobPhaseState::Done;
                        Err(AgentError::new(ErrorKind::Cancelled))
                    }
                }
            }
            JobPhaseState::Running { handle, .. } => match handle.state() {
                SimState::Completed | SimState::Failed(_) => {
                    let JobPhaseState::Running {
                        handle,
                        risc_reaper,
                    } = std::mem::replace(&mut self.state, JobPhaseState::Done)
                    else {
                        unreachable!();
                    };
                    if cx.is_cancelled() {
                        cancel_and_release_handle(self.engine, handle, risc_reaper);
                        return Err(AgentError::new(ErrorKind::Cancelled));
                    }
                    // Release the per-run RIS-C reaper channel before waiting so `sim-start` exits
                    // promptly on normal completion.
                    drop(risc_reaper);
                    let sim_result = handle.wait().map_err(|e| {
                        map_sim_error(e, self.engine, &self.net_keys, &self.name_to_net_keys)
                    })?;
                    verify_result_finite(&sim_result, &self.signal_names)?;
                    *self
                        .result_slot
                        .lock()
                        .expect("sim result mutex not poisoned") = Some(sim_result);
                    self.last_percent = Some(100);
                    cx.report(Progress::new(100, Some(100), "percent").with_message("completed"));
                    Ok(StepOutcome::Finish(JobOutcome::ReadOnly))
                }
                SimState::Idle | SimState::Running { .. } | SimState::Paused { .. } => {
                    if let SimState::Running {
                        progress: Some(frac),
                        ..
                    } = handle.state()
                        && frac.is_finite()
                    {
                        let pct = ((frac.clamp(0.0, 1.0) * 100.0).round() as u64).min(99);
                        if self.last_percent.is_none_or(|prev| pct > prev) {
                            self.last_percent = Some(pct);
                            cx.report(
                                Progress::new(pct, Some(100), "percent").with_message("running"),
                            );
                        }
                    }
                    thread::sleep(POLL_BACKOFF);
                    Ok(StepOutcome::Continue)
                }
            },
            JobPhaseState::Done => Err(AgentError::with_message(
                ErrorKind::Internal,
                "sim job already completed",
            )),
        }
    }
}

/// Parses a canonical decimal page offset cursor (`"0"`, `"500"`, ...).
fn parse_cursor(cursor: Option<&str>) -> Result<usize, AgentError> {
    let Some(raw) = cursor else {
        return Ok(0);
    };
    let canonical = !raw.is_empty()
        && raw.bytes().all(|b| b.is_ascii_digit())
        && (raw == "0" || !raw.starts_with('0'));
    if !canonical {
        return Err(AgentError::with_message(
            ErrorKind::SchemaViolation {
                path: CURSOR_PATH.to_owned(),
            },
            "cursor must be a canonical non-negative integer offset",
        ));
    }
    raw.parse::<usize>().map_err(|_| {
        AgentError::with_message(
            ErrorKind::SchemaViolation {
                path: CURSOR_PATH.to_owned(),
            },
            "cursor offset out of range",
        )
    })
}

fn finite_or_err(value: f64) -> Result<FiniteNum, AgentError> {
    FiniteNum::new(value).ok_or_else(|| {
        AgentError::with_message(
            ErrorKind::SimFailed {
                kind: SimFailureKind::NoConvergence,
                parts: Vec::new(),
                nets: Vec::new(),
            },
            "simulation result contains non-finite value (NaN/Inf)",
        )
    })
}

/// Reads a paged/decimated waveform slice or operating-point table (`SD14`, `AINV5`).
pub(crate) fn sim_results(
    sim_run_id: JobId,
    record: &SimRunRecord,
    result: &SimResult,
    args: &SimResultsArgs,
) -> Result<SimResultsResult, AgentError> {
    let offset = parse_cursor(args.cursor.as_deref())?;
    let limit = usize::try_from(args.limit.unwrap_or(DEFAULT_PAGE_SIZE)).unwrap_or(usize::MAX);
    let stride = usize::try_from(args.stride.unwrap_or(1))
        .unwrap_or(1)
        .max(1);

    if record.kind == SimTraceKind::OperatingPoint && args.signal.is_none() {
        let mut rows = Vec::with_capacity(record.signal_names.len());
        for name in &record.signal_names {
            if let Ok(Trace::Real(TraceKind::OperatingPoint, samples)) = result.trace(name)
                && let Some(first) = samples.first()
            {
                rows.push(SimOpEntry {
                    signal: name.clone(),
                    value: finite_or_err(first.y)?,
                });
            }
        }
        let total = rows.len();
        let page: Vec<SimOpEntry> = rows.into_iter().skip(offset).take(limit).collect();
        let next_cursor = (offset.saturating_add(page.len()) < total)
            .then(|| offset.saturating_add(page.len()).to_string());
        return Ok(SimResultsResult {
            sim_run_id,
            engine: record.engine,
            kind: record.kind,
            signals: record.signal_names.clone(),
            signal: None,
            operating_point: page,
            samples: Vec::new(),
            ac_samples: Vec::new(),
            total: u64::try_from(total).unwrap_or(u64::MAX),
            next_cursor,
        });
    }

    let selected = match args.signal.as_deref() {
        Some(name) => {
            if !record.signal_names.iter().any(|s| s == name) {
                return Err(AgentError::new(ErrorKind::SimSignalNotFound { sim_run_id }));
            }
            Some(name)
        }
        None => record.signal_names.first().map(String::as_str),
    };

    let Some(signal) = selected else {
        return Ok(SimResultsResult {
            sim_run_id,
            engine: record.engine,
            kind: record.kind,
            signals: record.signal_names.clone(),
            signal: None,
            operating_point: Vec::new(),
            samples: Vec::new(),
            ac_samples: Vec::new(),
            total: 0,
            next_cursor: None,
        });
    };

    let trace = result
        .trace(signal)
        .map_err(|_| AgentError::new(ErrorKind::SimSignalNotFound { sim_run_id }))?;

    match trace {
        Trace::Real(_, samples) => {
            let total_strided = if samples.is_empty() {
                0
            } else {
                1 + (samples.len() - 1) / stride
            };
            let mut page = Vec::new();
            for s in samples.iter().step_by(stride).skip(offset).take(limit) {
                page.push(SimSample {
                    x: finite_or_err(s.t)?,
                    y: finite_or_err(s.y)?,
                });
            }
            let next_cursor = (offset.saturating_add(page.len()) < total_strided)
                .then(|| offset.saturating_add(page.len()).to_string());
            Ok(SimResultsResult {
                sim_run_id,
                engine: record.engine,
                kind: record.kind,
                signals: record.signal_names.clone(),
                signal: Some(signal.to_owned()),
                operating_point: Vec::new(),
                samples: page,
                ac_samples: Vec::new(),
                total: u64::try_from(total_strided).unwrap_or(u64::MAX),
                next_cursor,
            })
        }
        Trace::Ac(ac_samples) => {
            let total_strided = if ac_samples.is_empty() {
                0
            } else {
                1 + (ac_samples.len() - 1) / stride
            };
            let mut page = Vec::new();
            for s in ac_samples.iter().step_by(stride).skip(offset).take(limit) {
                page.push(SimAcSample {
                    hz: finite_or_err(s.hz)?,
                    magnitude: finite_or_err(s.magnitude)?,
                    phase_deg: finite_or_err(s.phase_deg)?,
                });
            }
            let next_cursor = (offset.saturating_add(page.len()) < total_strided)
                .then(|| offset.saturating_add(page.len()).to_string());
            Ok(SimResultsResult {
                sim_run_id,
                engine: record.engine,
                kind: record.kind,
                signals: record.signal_names.clone(),
                signal: Some(signal.to_owned()),
                operating_point: Vec::new(),
                samples: Vec::new(),
                ac_samples: page,
                total: u64::try_from(total_strided).unwrap_or(u64::MAX),
                next_cursor,
            })
        }
    }
}

fn slice_real_window(
    samples: &[Sample],
    t_start: Option<FiniteNum>,
    t_stop: Option<FiniteNum>,
) -> Vec<Sample> {
    let lo = t_start.map_or(f64::NEG_INFINITY, FiniteNum::get);
    let hi = t_stop.map_or(f64::INFINITY, FiniteNum::get);
    samples
        .iter()
        .copied()
        .filter(|s| s.t >= lo && s.t <= hi)
        .collect()
}

fn slice_ac_window(
    samples: &[AcSample],
    t_start: Option<FiniteNum>,
    t_stop: Option<FiniteNum>,
) -> Vec<AcSample> {
    let lo = t_start.map_or(f64::NEG_INFINITY, FiniteNum::get);
    let hi = t_stop.map_or(f64::INFINITY, FiniteNum::get);
    samples
        .iter()
        .copied()
        .filter(|s| s.hz >= lo && s.hz <= hi)
        .collect()
}

fn vmin(samples: &[Sample]) -> Option<f64> {
    let first = samples.first()?;
    let mut low = first.y;
    for s in samples {
        if !s.t.is_finite() || !s.y.is_finite() {
            return None;
        }
        low = low.min(s.y);
    }
    low.is_finite().then_some(low)
}

fn vmax(samples: &[Sample]) -> Option<f64> {
    let first = samples.first()?;
    let mut high = first.y;
    for s in samples {
        if !s.t.is_finite() || !s.y.is_finite() {
            return None;
        }
        high = high.max(s.y);
    }
    high.is_finite().then_some(high)
}

/// First complete falling 90%-to-10% transition in seconds (exact mirror of
/// `omnia_sim::measure::rise_time`, `SD14`).
fn fall_time(samples: &[Sample]) -> Option<f64> {
    let low = vmin(samples)?;
    let high = vmax(samples)?;
    if samples.windows(2).any(|p| p[0].t > p[1].t) {
        return None;
    }
    let span = samples.last()?.t - samples.first()?.t;
    if !span.is_finite() || span <= 0.0 {
        return None;
    }
    let lower = low * 0.9 + high * 0.1;
    let upper = low * 0.1 + high * 0.9;
    if lower >= upper {
        return None;
    }
    let falling = |a: Sample, b: Sample, level: f64| a.y > level && b.y <= level;
    let crossing = |a: Sample, b: Sample, level: f64| {
        let span_y = b.y - a.y;
        let frac = if span_y.is_finite() {
            (level - a.y) / span_y
        } else {
            (level * 0.5 - a.y * 0.5) / (b.y * 0.5 - a.y * 0.5)
        };
        a.t + frac * (b.t - a.t)
    };
    let mut start = None;
    for pair in samples.windows(2) {
        let [a, b] = [pair[0], pair[1]];
        if b.y > upper {
            start = None;
        } else if falling(a, b, upper) {
            start = Some(crossing(a, b, upper));
        }
        if falling(a, b, lower)
            && let Some(start) = start
        {
            let dt = crossing(a, b, lower) - start;
            return dt.is_finite().then_some(dt);
        }
    }
    None
}

/// Computes deterministic measurements on a probed signal of a completed run (`SD14`, `AINV5`).
pub(crate) fn sim_measure(
    sim_run_id: JobId,
    result: &SimResult,
    args: &SimMeasureArgs,
) -> Result<SimMeasureResult, AgentError> {
    if let (Some(lo), Some(hi)) = (args.t_start, args.t_stop)
        && lo.get() > hi.get()
    {
        return Err(AgentError::with_message(
            ErrorKind::SchemaViolation {
                path: "/params".to_owned(),
            },
            "t_start must be <= t_stop",
        ));
    }

    let trace = result
        .trace(&args.signal)
        .map_err(|_| AgentError::new(ErrorKind::SimSignalNotFound { sim_run_id }))?;

    let measures = match trace {
        Trace::Real(kind, samples) => {
            let owned;
            let slice: &[Sample] = if args.t_start.is_some() || args.t_stop.is_some() {
                owned = slice_real_window(samples, args.t_start, args.t_stop);
                &owned
            } else {
                samples
            };
            // Temporal waveform measures are meaningful only for time-domain transient traces;
            // DC sweeps and operating points do not have a time axis.
            let is_transient = *kind == TraceKind::Transient;
            args.measures
                .iter()
                .map(|&name| {
                    let raw = match name {
                        MeasureName::Vpp => measure::vpp(slice),
                        MeasureName::Vrms => measure::vrms(slice),
                        MeasureName::Vavg => measure::vavg(slice),
                        MeasureName::Vmin => vmin(slice),
                        MeasureName::Vmax => vmax(slice),
                        MeasureName::Freq if is_transient => measure::freq(slice),
                        MeasureName::Duty if is_transient => measure::duty(slice),
                        MeasureName::RiseTime if is_transient => measure::rise_time(slice),
                        MeasureName::FallTime if is_transient => fall_time(slice),
                        MeasureName::Freq
                        | MeasureName::Duty
                        | MeasureName::RiseTime
                        | MeasureName::FallTime
                        | MeasureName::Bandwidth3db
                        | MeasureName::PhaseMargin => None,
                    };
                    SimMeasureEntry {
                        name,
                        value: raw.and_then(FiniteNum::new),
                    }
                })
                .collect()
        }
        Trace::Ac(samples) => {
            let owned;
            let slice: &[AcSample] = if args.t_start.is_some() || args.t_stop.is_some() {
                owned = slice_ac_window(samples, args.t_start, args.t_stop);
                &owned
            } else {
                samples
            };
            args.measures
                .iter()
                .map(|&name| {
                    let raw = match name {
                        MeasureName::Bandwidth3db => measure::bandwidth_3db(slice),
                        MeasureName::PhaseMargin => measure::phase_margin(slice),
                        MeasureName::Vpp
                        | MeasureName::Vrms
                        | MeasureName::Vavg
                        | MeasureName::Vmin
                        | MeasureName::Vmax
                        | MeasureName::Freq
                        | MeasureName::Duty
                        | MeasureName::RiseTime
                        | MeasureName::FallTime => None,
                    };
                    SimMeasureEntry {
                        name,
                        value: raw.and_then(FiniteNum::new),
                    }
                })
                .collect()
        }
    };

    Ok(SimMeasureResult {
        sim_run_id,
        signal: args.signal.clone(),
        measures,
    })
}

#[cfg(test)]
mod tests {
    use std::{
        f64::consts::PI,
        sync::atomic::{AtomicBool, Ordering},
    };

    use omnia_doc::{Command, Doc, ItemId, Label, Orient, PIN_LATTICE_NM, Pt};
    use omnia_parts::Catalog;

    use super::*;
    use crate::{
        AgentService, CancelToken, ErrorCode, NoopProgress, OpName, Output, Request, Response,
        schema::{JobPhase, Operation, SimErcArgs},
    };

    const L: i32 = PIN_LATTICE_NM;

    fn pt(x: i32, y: i32) -> Pt {
        Pt::new(x * L, y * L).expect("valid pt")
    }

    /// Builds a modelled RC low-pass filter (`V1` sine 1 kHz + AC 1V, `R1 = 1k`,
    /// `C1 = 159.15494309n` -> f_3dB = 1000 Hz, grounded with `GND`).
    fn build_rc_filter_doc() -> Doc {
        let catalog = Catalog::builtin();
        let mut doc = Doc::new();

        // Place V1 (default 1V AC + 1V 1kHz sine), R1 (1k), C1 (159.15494309n), GND.
        let v1_change = doc
            .apply(
                catalog
                    .place_command("omnia:vsource-ac", pt(0, 0), Orient::IDENTITY, "V1".into())
                    .expect("place V1"),
            )
            .expect("apply V1");
        let v1_id = match v1_change.added.as_slice() {
            [ItemId::Part(id)] => *id,
            other => panic!("expected one part, got {other:?}"),
        };

        let r1_change = doc
            .apply(
                catalog
                    .place_command_with_value(
                        "omnia:resistor",
                        pt(20, 0),
                        Orient::IDENTITY,
                        "R1".into(),
                        Some("1k"),
                    )
                    .expect("place R1"),
            )
            .expect("apply R1");
        let r1_id = match r1_change.added.as_slice() {
            [ItemId::Part(id)] => *id,
            other => panic!("expected one part, got {other:?}"),
        };

        let c1_change = doc
            .apply(
                catalog
                    .place_command_with_value(
                        "omnia:capacitor",
                        pt(40, 0),
                        Orient::IDENTITY,
                        "C1".into(),
                        Some("159.15494309n"),
                    )
                    .expect("place C1"),
            )
            .expect("apply C1");
        let c1_id = match c1_change.added.as_slice() {
            [ItemId::Part(id)] => *id,
            other => panic!("expected one part, got {other:?}"),
        };

        let gnd_change = doc
            .apply(
                catalog
                    .place_command("omnia:ground", pt(0, 20), Orient::IDENTITY, "".into())
                    .expect("place GND"),
            )
            .expect("apply GND");
        let gnd_id = match gnd_change.added.as_slice() {
            [ItemId::Part(id)] => *id,
            other => panic!("expected one part, got {other:?}"),
        };

        // Connect pins via net labels: V1(+) <-> R1(0) = "in"; R1(1) <-> C1(0) = "out";
        // V1(-), C1(1), GND(0) = "com".
        let v1_pins = doc.pins(v1_id).unwrap().to_vec();
        let r1_pins = doc.pins(r1_id).unwrap().to_vec();
        let c1_pins = doc.pins(c1_id).unwrap().to_vec();
        let gnd_pins = doc.pins(gnd_id).unwrap().to_vec();

        doc.apply(Command::Batch(vec![
            Command::AddLabel(Label {
                at: v1_pins[0],
                text: "in".into(),
            }),
            Command::AddLabel(Label {
                at: r1_pins[0],
                text: "in".into(),
            }),
            Command::AddLabel(Label {
                at: r1_pins[1],
                text: "out".into(),
            }),
            Command::AddLabel(Label {
                at: c1_pins[0],
                text: "out".into(),
            }),
            Command::AddLabel(Label {
                at: v1_pins[1],
                text: "com".into(),
            }),
            Command::AddLabel(Label {
                at: c1_pins[1],
                text: "com".into(),
            }),
            Command::AddLabel(Label {
                at: gnd_pins[0],
                text: "com".into(),
            }),
        ]))
        .expect("apply net labels");

        doc
    }

    fn drain_job(svc: &mut AgentService, session: crate::SessionId, job_id: JobId) -> JobPhase {
        let cancel = CancelToken::new();
        let mut sink = NoopProgress;
        for _ in 0..10_000 {
            let status = svc.job_status(session, job_id).unwrap();
            if status.state.is_terminal() {
                return status.state;
            }
            let mut cx = CallContext::new(&cancel, &mut sink);
            if svc.poll_job(session, &mut cx).is_none() {
                break;
            }
        }
        svc.job_status(session, job_id).unwrap().state
    }

    #[test]
    fn s4_1_finite_num_normalises_negative_zero_and_rejects_non_finite() {
        assert_eq!(FiniteNum::new(f64::NAN), None);
        assert_eq!(FiniteNum::new(f64::INFINITY), None);
        assert_eq!(FiniteNum::new(f64::NEG_INFINITY), None);

        let neg_zero = FiniteNum::new(-0.0).expect("-0.0 normalises");
        let pos_zero = FiniteNum::new(0.0).expect("0.0 valid");
        assert_eq!(neg_zero, pos_zero);
        assert_eq!(neg_zero.get().to_bits(), 0.0_f64.to_bits());
        assert_eq!(serde_json::to_string(&neg_zero).unwrap(), "0.0");

        // JSON -0.0 and 0.0 decode identically and produce byte-identical canonical JSON (AINV5).
        let a = Request::from_slice(
            br#"{"op":"sim_run","params":{"doc_id":"d1","analysis":{"kind":"tran","step_s":1e-5,"stop_s":1e-3,"start_s":-0.0}}}"#,
        )
        .unwrap();
        let b = Request::from_slice(
            br#"{"op":"sim_run","params":{"doc_id":"d1","analysis":{"kind":"tran","step_s":0.00001,"stop_s":0.001,"start_s":0.0}}}"#,
        )
        .unwrap();
        assert_eq!(a, b);
        assert_eq!(a.to_json(), b.to_json());

        // Non-finite overflow (1e400) and non-JSON NaN/Infinity rejected cleanly on sim_run.
        for bad in [
            r#"{"op":"sim_run","params":{"doc_id":"d1","analysis":{"kind":"tran","step_s":1e400,"stop_s":1.0}}}"#,
            r#"{"op":"sim_run","params":{"doc_id":"d1","analysis":{"kind":"tran","step_s":-1e400,"stop_s":1.0}}}"#,
            r#"{"op":"sim_run","params":{"doc_id":"d1","analysis":{"kind":"tran","step_s":NaN,"stop_s":1.0}}}"#,
            r#"{"op":"sim_run","params":{"doc_id":"d1","analysis":{"kind":"tran","step_s":Infinity,"stop_s":1.0}}}"#,
        ] {
            let err = Request::from_slice(bad.as_bytes()).unwrap_err();
            assert_eq!(err.code(), ErrorCode::InvalidRequest, "bad={bad}");
        }

        // String "NaN" / "Infinity" rejected as schema_violation.
        let str_nan = Request::from_arguments(
            OpName::SimRun,
            br#"{"doc_id":"d1","analysis":{"kind":"tran","step_s":"NaN","stop_s":1.0}}"#,
        )
        .unwrap_err();
        assert_eq!(str_nan.code(), ErrorCode::SchemaViolation);

        // Non-sim operations keep strict AD12 integer-only parsing (XD8).
        let non_sim = Request::from_slice(
            br#"{"op":"inspect","params":{"doc_id":"d1","include":["summary"],"limit":10.0}}"#,
        )
        .unwrap_err();
        assert_eq!(non_sim.code(), ErrorCode::InvalidRequest);
    }

    #[test]
    fn s4_1_erc_preflight_and_rc_filter_ac_tran_measures() {
        let mut svc = AgentService::headless();
        let session = svc.open_session();

        // 1. Ungrounded resistor triggers ERC001 and blocks sim_run before spawning a job.
        let mut bad_doc = Doc::new();
        bad_doc
            .apply(
                Catalog::builtin()
                    .place_command_with_value(
                        "omnia:resistor",
                        pt(0, 0),
                        Orient::IDENTITY,
                        "R1".into(),
                        Some("1k"),
                    )
                    .unwrap(),
            )
            .unwrap();
        let (bad_id, _) = svc.adopt(session, bad_doc, None).unwrap();
        let erc_resp = svc.handle(
            session,
            &Request::new(Operation::SimErc(SimErcArgs { doc_id: bad_id }), None).unwrap(),
        );
        let Output::SimErc(erc) = erc_resp.outcome().as_ref().unwrap() else {
            panic!("expected SimErc");
        };
        assert!(erc.blocks_run);
        assert!(erc.diagnostics.iter().any(|d| d.code == ErcCodeDto::Erc001));

        let blocked = svc.handle(
            session,
            &Request::new(
                Operation::SimRun(SimRunArgs {
                    doc_id: bad_id,
                    engine: Some(EngineName::Risc),
                    analysis: SimAnalysis::Op {},
                    probes: Vec::new(),
                }),
                None,
            )
            .unwrap(),
        );
        let err = blocked.outcome().as_ref().unwrap_err();
        assert_eq!(err.code(), ErrorCode::SimErcFailed);
        assert!(
            svc.list_jobs(session).is_empty(),
            "blocked run creates no job"
        );

        // 2. Valid RC filter passes ERC, fails preflight on missing probe (ERC005).
        let rc_doc = build_rc_filter_doc();
        let rc_before = rc_doc.fork();
        let (doc_id, _) = svc.adopt(session, rc_doc, None).unwrap();

        let erc_ok = svc.handle(
            session,
            &Request::new(Operation::SimErc(SimErcArgs { doc_id }), None).unwrap(),
        );
        let Output::SimErc(erc_res) = erc_ok.outcome().as_ref().unwrap() else {
            panic!("expected SimErc");
        };
        assert!(!erc_res.blocks_run, "RC filter ERC failed: {erc_res:?}");

        let bad_probe = svc.handle(
            session,
            &Request::new(
                Operation::SimRun(SimRunArgs {
                    doc_id,
                    engine: Some(EngineName::Risc),
                    analysis: SimAnalysis::Op {},
                    probes: vec![SimProbe::NetVoltage {
                        name: "missing".into(),
                        net: "no_such_net".into(),
                    }],
                }),
                None,
            )
            .unwrap(),
        );
        let err = bad_probe.outcome().as_ref().unwrap_err();
        assert_eq!(err.code(), ErrorCode::SimErcFailed);
        let ErrorKind::SimErcFailed { diagnostics } = &err.kind else {
            panic!("expected SimErcFailed");
        };
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code == ErcCodeDto::Erc005 && d.probe.as_deref() == Some("missing"))
        );

        // 3. AC sweep on RIS-C: verify bandwidth_3db ≈ 1000 Hz within SK5 and paging/stride.
        let ac_start = svc.handle(
            session,
            &Request::new(
                Operation::SimRun(SimRunArgs {
                    doc_id,
                    engine: Some(EngineName::Risc),
                    analysis: SimAnalysis::Ac {
                        sweep: AcSweepName::Dec,
                        points: 40,
                        f_start_hz: FiniteNum::new(10.0).unwrap(),
                        f_stop_hz: FiniteNum::new(100_000.0).unwrap(),
                    },
                    probes: vec![SimProbe::NetVoltage {
                        name: "vout".into(),
                        net: "out".into(),
                    }],
                }),
                None,
            )
            .unwrap(),
        );
        let Output::SimRun(job) = ac_start.outcome().as_ref().unwrap() else {
            panic!("expected SimRun");
        };
        let ac_run_id = job.job_id;
        assert_eq!(drain_job(&mut svc, session, ac_run_id), JobPhase::Succeeded);

        let res_req = Request::new(
            Operation::SimResults(SimResultsArgs {
                doc_id,
                sim_run_id: ac_run_id,
                signal: Some("vout".into()),
                cursor: None,
                limit: Some(10),
                stride: Some(2),
            }),
            None,
        )
        .unwrap();
        let res_a = svc.handle(session, &res_req);
        let res_b = svc.handle(session, &res_req);
        assert_eq!(
            res_a.to_json(),
            res_b.to_json(),
            "AINV5 byte-identical JSON"
        );
        let Output::SimResults(page) = res_a.outcome().as_ref().unwrap() else {
            panic!("expected SimResults");
        };
        assert_eq!(page.kind, SimTraceKind::Ac);
        assert_eq!(page.ac_samples.len(), 10);
        assert!(page.next_cursor.is_some());

        let meas_resp = svc.handle(
            session,
            &Request::new(
                Operation::SimMeasure(SimMeasureArgs {
                    doc_id,
                    sim_run_id: ac_run_id,
                    signal: "vout".into(),
                    measures: vec![MeasureName::Bandwidth3db, MeasureName::Vpp],
                    t_start: None,
                    t_stop: None,
                }),
                None,
            )
            .unwrap(),
        );
        let Output::SimMeasure(meas) = meas_resp.outcome().as_ref().unwrap() else {
            panic!("expected SimMeasure");
        };
        let bw = meas.measures[0].value.expect("bandwidth_3db defined").get();
        let expected_bw = 1.0 / (2.0 * PI * 1000.0 * 159.15494309e-9);
        let rel_err = (bw - expected_bw).abs() / expected_bw;
        assert!(
            rel_err < 0.005,
            "bandwidth_3db={bw} Hz vs expected {expected_bw} Hz (rel_err={rel_err})"
        );
        assert_eq!(meas.measures[1].value, None, "vpp undefined on AC trace");

        // 4. TRAN on RIS-C: verify freq ≈ 1000 Hz and NetKeyVoltage probe works.
        let nets_resp = svc.handle(
            session,
            &Request::new(
                Operation::Nets(crate::schema::NetsArgs {
                    doc_id,
                    at: None,
                    wire: None,
                }),
                None,
            )
            .unwrap(),
        );
        let Output::Nets(nets) = nets_resp.outcome().as_ref().unwrap() else {
            panic!("expected Nets");
        };
        let out_net = nets
            .nets
            .iter()
            .find(|n| {
                n.labels.iter().any(|l| {
                    svc.document(session, doc_id)
                        .unwrap()
                        .label((*l).into())
                        .is_some_and(|lbl| lbl.text.as_ref() == "out")
                })
            })
            .expect("find out net key");

        let tran_start = svc.handle(
            session,
            &Request::new(
                Operation::SimRun(SimRunArgs {
                    doc_id,
                    engine: Some(EngineName::Risc),
                    analysis: SimAnalysis::Tran {
                        step_s: FiniteNum::new(20e-6).unwrap(),
                        stop_s: FiniteNum::new(10e-3).unwrap(),
                        start_s: None,
                        max_step_s: None,
                        uic: false,
                    },
                    probes: vec![SimProbe::NetKeyVoltage {
                        name: "vout_key".into(),
                        net: out_net.key,
                    }],
                }),
                None,
            )
            .unwrap(),
        );
        let Output::SimRun(tran_job) = tran_start.outcome().as_ref().unwrap() else {
            panic!("expected SimRun");
        };
        assert_eq!(
            drain_job(&mut svc, session, tran_job.job_id),
            JobPhase::Succeeded
        );
        let tran_meas = svc.handle(
            session,
            &Request::new(
                Operation::SimMeasure(SimMeasureArgs {
                    doc_id,
                    sim_run_id: tran_job.job_id,
                    signal: "vout_key".into(),
                    measures: vec![
                        MeasureName::Freq,
                        MeasureName::Vpp,
                        MeasureName::Vmin,
                        MeasureName::Vmax,
                        MeasureName::Vrms,
                        MeasureName::Vavg,
                        MeasureName::Duty,
                        MeasureName::RiseTime,
                        MeasureName::FallTime,
                    ],
                    t_start: Some(FiniteNum::new(3e-3).unwrap()),
                    t_stop: Some(FiniteNum::new(10e-3).unwrap()),
                }),
                None,
            )
            .unwrap(),
        );
        let Output::SimMeasure(tm) = tran_meas.outcome().as_ref().unwrap() else {
            panic!("expected SimMeasure");
        };
        let freq = tm.measures[0].value.expect("freq defined").get();
        assert!(
            (freq - 1000.0).abs() / 1000.0 < 0.005,
            "RC sine freq={freq} Hz (expected 1000 Hz)"
        );
        assert!(tm.measures[7].value.is_some(), "rise_time defined");
        assert!(tm.measures[8].value.is_some(), "fall_time defined");

        // Verify AINV3: document never changed across all sim operations.
        assert!(
            svc.document(session, doc_id)
                .unwrap()
                .content_eq(&rc_before)
        );
        assert_eq!(
            svc.document(session, doc_id).unwrap().revision(),
            rc_before.revision()
        );
        // Verify Response::from_slice round-trips all sim responses cleanly.
        assert_eq!(
            Response::from_slice(OpName::SimMeasure, tran_meas.to_json().as_bytes()).unwrap(),
            tran_meas
        );
    }

    #[test]
    fn s4_1_cancel_sim_run_cleanly() {
        let mut svc = AgentService::headless();
        let session = svc.open_session();
        let (doc_id, _) = svc.adopt(session, build_rc_filter_doc(), None).unwrap();

        let start = svc.handle(
            session,
            &Request::new(
                Operation::SimRun(SimRunArgs {
                    doc_id,
                    engine: Some(EngineName::Risc),
                    analysis: SimAnalysis::Tran {
                        step_s: FiniteNum::new(1e-6).unwrap(),
                        stop_s: FiniteNum::new(5.0).unwrap(),
                        start_s: None,
                        max_step_s: None,
                        uic: false,
                    },
                    probes: vec![SimProbe::NetVoltage {
                        name: "vout".into(),
                        net: "out".into(),
                    }],
                }),
                None,
            )
            .unwrap(),
        );
        let Output::SimRun(job) = start.outcome().as_ref().unwrap() else {
            panic!("expected SimRun");
        };
        let job_id = job.job_id;
        // Advance once so the solver thread is actually Running.
        let cancel_tok = CancelToken::new();
        let mut sink = NoopProgress;
        let _ = svc.poll_job(session, &mut CallContext::new(&cancel_tok, &mut sink));

        // Cancel via job_cancel and advance once to finalize cancellation.
        let _ = svc.handle(
            session,
            &Request::new(
                Operation::JobCancel(crate::schema::JobArgs { job_id }),
                None,
            )
            .unwrap(),
        );
        let _ = svc.poll_job(session, &mut CallContext::new(&cancel_tok, &mut sink));
        let status = svc.job_status(session, job_id).unwrap();
        assert_eq!(status.state, JobPhase::CancelledByClient);

        // sim_results on cancelled run returns sim_not_ready.
        let res = svc.handle(
            session,
            &Request::new(
                Operation::SimResults(SimResultsArgs {
                    doc_id,
                    sim_run_id: job_id,
                    signal: Some("vout".into()),
                    cursor: None,
                    limit: None,
                    stride: None,
                }),
                None,
            )
            .unwrap(),
        );
        let err = res.outcome().as_ref().unwrap_err();
        assert_eq!(err.code(), ErrorCode::SimNotReady);
        assert!(err.retryable());
    }

    /// Fake handle used to test stalled startup cleanup and blocking-drop non-blocking cancel.
    struct MockHandle {
        cancelled: Arc<AtomicBool>,
        drop_gate: Option<Mutex<mpsc::Receiver<()>>>,
        dropped_tx: Mutex<Option<mpsc::Sender<()>>>,
    }

    impl SimRunHandle for MockHandle {
        fn state(&self) -> SimState {
            SimState::Running {
                sim_time_s: 0.0,
                progress: Some(0.1),
            }
        }
        fn pause(&self) -> Result<(), SimError> {
            Ok(())
        }
        fn resume(&self) -> Result<(), SimError> {
            Ok(())
        }
        fn cancel(&self) {
            self.cancelled.store(true, Ordering::Release);
        }
        fn wait(self: Box<Self>) -> Result<SimResult, SimError> {
            Err(SimError::Cancelled)
        }
    }

    impl Drop for MockHandle {
        fn drop(&mut self) {
            if let Some(gate) = &self.drop_gate {
                let _ = gate.lock().unwrap().recv_timeout(Duration::from_secs(5));
            }
            if let Some(tx) = self.dropped_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
        }
    }

    #[test]
    fn s4_1_cancel_during_stalled_startup_returns_promptly_and_cleans_up_handle() {
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (dropped_tx, dropped_rx) = mpsc::channel::<()>();
        let handle_cancelled = Arc::new(AtomicBool::new(false));
        let hc = Arc::clone(&handle_cancelled);

        let mut job = SimRunJob::with_starter(
            EngineName::Ngspice,
            vec!["vout".into()],
            Arc::new(Mutex::new(None)),
            Box::new(move || {
                let _ = entered_tx.send(());
                let _ = release_rx.recv_timeout(Duration::from_secs(5));
                Ok(Box::new(MockHandle {
                    cancelled: hc,
                    drop_gate: None,
                    dropped_tx: Mutex::new(Some(dropped_tx)),
                }))
            }),
        );

        let cancel = CancelToken::new();
        let mut sink = NoopProgress;

        // Step 0 spawns the startup thread without blocking.
        let t0 = std::time::Instant::now();
        let step0 = job.step(&mut CallContext::new(&cancel, &mut sink)).unwrap();
        assert_eq!(step0, StepOutcome::Continue);
        // Wait until the starter closure is definitely executing the stalled handshake so
        // cancellation cannot hit the pre-start fast path.
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("starter thread must enter handshake");
        // Step 1 polls while stalled and returns Continue promptly.
        let step1 = job.step(&mut CallContext::new(&cancel, &mut sink)).unwrap();
        assert_eq!(step1, StepOutcome::Continue);
        assert!(
            t0.elapsed() < Duration::from_millis(250),
            "startup steps must not block on stalled handshake"
        );

        // Cancelling during Starting must return Cancelled immediately without waiting for starter.
        cancel.cancel_by_client();
        let t_cancel = std::time::Instant::now();
        let err = job
            .step(&mut CallContext::new(&cancel, &mut sink))
            .unwrap_err();
        assert_eq!(err.code(), ErrorCode::Cancelled);
        assert!(
            t_cancel.elapsed() < Duration::from_millis(100),
            "cancel during stalled startup must not block dispatch"
        );

        // Once the stalled starter finally yields a handle, it must be cancelled and dropped.
        release_tx.send(()).unwrap();
        dropped_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("late-arriving handle must be dropped");
        assert!(
            handle_cancelled.load(Ordering::Acquire),
            "late-arriving handle must have cancel() called before drop"
        );
    }

    #[test]
    fn s4_1_cancel_after_ready_before_poll_routes_risc_cleanup_off_dispatch() {
        // Exercise both step()-cancel and direct drop() when StartupSlot::Ready(Ok(handle)) has
        // already been published by the starter thread before dispatch polls Starting.
        for via_drop in [false, true] {
            let (gate_tx, gate_rx) = mpsc::channel::<()>();
            let (dropped_tx, dropped_rx) = mpsc::channel::<()>();
            let handle_cancelled = Arc::new(AtomicBool::new(false));
            let hc = Arc::clone(&handle_cancelled);

            let mut job = SimRunJob::with_starter(
                EngineName::Risc,
                vec!["vout".into()],
                Arc::new(Mutex::new(None)),
                Box::new(move || {
                    Ok(Box::new(MockHandle {
                        cancelled: hc,
                        drop_gate: Some(Mutex::new(gate_rx)),
                        dropped_tx: Mutex::new(Some(dropped_tx)),
                    }))
                }),
            );

            let cancel = CancelToken::new();
            let mut sink = NoopProgress;
            assert_eq!(
                job.step(&mut CallContext::new(&cancel, &mut sink)).unwrap(),
                StepOutcome::Continue
            );

            // Wait deterministically until the starter thread has published Ready(Ok(handle))
            // into the StartupSlot WITHOUT calling job.step() again.
            let slot = match &job.state {
                JobPhaseState::Starting { slot, .. } => Arc::clone(slot),
                _ => panic!("expected JobPhaseState::Starting"),
            };
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                let ready = matches!(
                    *slot.lock().unwrap_or_else(|e| e.into_inner()),
                    StartupSlot::Ready(Ok(_))
                );
                if ready {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "starter thread did not publish Ready(Ok(handle)) in time"
                );
                thread::sleep(Duration::from_millis(1));
            }

            let t_cancel = std::time::Instant::now();
            if via_drop {
                drop(job);
            } else {
                cancel.cancel_by_client();
                let err = job
                    .step(&mut CallContext::new(&cancel, &mut sink))
                    .unwrap_err();
                assert_eq!(err.code(), ErrorCode::Cancelled);
            }
            assert!(
                t_cancel.elapsed() < Duration::from_millis(100),
                "ready-before-poll cancel/drop must not drop blocking RIS-C handle on dispatch (via_drop={via_drop})"
            );
            assert!(
                handle_cancelled.load(Ordering::Acquire),
                "handle.cancel() must be invoked immediately (via_drop={via_drop})"
            );
            assert!(
                dropped_rx.try_recv().is_err(),
                "handle drop must still be gated off-thread until gate_tx releases (via_drop={via_drop})"
            );

            gate_tx.send(()).unwrap();
            dropped_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("detached RIS-C cleanup thread must finish drop");
        }
    }

    #[test]
    fn s4_1_service_drop_waits_for_inflight_ngspice_startup_cleanup() {
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (dropped_tx, dropped_rx) = mpsc::channel::<()>();
        let (drop_done_tx, drop_done_rx) = mpsc::channel::<(bool, bool)>();
        let handle_cancelled = Arc::new(AtomicBool::new(false));
        let hc_starter = Arc::clone(&handle_cancelled);
        let hc_dropper = Arc::clone(&handle_cancelled);

        let result_slot: Arc<Mutex<Option<SimResult>>> = Arc::new(Mutex::new(None));
        let weak_result = Arc::downgrade(&result_slot);

        let dropper = thread::spawn(move || {
            let mut svc = AgentService::headless();
            let session = svc.open_session();
            let tracker = svc.ngspice_startups();
            // Move `result_slot` into `SimRunJob` so it is the sole strong owner.
            let job = SimRunJob::with_starter_tracked(
                EngineName::Ngspice,
                vec!["vout".into()],
                result_slot,
                tracker,
                Box::new(move || {
                    let _ = entered_tx.send(());
                    let _ = release_rx.recv_timeout(Duration::from_secs(5));
                    Ok(Box::new(MockHandle {
                        cancelled: hc_starter,
                        drop_gate: None,
                        dropped_tx: Mutex::new(Some(dropped_tx)),
                    }))
                }),
            );
            svc.jobs_mut(session)
                .unwrap()
                .enqueue(Box::new(job), None)
                .unwrap();

            let cancel = CancelToken::new();
            let mut sink = NoopProgress;
            let _ = svc.poll_job(session, &mut CallContext::new(&cancel, &mut sink));
            entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("ngspice starter thread must enter handshake");

            drop(svc);
            let cancelled_at_return = hc_dropper.load(Ordering::Acquire);
            let dropped_at_return = dropped_rx.try_recv().is_ok();
            let _ = drop_done_tx.send((cancelled_at_return, dropped_at_return));
        });

        // Wait deterministically until AgentService::drop has cleared `sessions` and dropped
        // `SimRunJob` (marking `StartupSlot::Cancelled`).
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while weak_result.strong_count() > 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "AgentService::drop did not drop SimRunJob in time"
            );
            thread::yield_now();
            thread::sleep(Duration::from_millis(1));
        }

        // While `release_tx` is still held, AgentService::drop must remain blocked in `join_all()`.
        assert!(
            drop_done_rx
                .recv_timeout(Duration::from_millis(50))
                .is_err(),
            "AgentService::drop returned before in-flight ngspice startup finished cleanup"
        );

        release_tx.send(()).unwrap();
        let (cancelled_at_return, dropped_at_return) = drop_done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("AgentService::drop must return once ngspice startup unblocks");
        dropper.join().expect("dropper thread must exit cleanly");

        assert!(
            cancelled_at_return,
            "in-flight ngspice handle must have cancel() called before AgentService::drop returns"
        );
        assert!(
            dropped_at_return,
            "in-flight ngspice handle must be dropped before AgentService::drop returns"
        );
    }

    #[test]
    fn s4_1_cancel_running_risc_sweep_does_not_block_dispatch() {
        // 1. Deterministic check: a RIS-C handle whose Drop blocks (mirroring synchronous
        // `risc-c` AC/DC sweep join inside `RiscRunHandle::drop`) must not block cancel/drop.
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let (dropped_tx, dropped_rx) = mpsc::channel::<()>();
        let handle_cancelled = Arc::new(AtomicBool::new(false));
        let hc = Arc::clone(&handle_cancelled);

        let mut job = SimRunJob::with_starter(
            EngineName::Risc,
            vec!["vout".into()],
            Arc::new(Mutex::new(None)),
            Box::new(move || {
                Ok(Box::new(MockHandle {
                    cancelled: hc,
                    drop_gate: Some(Mutex::new(gate_rx)),
                    dropped_tx: Mutex::new(Some(dropped_tx)),
                }))
            }),
        );

        let cancel = CancelToken::new();
        let mut sink = NoopProgress;
        assert_eq!(
            job.step(&mut CallContext::new(&cancel, &mut sink)).unwrap(),
            StepOutcome::Continue
        );
        // Wait briefly for the startup thread to deliver the handle to Starting -> Running.
        for _ in 0..100 {
            let _ = job.step(&mut CallContext::new(&cancel, &mut sink)).unwrap();
            if matches!(job.state, JobPhaseState::Running { .. }) {
                break;
            }
        }
        assert!(matches!(job.state, JobPhaseState::Running { .. }));

        // Cancel must return promptly without waiting for MockHandle::drop's blocking gate.
        cancel.cancel_by_client();
        let t_cancel = std::time::Instant::now();
        let err = job
            .step(&mut CallContext::new(&cancel, &mut sink))
            .unwrap_err();
        assert_eq!(err.code(), ErrorCode::Cancelled);
        assert!(
            t_cancel.elapsed() < Duration::from_millis(100),
            "cancelling in-flight RIS-C sweep must not block dispatch"
        );
        assert!(
            handle_cancelled.load(Ordering::Acquire),
            "cancel() must be invoked immediately"
        );

        // Releasing the gate lets the detached cleanup thread finish dropping the handle cleanly.
        gate_tx.send(()).unwrap();
        dropped_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("detached RIS-C cleanup thread must finish drop");

        // 2. Live RIS-C AC sweep cancellation via AgentService completes promptly.
        let mut svc = AgentService::headless();
        let session = svc.open_session();
        let (doc_id, _) = svc.adopt(session, build_rc_filter_doc(), None).unwrap();
        let start = svc.handle(
            session,
            &Request::new(
                Operation::SimRun(SimRunArgs {
                    doc_id,
                    engine: Some(EngineName::Risc),
                    analysis: SimAnalysis::Ac {
                        sweep: AcSweepName::Dec,
                        points: 500,
                        f_start_hz: FiniteNum::new(1.0).unwrap(),
                        f_stop_hz: FiniteNum::new(1e7).unwrap(),
                    },
                    probes: vec![SimProbe::NetVoltage {
                        name: "vout".into(),
                        net: "out".into(),
                    }],
                }),
                None,
            )
            .unwrap(),
        );
        let Output::SimRun(job_state) = start.outcome().as_ref().unwrap() else {
            panic!("expected SimRun");
        };
        let ac_job_id = job_state.job_id;
        let tok = CancelToken::new();
        let mut noop = NoopProgress;
        // Advance through Pending -> Starting so the AC sweep thread is spawned.
        let _ = svc.poll_job(session, &mut CallContext::new(&tok, &mut noop));
        let t_ac_cancel = std::time::Instant::now();
        let _ = svc.handle(
            session,
            &Request::new(
                Operation::JobCancel(crate::schema::JobArgs { job_id: ac_job_id }),
                None,
            )
            .unwrap(),
        );
        let _ = svc.poll_job(session, &mut CallContext::new(&tok, &mut noop));
        assert!(
            t_ac_cancel.elapsed() < Duration::from_millis(200),
            "RIS-C AC sweep cancel must return promptly"
        );
        let phase = svc.job_status(session, ac_job_id).unwrap().state;
        assert!(
            matches!(phase, JobPhase::CancelledByClient | JobPhase::Succeeded),
            "expected clean cancel or already-completed sweep, got {phase:?}"
        );
    }

    #[test]
    fn s4_1_dc_sweep_gates_temporal_measures_and_supports_sweep_windowing() {
        // Build a 1:1 resistive voltage divider (`V1` DC + `R1 = 1k` + `R2 = 1k` + `GND`),
        // so `V(out) = 0.5 * V(in)` across the swept source.
        let catalog = Catalog::builtin();
        let mut doc = Doc::new();
        let place = |doc: &mut Doc, cmd: Command| -> PartId {
            let change = doc.apply(cmd).expect("valid placement");
            match change.added.as_slice() {
                [ItemId::Part(id)] => *id,
                other => panic!("expected one part, got {other:?}"),
            }
        };
        let v1 = place(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:vsource-dc",
                    pt(0, 0),
                    Orient::IDENTITY,
                    "V1".into(),
                    Some("0"),
                )
                .expect("place V1"),
        );
        let r1 = place(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:resistor",
                    pt(20, 0),
                    Orient::IDENTITY,
                    "R1".into(),
                    Some("1k"),
                )
                .expect("place R1"),
        );
        let r2 = place(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:resistor",
                    pt(40, 0),
                    Orient::IDENTITY,
                    "R2".into(),
                    Some("1k"),
                )
                .expect("place R2"),
        );
        let gnd = place(
            &mut doc,
            catalog
                .place_command("omnia:ground", pt(0, 20), Orient::IDENTITY, "".into())
                .expect("place GND"),
        );
        let v1_pins = doc.pins(v1).unwrap().to_vec();
        let r1_pins = doc.pins(r1).unwrap().to_vec();
        let r2_pins = doc.pins(r2).unwrap().to_vec();
        let gnd_pins = doc.pins(gnd).unwrap().to_vec();
        doc.apply(Command::Batch(vec![
            Command::AddLabel(Label {
                at: v1_pins[0],
                text: "in".into(),
            }),
            Command::AddLabel(Label {
                at: r1_pins[0],
                text: "in".into(),
            }),
            Command::AddLabel(Label {
                at: r1_pins[1],
                text: "out".into(),
            }),
            Command::AddLabel(Label {
                at: r2_pins[0],
                text: "out".into(),
            }),
            Command::AddLabel(Label {
                at: v1_pins[1],
                text: "com".into(),
            }),
            Command::AddLabel(Label {
                at: r2_pins[1],
                text: "com".into(),
            }),
            Command::AddLabel(Label {
                at: gnd_pins[0],
                text: "com".into(),
            }),
        ]))
        .expect("apply labels");

        let mut svc = AgentService::headless();
        let session = svc.open_session();
        let (doc_id, _) = svc.adopt(session, doc, None).unwrap();

        let start = svc.handle(
            session,
            &Request::new(
                Operation::SimRun(SimRunArgs {
                    doc_id,
                    engine: Some(EngineName::Risc),
                    analysis: SimAnalysis::Dc {
                        source: PartRef::from(v1),
                        start: FiniteNum::new(0.0).unwrap(),
                        stop: FiniteNum::new(10.0).unwrap(),
                        step: FiniteNum::new(0.5).unwrap(),
                    },
                    probes: vec![SimProbe::NetVoltage {
                        name: "vout".into(),
                        net: "out".into(),
                    }],
                }),
                None,
            )
            .unwrap(),
        );
        let Output::SimRun(job) = start.outcome().as_ref().unwrap() else {
            panic!("expected SimRun");
        };
        assert_eq!(
            drain_job(&mut svc, session, job.job_id),
            JobPhase::Succeeded
        );

        // Full DC sweep: temporal measures must be None; y-axis measures must be populated.
        let full = svc.handle(
            session,
            &Request::new(
                Operation::SimMeasure(SimMeasureArgs {
                    doc_id,
                    sim_run_id: job.job_id,
                    signal: "vout".into(),
                    measures: vec![
                        MeasureName::Vmin,
                        MeasureName::Vmax,
                        MeasureName::Vpp,
                        MeasureName::Vavg,
                        MeasureName::Vrms,
                        MeasureName::Freq,
                        MeasureName::Duty,
                        MeasureName::RiseTime,
                        MeasureName::FallTime,
                    ],
                    t_start: None,
                    t_stop: None,
                }),
                None,
            )
            .unwrap(),
        );
        let Output::SimMeasure(res) = full.outcome().as_ref().unwrap() else {
            panic!("expected SimMeasure");
        };
        let by_name = |m: MeasureName| {
            res.measures
                .iter()
                .find(|e| e.name == m)
                .unwrap()
                .value
                .map(FiniteNum::get)
        };
        assert!((by_name(MeasureName::Vmin).unwrap() - 0.0).abs() < 1e-6);
        assert!((by_name(MeasureName::Vmax).unwrap() - 5.0).abs() < 1e-6);
        assert!((by_name(MeasureName::Vpp).unwrap() - 5.0).abs() < 1e-6);
        assert!((by_name(MeasureName::Vavg).unwrap() - 2.5).abs() < 1e-5);
        assert!(by_name(MeasureName::Vrms).is_some());
        assert_eq!(by_name(MeasureName::Freq), None);
        assert_eq!(by_name(MeasureName::Duty), None);
        assert_eq!(by_name(MeasureName::RiseTime), None);
        assert_eq!(by_name(MeasureName::FallTime), None);

        // Swept-source window [2.0 V, 6.0 V] => V(out) in [1.0 V, 3.0 V], Vpp = 2.0 V.
        let windowed = svc.handle(
            session,
            &Request::new(
                Operation::SimMeasure(SimMeasureArgs {
                    doc_id,
                    sim_run_id: job.job_id,
                    signal: "vout".into(),
                    measures: vec![
                        MeasureName::Vmin,
                        MeasureName::Vmax,
                        MeasureName::Vpp,
                        MeasureName::RiseTime,
                    ],
                    t_start: Some(FiniteNum::new(2.0).unwrap()),
                    t_stop: Some(FiniteNum::new(6.0).unwrap()),
                }),
                None,
            )
            .unwrap(),
        );
        let Output::SimMeasure(wres) = windowed.outcome().as_ref().unwrap() else {
            panic!("expected SimMeasure");
        };
        assert!((wres.measures[0].value.unwrap().get() - 1.0).abs() < 1e-6);
        assert!((wres.measures[1].value.unwrap().get() - 3.0).abs() < 1e-6);
        assert!((wres.measures[2].value.unwrap().get() - 2.0).abs() < 1e-6);
        assert_eq!(wres.measures[3].value, None);
    }
}
