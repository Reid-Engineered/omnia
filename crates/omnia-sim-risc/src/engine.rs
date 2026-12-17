//! `RiscEngine`: `SimEngine` adapter over pinned `risc-c` (`SD1`, `SD2`, `SD6`, `SK2`, `SK11`).

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use omnia_sim::{
    AcSample, AcSweep, Analysis, CircuitIr, DeviceKind, DeviceOrigin, EngineKind,
    LoweredAnalysisKind, MAX_PROBES, NodeId, ProbeSpec, ProbeTarget, ResolvedProbe,
    ResolvedProbeTarget, Sample, SampleRingProducer, SimEngine, SimError, SimPhase, SimResult,
    SimRunHandle, SimState, SolverOptions, SourceMap, TraceKind, emit_netlist_with,
};
use risc_c::{CompiledCircuit, Complex64, FrequencyGrid, TransientOptions, netlist};

use crate::error::{map_core_error, map_run_error};

/// `SimEngine` implementation backed by `Reid-Engineered/RIS-C` (`risc-c`).
#[derive(Debug, Clone)]
pub struct RiscEngine {
    options: SolverOptions,
}

impl Default for RiscEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl RiscEngine {
    /// Creates a `RiscEngine` using interactive default `SK2` / `SK3` solver options.
    pub fn new() -> Self {
        Self {
            options: SolverOptions::INTERACTIVE,
        }
    }

    /// Creates a `RiscEngine` with explicit `SK2` / `SK3` solver tolerances.
    pub fn with_options(options: SolverOptions) -> Result<Self, SimError> {
        options
            .validate()
            .map_err(|_| SimError::InvalidRequest("invalid solver options"))?;
        Ok(Self { options })
    }

    /// Returns the solver options configured on this engine.
    pub fn options(&self) -> &SolverOptions {
        &self.options
    }

    /// Starts a run with a `SourceMap` attached so solver errors attribute schematic `NetId`s
    /// and `PartId`s (`SD13`).
    pub fn start_with_source_map(
        &self,
        ir: Arc<CircuitIr>,
        source_map: Arc<SourceMap>,
        analysis: Analysis,
        probes: Vec<ProbeSpec>,
        rings: Vec<SampleRingProducer>,
    ) -> Result<Box<dyn SimRunHandle>, SimError> {
        self.start_internal(ir, Some(source_map), analysis, probes, rings)
    }

    fn start_internal(
        &self,
        ir: Arc<CircuitIr>,
        source_map: Option<Arc<SourceMap>>,
        analysis: Analysis,
        probes: Vec<ProbeSpec>,
        rings: Vec<SampleRingProducer>,
    ) -> Result<Box<dyn SimRunHandle>, SimError> {
        let resolved_probes = resolve_probes(&ir, &probes, source_map.as_deref())?;
        if !rings.is_empty() && rings.len() != resolved_probes.len() {
            return Err(SimError::InvalidRequest(
                "ring count must be empty or match probe count",
            ));
        }

        let deck = if let Some(sm) = source_map.as_deref() {
            let lowered_analysis = ir
                .resolve_analysis(&analysis, sm)
                .map_err(|_| SimError::InvalidRequest("invalid analysis parameters or source"))?;
            emit_netlist_with(&ir, &lowered_analysis, &self.options).map_err(|_| {
                SimError::InvalidRequest("invalid solver options or lowered analysis")
            })?
        } else {
            ir.emit_netlist_with_options(&self.options).map_err(|_| {
                SimError::InvalidRequest("invalid solver options or lowered analysis")
            })?
        };

        let parsed = netlist::parse_str(&deck)
            .map_err(|e| map_run_error(&e.into(), &ir, &probes, source_map.as_deref()))?;
        let risc_analysis = if source_map.is_some() {
            parsed
                .analyses
                .first()
                .cloned()
                .ok_or(SimError::InvalidRequest("no analysis declared"))?
        } else {
            resolve_non_dc_or_matching_analysis(&ir, &parsed, &analysis)?
        };
        let supports_pause = matches!(risc_analysis, netlist::Analysis::Transient { .. });

        let compiled = parsed.circuit.compile().map_err(|e| {
            map_run_error(
                &risc_c::RunError::Compile(e),
                &ir,
                &probes,
                source_map.as_deref(),
            )
        })?;

        let bindings = bind_signals(&compiled, &resolved_probes)?;
        let probe_names: Vec<String> = resolved_probes.into_iter().map(|p| p.name).collect();

        let control = Arc::new(RunControl {
            state: Mutex::new(ControlState {
                sim_state: SimState::Running {
                    sim_time_s: 0.0,
                    progress: None,
                },
                supports_pause,
                paused: false,
                cancelled: false,
            }),
            cv: Condvar::new(),
        });

        let mut solver_options = parsed.solver_options;
        if self.options.reltol < 1e-3 {
            // `risc_c::netlist::parse_str` maps `.options reltol` to Newton `reltol` and leaves
            // `transient_reltol` at `1e-3`. Scale `transient_reltol` down (`100 * reltol`, clamped
            // to `[1e-5, 1e-3]`, yielding `1e-4` at `SolverOptions::DIFFERENTIAL` `reltol = 1e-6`)
            // so tightened `SK2` runs also tighten transient LTE control.
            solver_options.transient_reltol = (self.options.reltol * 100.0).clamp(1e-5, 1e-3);
        }

        let worker_ctx = RunContext {
            ir: Arc::clone(&ir),
            probes,
            source_map,
            compiled,
            solver_options,
            analysis: risc_analysis,
            probe_names,
            bindings,
            rings,
            control: Arc::clone(&control),
        };
        let worker_control = Arc::clone(&control);
        let worker = std::thread::Builder::new()
            .name("omnia-risc-worker".into())
            .spawn(move || {
                let outcome = execute_run(worker_ctx);
                let mut guard = worker_control
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                guard.paused = false;
                guard.sim_state = match &outcome {
                    Ok(_) => SimState::Completed,
                    Err(err) => SimState::Failed(err.clone()),
                };
                outcome
            })
            .map_err(|_| SimError::EngineUnavailable)?;

        Ok(Box::new(RiscRunHandle {
            control,
            worker: Some(worker),
        }))
    }
}

impl SimEngine for RiscEngine {
    fn kind(&self) -> EngineKind {
        EngineKind::RisC
    }

    fn start(
        &self,
        ir: Arc<CircuitIr>,
        analysis: Analysis,
        probes: Vec<ProbeSpec>,
        rings: Vec<SampleRingProducer>,
    ) -> Result<Box<dyn SimRunHandle>, SimError> {
        self.start_internal(ir, None, analysis, probes, rings)
    }
}

struct RunControl {
    state: Mutex<ControlState>,
    cv: Condvar,
}

impl RunControl {
    fn is_cancelled(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancelled
    }
}

struct ControlState {
    sim_state: SimState,
    supports_pause: bool,
    paused: bool,
    cancelled: bool,
}

struct RiscRunHandle {
    control: Arc<RunControl>,
    worker: Option<JoinHandle<Result<SimResult, SimError>>>,
}

impl SimRunHandle for RiscRunHandle {
    fn state(&self) -> SimState {
        self.control
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sim_state
            .clone()
    }

    fn pause(&self) -> Result<(), SimError> {
        let mut guard = self.control.state.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.supports_pause {
            return Err(SimError::InvalidRequest(
                "pause is only supported for transient simulations",
            ));
        }
        match &guard.sim_state {
            SimState::Running { sim_time_s, .. } => {
                let t = *sim_time_s;
                guard.paused = true;
                guard.sim_state = SimState::Paused { sim_time_s: t };
                Ok(())
            }
            SimState::Paused { .. } => Ok(()),
            SimState::Idle | SimState::Completed | SimState::Failed(_) => Err(
                SimError::InvalidRequest("cannot pause a simulation that is not running"),
            ),
        }
    }

    fn resume(&self) -> Result<(), SimError> {
        let mut guard = self.control.state.lock().unwrap_or_else(|e| e.into_inner());
        match &guard.sim_state {
            SimState::Paused { sim_time_s } => {
                let t = *sim_time_s;
                guard.paused = false;
                guard.sim_state = SimState::Running {
                    sim_time_s: t,
                    progress: None,
                };
                self.control.cv.notify_all();
                Ok(())
            }
            SimState::Running { .. } => Ok(()),
            SimState::Idle | SimState::Completed | SimState::Failed(_) => Err(
                SimError::InvalidRequest("cannot resume a simulation that is not paused"),
            ),
        }
    }

    fn cancel(&self) {
        let mut guard = self.control.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.cancelled = true;
        guard.paused = false;
        self.control.cv.notify_all();
    }

    fn wait(mut self: Box<Self>) -> Result<SimResult, SimError> {
        let Some(worker) = self.worker.take() else {
            return Err(SimError::WorkerCrashed);
        };
        match worker.join() {
            Ok(result) => result,
            Err(_) => {
                let mut guard = self.control.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.paused = false;
                guard.sim_state = SimState::Failed(SimError::WorkerCrashed);
                Err(SimError::WorkerCrashed)
            }
        }
    }
}

impl Drop for RiscRunHandle {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.cancel();
            let _ = worker.join();
        }
    }
}

#[derive(Clone, Copy)]
enum SignalScalar {
    Ground,
    Index(usize),
}

#[derive(Clone, Copy)]
enum SignalBinding {
    Single(SignalScalar),
    Negated(SignalScalar),
    Diff {
        pos: SignalScalar,
        neg: SignalScalar,
    },
}

impl SignalBinding {
    fn eval_real(self, sample: &risc_c::Sample) -> f64 {
        match self {
            Self::Single(s) => eval_scalar_real(sample, s),
            Self::Negated(s) => {
                let v = -eval_scalar_real(sample, s);
                if v == 0.0 { 0.0 } else { v }
            }
            Self::Diff { pos, neg } => {
                eval_scalar_real(sample, pos) - eval_scalar_real(sample, neg)
            }
        }
    }

    fn eval_complex(self, sample: &risc_c::AcSample) -> Complex64 {
        match self {
            Self::Single(s) => eval_scalar_complex(sample, s),
            Self::Negated(s) => {
                let c = -eval_scalar_complex(sample, s);
                Complex64::new(
                    if c.re == 0.0 { 0.0 } else { c.re },
                    if c.im == 0.0 { 0.0 } else { c.im },
                )
            }
            Self::Diff { pos, neg } => {
                eval_scalar_complex(sample, pos) - eval_scalar_complex(sample, neg)
            }
        }
    }
}

#[inline]
fn eval_scalar_real(sample: &risc_c::Sample, scalar: SignalScalar) -> f64 {
    match scalar {
        SignalScalar::Ground => 0.0,
        SignalScalar::Index(idx) => sample.values[idx],
    }
}

#[inline]
fn eval_scalar_complex(sample: &risc_c::AcSample, scalar: SignalScalar) -> Complex64 {
    match scalar {
        SignalScalar::Ground => Complex64::new(0.0, 0.0),
        SignalScalar::Index(idx) => sample.values[idx],
    }
}

fn resolve_probes(
    ir: &CircuitIr,
    probes: &[ProbeSpec],
    source_map: Option<&SourceMap>,
) -> Result<Vec<ResolvedProbe>, SimError> {
    if probes.is_empty() {
        if ir.probes().len() > MAX_PROBES {
            return Err(SimError::InvalidRequest("probe count exceeds MAX_PROBES"));
        }
        return Ok(ir.probes().to_vec());
    }
    if probes.len() > MAX_PROBES {
        return Err(SimError::InvalidRequest("probe count exceeds MAX_PROBES"));
    }

    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut resolved = Vec::with_capacity(probes.len());
    for probe in probes {
        if probe.name.trim().is_empty() {
            return Err(SimError::InvalidRequest("probe name must not be empty"));
        }
        if !seen.insert(probe.name.to_ascii_lowercase()) {
            return Err(SimError::InvalidRequest("duplicate probe name"));
        }

        if let Some(found) = ir
            .probes()
            .iter()
            .find(|rp| rp.name.eq_ignore_ascii_case(&probe.name))
        {
            if !probe_matches_resolved(&probe.target, &found.target, ir, source_map) {
                return Err(SimError::InvalidRequest(
                    "probe target cannot be verified against lowered CircuitIr probe",
                ));
            }
            resolved.push(ResolvedProbe {
                name: probe.name.clone(),
                target: found.target.clone(),
            });
            continue;
        }

        let target = match &probe.target {
            ProbeTarget::NetVoltage { net } if net == "0" => {
                ResolvedProbeTarget::NodeVoltage(NodeId::GROUND)
            }
            ProbeTarget::DiffVoltage { pos, neg } if pos == "0" && neg == "0" => {
                ResolvedProbeTarget::DiffVoltage {
                    pos: NodeId::GROUND,
                    neg: NodeId::GROUND,
                }
            }
            ProbeTarget::NetIdVoltage { net } => {
                let Some(node) = source_map.and_then(|sm| sm.node_of_net(*net)) else {
                    return Err(SimError::MissingSignal {
                        name: probe.name.clone(),
                    });
                };
                ResolvedProbeTarget::NodeVoltage(node)
            }
            ProbeTarget::DiffNetIdVoltage { pos, neg } => {
                let resolve_opt = |opt: Option<omnia_doc::NetId>| -> Result<NodeId, SimError> {
                    match opt {
                        Some(net) => {
                            source_map
                                .and_then(|sm| sm.node_of_net(net))
                                .ok_or_else(|| SimError::MissingSignal {
                                    name: probe.name.clone(),
                                })
                        }
                        None => Ok(NodeId::GROUND),
                    }
                };
                ResolvedProbeTarget::DiffVoltage {
                    pos: resolve_opt(*pos)?,
                    neg: resolve_opt(*neg)?,
                }
            }
            ProbeTarget::BranchCurrent { part } => {
                let Some(sm) = source_map else {
                    return Err(SimError::MissingSignal {
                        name: probe.name.clone(),
                    });
                };
                let found = sm.devices_of_part(*part).iter().find_map(|&dev_idx| {
                    let dev = ir.device(dev_idx)?;
                    if matches!(dev.kind, DeviceKind::VSource { .. })
                        && dev.origin != DeviceOrigin::ProbeCurrentSense
                    {
                        Some(ResolvedProbeTarget::BranchCurrent {
                            device: dev_idx,
                            spice_name: dev.spice_name.clone(),
                            negated: false,
                        })
                    } else {
                        None
                    }
                });
                let Some(target) = found else {
                    return Err(SimError::MissingSignal {
                        name: probe.name.clone(),
                    });
                };
                target
            }
            ProbeTarget::PinCurrent {
                part,
                pin,
                reversed,
            } => {
                let Some(dev_idx) = source_map.and_then(|_| ir.pin_sense_device(*part, *pin))
                else {
                    return Err(SimError::MissingSignal {
                        name: probe.name.clone(),
                    });
                };
                let Some(dev) = ir.device(dev_idx) else {
                    return Err(SimError::MissingSignal {
                        name: probe.name.clone(),
                    });
                };
                ResolvedProbeTarget::BranchCurrent {
                    device: dev_idx,
                    spice_name: dev.spice_name.clone(),
                    negated: *reversed,
                }
            }
            ProbeTarget::NetVoltage { .. } | ProbeTarget::DiffVoltage { .. } => {
                return Err(SimError::MissingSignal {
                    name: probe.name.clone(),
                });
            }
        };

        resolved.push(ResolvedProbe {
            name: probe.name.clone(),
            target,
        });
    }
    Ok(resolved)
}

fn probe_matches_resolved(
    spec: &ProbeTarget,
    resolved: &ResolvedProbeTarget,
    ir: &CircuitIr,
    source_map: Option<&SourceMap>,
) -> bool {
    match (spec, resolved) {
        (ProbeTarget::NetVoltage { net }, ResolvedProbeTarget::NodeVoltage(node)) => {
            net_token_matches_node(net, *node)
        }
        (
            ProbeTarget::DiffVoltage { pos, neg },
            ResolvedProbeTarget::DiffVoltage {
                pos: p_node,
                neg: n_node,
            },
        ) => net_token_matches_node(pos, *p_node) && net_token_matches_node(neg, *n_node),
        (ProbeTarget::NetIdVoltage { net }, ResolvedProbeTarget::NodeVoltage(node)) => {
            source_map.is_some_and(|sm| sm.node_of_net(*net) == Some(*node))
        }
        (
            ProbeTarget::DiffNetIdVoltage { pos, neg },
            ResolvedProbeTarget::DiffVoltage {
                pos: p_node,
                neg: n_node,
            },
        ) => {
            let pos_ok = match pos {
                Some(net) => source_map.is_some_and(|sm| sm.node_of_net(*net) == Some(*p_node)),
                None => p_node.is_ground(),
            };
            let neg_ok = match neg {
                Some(net) => source_map.is_some_and(|sm| sm.node_of_net(*net) == Some(*n_node)),
                None => n_node.is_ground(),
            };
            pos_ok && neg_ok
        }
        (
            ProbeTarget::BranchCurrent { part },
            ResolvedProbeTarget::BranchCurrent {
                device, negated, ..
            },
        ) => {
            !*negated
                && source_map.is_some_and(|sm| sm.devices_of_part(*part).contains(device))
                && ir
                    .device(*device)
                    .is_some_and(|d| d.origin != DeviceOrigin::ProbeCurrentSense)
        }
        (
            ProbeTarget::PinCurrent {
                part,
                pin,
                reversed,
            },
            ResolvedProbeTarget::BranchCurrent {
                device, negated, ..
            },
        ) => {
            *negated == *reversed
                && source_map.is_some_and(|_| ir.pin_sense_device(*part, *pin) == Some(*device))
        }
        _ => false,
    }
}

fn net_token_matches_node(net: &str, node: NodeId) -> bool {
    if net == "0" {
        return node.is_ground();
    }
    !node.is_ground() && net == node.spice_name()
}

fn bind_signals(
    compiled: &CompiledCircuit,
    probes: &[ResolvedProbe],
) -> Result<Vec<SignalBinding>, SimError> {
    let mut out = Vec::with_capacity(probes.len());
    for probe in probes {
        let binding = match &probe.target {
            ResolvedProbeTarget::NodeVoltage(node) => {
                SignalBinding::Single(bind_node(compiled, *node, &probe.name)?)
            }
            ResolvedProbeTarget::DiffVoltage { pos, neg } => SignalBinding::Diff {
                pos: bind_node(compiled, *pos, &probe.name)?,
                neg: bind_node(compiled, *neg, &probe.name)?,
            },
            ResolvedProbeTarget::BranchCurrent {
                spice_name,
                negated,
                ..
            } => {
                let sig = format!("i({spice_name})");
                let scalar = bind_signal_name(compiled, &sig, &probe.name)?;
                if *negated {
                    SignalBinding::Negated(scalar)
                } else {
                    SignalBinding::Single(scalar)
                }
            }
        };
        out.push(binding);
    }
    Ok(out)
}

fn bind_node(
    compiled: &CompiledCircuit,
    node: NodeId,
    probe_name: &str,
) -> Result<SignalScalar, SimError> {
    if node.is_ground() {
        return Ok(SignalScalar::Ground);
    }
    let sig = format!("v({})", node.spice_name());
    bind_signal_name(compiled, &sig, probe_name)
}

fn bind_signal_name(
    compiled: &CompiledCircuit,
    spice_sig: &str,
    probe_name: &str,
) -> Result<SignalScalar, SimError> {
    compiled
        .signals()
        .iter()
        .position(|s| s.eq_ignore_ascii_case(spice_sig))
        .map(SignalScalar::Index)
        .ok_or_else(|| SimError::MissingSignal {
            name: probe_name.to_owned(),
        })
}

fn resolve_non_dc_or_matching_analysis(
    ir: &CircuitIr,
    parsed: &netlist::ParsedNetlist,
    analysis: &Analysis,
) -> Result<netlist::Analysis, SimError> {
    let lowered = ir.analysis().kind();
    let matches_lowered = match (analysis, lowered) {
        (Analysis::Op, LoweredAnalysisKind::Op) => true,
        (
            Analysis::Tran {
                step_s,
                stop_s,
                start_s,
                max_step_s,
                uic,
            },
            LoweredAnalysisKind::Tran {
                step_s: ls,
                stop_s: lstop,
                start_s: lstart,
                max_step_s: lmax,
                uic: luic,
            },
        ) => {
            *step_s == ls.get()
                && *stop_s == lstop.get()
                && *start_s == lstart.get()
                && *max_step_s == lmax.map(|v| v.get())
                && *uic == *luic
        }
        (
            Analysis::Ac {
                sweep,
                points,
                f_start_hz,
                f_stop_hz,
            },
            LoweredAnalysisKind::Ac {
                sweep: lsweep,
                points: lpoints,
                f_start_hz: lfstart,
                f_stop_hz: lfstop,
            },
        ) => {
            *sweep == *lsweep
                && *points == *lpoints
                && *f_start_hz == lfstart.get()
                && *f_stop_hz == lfstop.get()
        }
        (
            Analysis::Dc {
                source,
                start,
                stop,
                step,
            },
            LoweredAnalysisKind::Dc {
                source_part,
                start: lstart,
                stop: lstop,
                step: lstep,
                ..
            },
        ) => {
            *source == *source_part
                && *start == lstart.get()
                && *stop == lstop.get()
                && *step == lstep.get()
        }
        _ => false,
    };

    if matches_lowered && let Some(first) = parsed.analyses.first() {
        return Ok(first.clone());
    }

    match *analysis {
        Analysis::Op => Ok(netlist::Analysis::OperatingPoint),
        Analysis::Tran {
            step_s,
            stop_s,
            start_s,
            max_step_s,
            uic,
        } => {
            if !step_s.is_finite()
                || step_s <= 0.0
                || !stop_s.is_finite()
                || stop_s <= 0.0
                || !start_s.is_finite()
                || start_s < 0.0
                || start_s > stop_s
            {
                return Err(SimError::InvalidRequest("invalid transient parameters"));
            }
            let mut options = TransientOptions::new(stop_s, step_s);
            if let Some(max_step) = max_step_s {
                if !max_step.is_finite() || max_step <= 0.0 {
                    return Err(SimError::InvalidRequest("invalid transient max_step"));
                }
                options.max_step = max_step;
            }
            options.uic = uic;
            Ok(netlist::Analysis::Transient {
                options,
                start: start_s,
            })
        }
        Analysis::Ac {
            sweep,
            points,
            f_start_hz,
            f_stop_hz,
        } => {
            if points == 0
                || !f_start_hz.is_finite()
                || f_start_hz <= 0.0
                || !f_stop_hz.is_finite()
                || f_stop_hz < f_start_hz
            {
                return Err(SimError::InvalidRequest("invalid AC sweep parameters"));
            }
            let n = points as usize;
            let grid = match sweep {
                AcSweep::Dec => FrequencyGrid::Decade {
                    points_per_decade: n,
                    start: f_start_hz,
                    stop: f_stop_hz,
                },
                AcSweep::Oct => FrequencyGrid::Octave {
                    points_per_octave: n,
                    start: f_start_hz,
                    stop: f_stop_hz,
                },
                AcSweep::Lin => FrequencyGrid::Linear {
                    points: n,
                    start: f_start_hz,
                    stop: f_stop_hz,
                },
            };
            grid.values()
                .map_err(|_| SimError::InvalidRequest("invalid AC frequency grid"))?;
            Ok(netlist::Analysis::Ac(grid))
        }
        Analysis::Dc { .. } => Err(SimError::InvalidRequest(
            "DC sweep analysis override requires SourceMap or pre-lowered DC analysis",
        )),
    }
}

struct RunContext {
    ir: Arc<CircuitIr>,
    probes: Vec<ProbeSpec>,
    source_map: Option<Arc<SourceMap>>,
    compiled: CompiledCircuit,
    solver_options: risc_c::SolverOptions,
    analysis: netlist::Analysis,
    probe_names: Vec<String>,
    bindings: Vec<SignalBinding>,
    rings: Vec<SampleRingProducer>,
    control: Arc<RunControl>,
}

fn execute_run(mut ctx: RunContext) -> Result<SimResult, SimError> {
    if ctx.control.is_cancelled() {
        return Err(SimError::Cancelled);
    }

    let ir = ctx.ir.as_ref();
    let probes = &ctx.probes;
    let source_map = ctx.source_map.as_deref();
    let mut simulator = ctx.compiled.simulator();
    simulator.options = ctx.solver_options;
    let mut result = SimResult::new(ir);

    match ctx.analysis {
        netlist::Analysis::OperatingPoint => {
            let point = simulator.operating_point().map_err(|e| {
                map_core_error(&e, SimPhase::OperatingPoint, None, ir, probes, source_map)
            })?;
            if ctx.control.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            for (name, &binding) in ctx.probe_names.iter().zip(&ctx.bindings) {
                let sample = Sample {
                    t: point.axis,
                    y: binding.eval_real(&point),
                };
                result.store_real(name, TraceKind::OperatingPoint, &[sample])?;
            }
        }
        netlist::Analysis::Dc {
            source,
            start,
            stop,
            step,
        } => {
            let samples = simulator
                .dc_sweep(&source, start, stop, step)
                .map_err(|e| map_core_error(&e, SimPhase::Dc, None, ir, probes, source_map))?;
            if ctx.control.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let mut trace_buf = Vec::with_capacity(samples.len());
            for (name, &binding) in ctx.probe_names.iter().zip(&ctx.bindings) {
                trace_buf.clear();
                for point in &samples {
                    trace_buf.push(Sample {
                        t: point.axis,
                        y: binding.eval_real(point),
                    });
                }
                result.store_real(name, TraceKind::Dc, &trace_buf)?;
            }
        }
        netlist::Analysis::Ac(grid) => {
            let samples = simulator
                .ac(&grid)
                .map_err(|e| map_core_error(&e, SimPhase::Ac, None, ir, probes, source_map))?;
            if ctx.control.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let mut trace_buf = Vec::with_capacity(samples.len());
            for (name, &binding) in ctx.probe_names.iter().zip(&ctx.bindings) {
                trace_buf.clear();
                let mut prev_phase: Option<f64> = None;
                for point in &samples {
                    let phasor = binding.eval_complex(point);
                    let raw_deg = phasor.arg().to_degrees();
                    let phase_deg = unwrap_phase_deg(prev_phase, raw_deg);
                    prev_phase = Some(phase_deg);
                    trace_buf.push(AcSample {
                        hz: point.frequency,
                        magnitude: phasor.norm(),
                        phase_deg,
                    });
                }
                result.store_ac(name, &trace_buf)?;
            }
        }
        netlist::Analysis::Transient { options, start } => {
            for name in &ctx.probe_names {
                result.store_real(name, TraceKind::Transient, &[])?;
            }
            let mut stream_err: Option<SimError> = None;
            let stop_s = options.stop;
            let run_res = simulator.transient_with(&options, |point| {
                let mut guard = ctx.control.state.lock().unwrap_or_else(|e| e.into_inner());
                while guard.paused && !guard.cancelled {
                    guard = ctx
                        .control
                        .cv
                        .wait(guard)
                        .unwrap_or_else(|e| e.into_inner());
                }
                if guard.cancelled {
                    return ControlFlow::Break(());
                }
                let progress = if stop_s > 0.0 {
                    Some((point.axis / stop_s).clamp(0.0, 1.0) as f32)
                } else {
                    None
                };
                guard.sim_state = SimState::Running {
                    sim_time_s: point.axis,
                    progress,
                };
                drop(guard);

                if point.axis < start {
                    return ControlFlow::Continue(());
                }

                for (idx, (name, &binding)) in ctx.probe_names.iter().zip(&ctx.bindings).enumerate()
                {
                    let sample = Sample {
                        t: point.axis,
                        y: binding.eval_real(point),
                    };
                    if let Some(ring) = ctx.rings.get_mut(idx) {
                        let _ = ring.push(sample);
                    }
                    if let Err(err) = result.append_real(name, sample) {
                        stream_err = Some(err);
                        return ControlFlow::Break(());
                    }
                }
                ControlFlow::Continue(())
            });

            if let Some(err) = stream_err {
                return Err(err);
            }
            run_res.map_err(|e| {
                // `risc_c::Error::Convergence` / `NonFinite` do not report the failing internal
                // solver step time, so `step_t` records the last observed transient output-sample
                // time (`None` if no transient sample was emitted yet or after `op`).
                let step_t =
                    ctx.control
                        .state
                        .lock()
                        .ok()
                        .and_then(|g| match g.sim_state {
                            SimState::Running { sim_time_s, .. }
                            | SimState::Paused { sim_time_s } => Some(sim_time_s),
                            _ => None,
                        });
                map_core_error(&e, SimPhase::Transient, step_t, ir, probes, source_map)
            })?;
        }
    }

    Ok(result)
}

/// Unwraps phase in degrees so consecutive points avoid ±360° discontinuities.
fn unwrap_phase_deg(prev_deg: Option<f64>, raw_deg: f64) -> f64 {
    if !raw_deg.is_finite() {
        return raw_deg;
    }
    let Some(prev) = prev_deg else {
        return raw_deg;
    };
    let mut delta = raw_deg - prev;
    while delta > 180.0 {
        delta -= 360.0;
    }
    while delta <= -180.0 {
        delta += 360.0;
    }
    prev + delta
}
