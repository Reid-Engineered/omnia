//! `NgspiceEngine`: isolated worker-process `SimEngine` adapter over dynamically loaded
//! `libngspice` (`SD1`, `SD2`, `SD5`, `SD12`, `SD13`, `SK2`, `SK11`, `SINV1`, `SINV5`, `SINV7`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use omnia_sim::{
    AcSample, AcSweep, Analysis, CircuitIr, DeviceKind, DeviceOrigin, EngineKind,
    LoweredAnalysisKind, MAX_PROBES, NodeId, ProbeSpec, ProbeTarget, ResolvedProbe,
    ResolvedProbeTarget, Sample, SampleRingProducer, SimEngine, SimError, SimPhase, SimResult,
    SimRunHandle, SimState, SolverOptions, SourceMap, TraceKind, emit_netlist_with,
    format_spice_number,
};

use crate::error::{WorkerErrorContext, map_worker_error};
use crate::protocol::{Request, Response, read_response, validate_batch_size, write_request};

/// Default transient streaming batch size (points per binary IPC frame).
pub const DEFAULT_BATCH_SIZE: u32 = 256;

/// Configuration for [`NgspiceEngine`].
#[derive(Debug, Clone)]
pub struct NgspiceConfig {
    /// Explicit path to `omnia-ngspice-worker`. If `None`, discovered from `OMNIA_NGSPICE_WORKER`,
    /// beside the current executable, in its [`RELEASE_BUNDLE_SUBDIR`], or in its parent directory.
    pub worker_bin: Option<PathBuf>,
    /// Explicit path to `libngspice` (`libngspice-0.dll` / `libngspice.so` / `libngspice.dylib`).
    /// If `None`, discovered from `OMNIA_NGSPICE_LIB`, `NGSPICE_LIB`, or adjacent to the worker.
    pub lib_path: Option<PathBuf>,
    /// Solver tolerance and temperature options (`SK2`, `SK3`).
    pub options: SolverOptions,
    /// Transient IPC streaming batch size (`1..=MAX_BATCH_POINTS`).
    pub batch_size: u32,
}

impl Default for NgspiceConfig {
    fn default() -> Self {
        Self {
            worker_bin: None,
            lib_path: None,
            options: SolverOptions::INTERACTIVE,
            batch_size: DEFAULT_BATCH_SIZE,
        }
    }
}

/// `SimEngine` implementation backed by an isolated `omnia-ngspice-worker` subprocess loading
/// replaceable `libngspice` (`SD5`, `SD12`).
#[derive(Debug, Clone)]
pub struct NgspiceEngine {
    config: NgspiceConfig,
}

impl Default for NgspiceEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl NgspiceEngine {
    /// Creates an `NgspiceEngine` with interactive `SK2` options and automatic worker/library
    /// discovery.
    pub fn new() -> Self {
        Self {
            config: NgspiceConfig::default(),
        }
    }

    /// Creates an `NgspiceEngine` with explicit `SK2` / `SK3` solver options.
    pub fn with_options(options: SolverOptions) -> Result<Self, SimError> {
        Self::with_config(NgspiceConfig {
            options,
            ..NgspiceConfig::default()
        })
    }

    /// Creates an `NgspiceEngine` with explicit worker binary and `libngspice` paths.
    pub fn with_paths(worker_bin: PathBuf, lib_path: PathBuf) -> Self {
        Self {
            config: NgspiceConfig {
                worker_bin: Some(worker_bin),
                lib_path: Some(lib_path),
                ..NgspiceConfig::default()
            },
        }
    }

    /// Creates an `NgspiceEngine` from a validated [`NgspiceConfig`].
    pub fn with_config(config: NgspiceConfig) -> Result<Self, SimError> {
        config
            .options
            .validate()
            .map_err(|_| SimError::InvalidRequest("invalid solver options"))?;
        validate_batch_size(config.batch_size)
            .map_err(|_| SimError::InvalidRequest("invalid streaming batch size"))?;
        Ok(Self { config })
    }

    /// Returns the solver options configured on this engine.
    pub fn options(&self) -> &SolverOptions {
        &self.config.options
    }

    /// Returns the resolved `(worker_bin, lib_path)` pair if both exist on disk.
    pub fn resolve_paths(&self) -> Result<(PathBuf, PathBuf), SimError> {
        let worker_bin = resolve_worker_bin(self.config.worker_bin.as_deref())
            .ok_or(SimError::EngineUnavailable)?;
        let lib_path = resolve_lib_path(self.config.lib_path.as_deref(), &worker_bin)
            .ok_or(SimError::EngineUnavailable)?;
        Ok((worker_bin, lib_path))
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

    /// Starts a run and also returns the spawned worker process PID (useful for `SINV5` orphan
    /// process verification tests).
    pub fn start_with_pid(
        &self,
        ir: Arc<CircuitIr>,
        source_map: Option<Arc<SourceMap>>,
        analysis: Analysis,
        probes: Vec<ProbeSpec>,
        rings: Vec<SampleRingProducer>,
    ) -> Result<(Box<dyn SimRunHandle>, u32), SimError> {
        let handle = self.start_handle(ir, source_map, analysis, probes, rings)?;
        let pid = handle.worker_pid;
        Ok((Box::new(handle), pid))
    }

    fn start_internal(
        &self,
        ir: Arc<CircuitIr>,
        source_map: Option<Arc<SourceMap>>,
        analysis: Analysis,
        probes: Vec<ProbeSpec>,
        rings: Vec<SampleRingProducer>,
    ) -> Result<Box<dyn SimRunHandle>, SimError> {
        let handle = self.start_handle(ir, source_map, analysis, probes, rings)?;
        Ok(Box::new(handle))
    }

    fn start_handle(
        &self,
        ir: Arc<CircuitIr>,
        source_map: Option<Arc<SourceMap>>,
        analysis: Analysis,
        probes: Vec<ProbeSpec>,
        rings: Vec<SampleRingProducer>,
    ) -> Result<NgspiceRunHandle, SimError> {
        let resolved_probes = resolve_probes(&ir, &probes, source_map.as_deref())?;
        if !rings.is_empty() && rings.len() != resolved_probes.len() {
            return Err(SimError::InvalidRequest(
                "ring count must be empty or match probe count",
            ));
        }

        let (deck, run_kind) =
            build_deck_and_kind(&ir, source_map.as_deref(), &analysis, &self.config.options)?;
        let (worker_bin, lib_path) = self.resolve_paths()?;

        let (raw_vectors, raw_to_probe_name, bindings) = build_signal_bindings(&resolved_probes);
        let probe_names: Vec<String> = resolved_probes.into_iter().map(|p| p.name).collect();
        let netlist_lines: Vec<String> = deck.lines().map(str::to_owned).collect();

        let SpawnedWorker {
            child,
            stdin,
            mut stdout,
            kill_gate,
        } = spawn_worker(&worker_bin, &lib_path)?;
        let worker_pid = child.id();

        // Guard the worker `Ready` handshake with a bounded deadline so a hung `dlopen` or
        // `ngSpice_Init` cannot stall the caller indefinitely.
        let init_resp = read_ready_with_timeout(&mut stdout, &kill_gate, Duration::from_secs(10));
        match init_resp {
            Ok(Some(Response::Ready)) => {}
            Ok(Some(Response::Error {
                kind,
                message,
                detail_lines,
            })) => {
                kill_gate.terminate_and_reap(child);
                let err_ctx = WorkerErrorContext {
                    phase: run_kind.phase(),
                    step_t: None,
                    ir: &ir,
                    probes: &probes,
                    raw_to_probe_name: &raw_to_probe_name,
                    source_map: source_map.as_deref(),
                };
                return Err(map_worker_error(kind, &message, &detail_lines, &err_ctx));
            }
            Ok(_) | Err(_) => {
                kill_gate.terminate_and_reap(child);
                return Err(SimError::EngineUnavailable);
            }
        }

        let stdin = Arc::new(Mutex::new(stdin));
        let supports_pause = matches!(run_kind, RunKind::Tran { .. });
        let control = Arc::new(RunControl {
            state: Mutex::new(ControlState {
                sim_state: SimState::Running {
                    sim_time_s: 0.0,
                    progress: None,
                },
                supports_pause,
                paused: false,
                pause_ack: false,
                cancelled: false,
                finished: false,
            }),
            cv: Condvar::new(),
        });

        let request = match run_kind {
            RunKind::Op => Request::RunOp {
                probes: raw_vectors,
                netlist: netlist_lines,
            },
            RunKind::Dc => Request::RunDc {
                probes: raw_vectors,
                netlist: netlist_lines,
            },
            RunKind::Ac => Request::RunAc {
                probes: raw_vectors,
                netlist: netlist_lines,
            },
            RunKind::Tran { .. } => Request::RunTran {
                probes: raw_vectors,
                netlist: netlist_lines,
                batch_size: self.config.batch_size,
            },
        };

        if stdin
            .lock()
            .map_err(|_| ())
            .and_then(|mut w| write_request(&mut *w, &request).map_err(|_| ()))
            .is_err()
        {
            kill_gate.terminate_and_reap(child);
            return Err(SimError::WorkerCrashed);
        }

        let monitor_ctx = MonitorContext {
            ir,
            probes,
            source_map,
            run_kind,
            probe_names,
            raw_to_probe_name,
            bindings,
            rings,
            stdin: Arc::clone(&stdin),
            stdout,
            child: ReapOnDrop::new(child, Arc::clone(&kill_gate)),
            control: Arc::clone(&control),
        };
        let worker_control = Arc::clone(&control);
        let monitor = std::thread::Builder::new()
            .name("omnia-ngspice-monitor".into())
            .spawn(move || {
                let outcome = run_monitor(monitor_ctx);
                let mut guard = worker_control
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                guard.paused = false;
                guard.finished = true;
                guard.sim_state = match &outcome {
                    Ok(_) => SimState::Completed,
                    Err(err) => SimState::Failed(err.clone()),
                };
                worker_control.cv.notify_all();
                outcome
            })
            .map_err(|_| SimError::EngineUnavailable)?;

        Ok(NgspiceRunHandle {
            worker_pid,
            stdin,
            kill_gate,
            control,
            monitor: Some(monitor),
        })
    }
}

impl SimEngine for NgspiceEngine {
    fn kind(&self) -> EngineKind {
        EngineKind::Ngspice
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

#[derive(Debug, Clone, Copy)]
enum RunKind {
    Op,
    Dc,
    Ac,
    Tran { start_s: f64, stop_s: f64 },
}

impl RunKind {
    fn phase(self) -> SimPhase {
        match self {
            Self::Op => SimPhase::OperatingPoint,
            Self::Dc => SimPhase::Dc,
            Self::Ac => SimPhase::Ac,
            Self::Tran { .. } => SimPhase::Transient,
        }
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
    pause_ack: bool,
    cancelled: bool,
    finished: bool,
}

struct NgspiceRunHandle {
    worker_pid: u32,
    stdin: Arc<Mutex<BufWriter<ChildStdin>>>,
    kill_gate: Arc<KillGate>,
    control: Arc<RunControl>,
    monitor: Option<JoinHandle<Result<SimResult, SimError>>>,
}

impl SimRunHandle for NgspiceRunHandle {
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
        let prev_state = match &guard.sim_state {
            SimState::Running { .. } => {
                let prev = guard.sim_state.clone();
                guard.paused = true;
                guard.pause_ack = false;
                prev
            }
            SimState::Paused { .. } => return Ok(()),
            SimState::Idle | SimState::Completed | SimState::Failed(_) => {
                return Err(SimError::InvalidRequest(
                    "cannot pause a simulation that is not running",
                ));
            }
        };
        drop(guard);

        let write_ok = self
            .stdin
            .lock()
            .map(|mut w| write_request(&mut *w, &Request::Pause).is_ok())
            .unwrap_or(false);
        if !write_ok {
            let mut guard = self.control.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.paused = false;
            guard.pause_ack = false;
            if !guard.finished && !guard.cancelled {
                guard.sim_state = prev_state;
            }
            return Err(SimError::InvalidRequest(
                "failed to deliver pause request to worker",
            ));
        }

        // Wait for worker `Paused` acknowledgement (or completion/cancel). Only report `Paused`
        // once the worker actually halted; otherwise roll back to the live state.
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut guard = self.control.state.lock().unwrap_or_else(|e| e.into_inner());
        while guard.paused && !guard.pause_ack && !guard.finished && !guard.cancelled {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            let (next, _) = self
                .control
                .cv
                .wait_timeout(guard, rem)
                .unwrap_or_else(|e| e.into_inner());
            guard = next;
        }
        if guard.pause_ack {
            Ok(())
        } else {
            let timed_out_live = !guard.finished && !guard.cancelled;
            guard.paused = false;
            guard.pause_ack = false;
            if timed_out_live {
                guard.sim_state = prev_state;
            }
            drop(guard);
            if timed_out_live && let Ok(mut w) = self.stdin.lock() {
                let _ = write_request(&mut *w, &Request::Resume);
            }
            Err(SimError::InvalidRequest(
                "simulation did not pause before finishing or timing out",
            ))
        }
    }

    fn resume(&self) -> Result<(), SimError> {
        let mut guard = self.control.state.lock().unwrap_or_else(|e| e.into_inner());
        match &guard.sim_state {
            SimState::Paused { sim_time_s } => {
                let t = *sim_time_s;
                guard.paused = false;
                guard.pause_ack = false;
                guard.sim_state = SimState::Running {
                    sim_time_s: t,
                    progress: None,
                };
            }
            SimState::Running { .. } => return Ok(()),
            SimState::Idle | SimState::Completed | SimState::Failed(_) => {
                return Err(SimError::InvalidRequest(
                    "cannot resume a simulation that is not paused",
                ));
            }
        }
        drop(guard);

        if let Ok(mut w) = self.stdin.lock() {
            let _ = write_request(&mut *w, &Request::Resume);
        }
        Ok(())
    }

    fn cancel(&self) {
        {
            let mut guard = self.control.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.cancelled = true;
            guard.paused = false;
            self.control.cv.notify_all();
        }
        // Per `SD5` (decided from `S0.3`): kill the isolated worker directly on Stop/cancel so
        // cancellation finishes well within `SK11`/`SB4` (< 100 ms) on all platforms (avoiding
        // Windows `ngspice` `bg_halt`'s 100 ms poll sleep). The monitor thread always reaps the
        // child (`SINV5`).
        self.kill_gate.terminate_now();
    }

    fn wait(mut self: Box<Self>) -> Result<SimResult, SimError> {
        let Some(monitor) = self.monitor.take() else {
            return Err(SimError::WorkerCrashed);
        };
        match monitor.join() {
            Ok(result) => result,
            Err(_) => {
                let mut guard = self.control.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.paused = false;
                guard.finished = true;
                guard.sim_state = SimState::Failed(SimError::WorkerCrashed);
                Err(SimError::WorkerCrashed)
            }
        }
    }
}

impl Drop for NgspiceRunHandle {
    fn drop(&mut self) {
        if let Some(monitor) = self.monitor.take() {
            self.cancel();
            let _ = monitor.join();
        }
    }
}

/// RAII guard guaranteeing the spawned `Child` is always killed and reaped even if thread
/// spawning or an early error path drops `MonitorContext` (`SINV5`).
struct ReapOnDrop {
    child: Option<Child>,
    kill_gate: Arc<KillGate>,
}

impl ReapOnDrop {
    fn new(child: Child, kill_gate: Arc<KillGate>) -> Self {
        Self {
            child: Some(child),
            kill_gate,
        }
    }

    fn try_reap(&mut self) -> bool {
        if let Some(child) = self.child.as_mut()
            && self.kill_gate.try_reap(child)
        {
            self.child = None;
            return true;
        }
        false
    }

    fn terminate_and_reap(mut self) {
        if let Some(child) = self.child.take() {
            self.kill_gate.terminate_and_reap(child);
        }
    }
}

impl Drop for ReapOnDrop {
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            self.kill_gate.terminate_and_reap(child);
        }
    }
}

struct MonitorContext {
    ir: Arc<CircuitIr>,
    probes: Vec<ProbeSpec>,
    source_map: Option<Arc<SourceMap>>,
    run_kind: RunKind,
    probe_names: Vec<String>,
    raw_to_probe_name: BTreeMap<String, String>,
    bindings: Vec<SignalBinding>,
    rings: Vec<SampleRingProducer>,
    stdin: Arc<Mutex<BufWriter<ChildStdin>>>,
    stdout: BufReader<ChildStdout>,
    child: ReapOnDrop,
    control: Arc<RunControl>,
}

fn run_monitor(mut ctx: MonitorContext) -> Result<SimResult, SimError> {
    let outcome = drive_worker_session(&mut ctx);

    // Ensure the worker exits cleanly or is terminated, and ALWAYS reap `child.wait()` (`SINV5`).
    if outcome.is_ok() && !ctx.control.is_cancelled() {
        if let Ok(mut w) = ctx.stdin.lock() {
            let _ = write_request(&mut *w, &Request::Shutdown);
        }
        let deadline = Instant::now() + Duration::from_millis(50);
        loop {
            if ctx.child.try_reap() {
                return outcome;
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    ctx.child.terminate_and_reap();
    outcome
}

fn drive_worker_session(ctx: &mut MonitorContext) -> Result<SimResult, SimError> {
    let mut result = SimResult::new(&ctx.ir);
    let mut buf = Vec::with_capacity(64 * 1024);

    match ctx.run_kind {
        RunKind::Op => {
            let resp = read_next_or_cancel(&mut ctx.stdout, &mut buf, &ctx.control)?;
            match resp {
                Response::OpResult { values } => {
                    for (name, &binding) in ctx.probe_names.iter().zip(&ctx.bindings) {
                        let y = binding.eval_real(&values)?;
                        result.store_real(
                            name,
                            TraceKind::OperatingPoint,
                            &[Sample { t: 0.0, y }],
                        )?;
                    }
                    Ok(result)
                }
                Response::Error {
                    kind,
                    message,
                    detail_lines,
                } => Err(map_worker_error(
                    kind,
                    &message,
                    &detail_lines,
                    &WorkerErrorContext {
                        phase: SimPhase::OperatingPoint,
                        step_t: None,
                        ir: &ctx.ir,
                        probes: &ctx.probes,
                        raw_to_probe_name: &ctx.raw_to_probe_name,
                        source_map: ctx.source_map.as_deref(),
                    },
                )),
                Response::Cancelled { .. } => Err(SimError::Cancelled),
                _ => Err(SimError::WorkerCrashed),
            }
        }
        RunKind::Dc => {
            for name in &ctx.probe_names {
                result.store_real(name, TraceKind::Dc, &[])?;
            }
            loop {
                let resp = read_next_or_cancel(&mut ctx.stdout, &mut buf, &ctx.control)?;
                match resp {
                    Response::DcResult {
                        channels,
                        points,
                        data,
                    } => {
                        let stride = 1usize + channels as usize;
                        for i in 0..points as usize {
                            let row = &data[i * stride..(i + 1) * stride];
                            for (name, &binding) in ctx.probe_names.iter().zip(&ctx.bindings) {
                                let y = binding.eval_real(&row[1..])?;
                                result.append_real(name, Sample { t: row[0], y })?;
                            }
                        }
                    }
                    Response::RunDone { .. } => return Ok(result),
                    Response::Error {
                        kind,
                        message,
                        detail_lines,
                    } => {
                        return Err(map_worker_error(
                            kind,
                            &message,
                            &detail_lines,
                            &WorkerErrorContext {
                                phase: SimPhase::Dc,
                                step_t: None,
                                ir: &ctx.ir,
                                probes: &ctx.probes,
                                raw_to_probe_name: &ctx.raw_to_probe_name,
                                source_map: ctx.source_map.as_deref(),
                            },
                        ));
                    }
                    Response::Cancelled { .. } => return Err(SimError::Cancelled),
                    _ => return Err(SimError::WorkerCrashed),
                }
            }
        }
        RunKind::Ac => {
            for name in &ctx.probe_names {
                result.store_ac(name, &[])?;
            }
            let mut prev_phases: Vec<Option<f64>> = vec![None; ctx.probe_names.len()];
            loop {
                let resp = read_next_or_cancel(&mut ctx.stdout, &mut buf, &ctx.control)?;
                match resp {
                    Response::AcResult {
                        channels,
                        points,
                        data,
                    } => {
                        let stride = 1usize + 2 * (channels as usize);
                        for i in 0..points as usize {
                            let row = &data[i * stride..(i + 1) * stride];
                            for (idx, (name, &binding)) in
                                ctx.probe_names.iter().zip(&ctx.bindings).enumerate()
                            {
                                let (re, im) = binding.eval_complex(&row[1..])?;
                                let magnitude = re.hypot(im);
                                let raw_deg = im.atan2(re).to_degrees();
                                let phase_deg = unwrap_phase_deg(prev_phases[idx], raw_deg);
                                prev_phases[idx] = Some(phase_deg);
                                result.append_ac(
                                    name,
                                    AcSample {
                                        hz: row[0],
                                        magnitude,
                                        phase_deg,
                                    },
                                )?;
                            }
                        }
                    }
                    Response::RunDone { .. } => return Ok(result),
                    Response::Error {
                        kind,
                        message,
                        detail_lines,
                    } => {
                        return Err(map_worker_error(
                            kind,
                            &message,
                            &detail_lines,
                            &WorkerErrorContext {
                                phase: SimPhase::Ac,
                                step_t: None,
                                ir: &ctx.ir,
                                probes: &ctx.probes,
                                raw_to_probe_name: &ctx.raw_to_probe_name,
                                source_map: ctx.source_map.as_deref(),
                            },
                        ));
                    }
                    Response::Cancelled { .. } => return Err(SimError::Cancelled),
                    _ => return Err(SimError::WorkerCrashed),
                }
            }
        }
        RunKind::Tran { start_s, stop_s } => {
            for name in &ctx.probe_names {
                result.store_real(name, TraceKind::Transient, &[])?;
            }
            let mut last_t: Option<f64> = None;
            loop {
                let resp = read_next_or_cancel(&mut ctx.stdout, &mut buf, &ctx.control)?;
                match resp {
                    Response::SampleBatch {
                        channels,
                        points,
                        data,
                    } => {
                        let stride = 1usize + channels as usize;
                        for p in 0..points as usize {
                            if ctx.control.is_cancelled() {
                                return Err(SimError::Cancelled);
                            }
                            let row = &data[p * stride..(p + 1) * stride];
                            let t = row[0];
                            last_t = Some(t);
                            {
                                let mut guard =
                                    ctx.control.state.lock().unwrap_or_else(|e| e.into_inner());
                                if !guard.paused {
                                    let progress = if stop_s > 0.0 {
                                        Some((t / stop_s).clamp(0.0, 1.0) as f32)
                                    } else {
                                        None
                                    };
                                    guard.sim_state = SimState::Running {
                                        sim_time_s: t,
                                        progress,
                                    };
                                }
                            }
                            if t < start_s {
                                continue;
                            }
                            for (idx, (name, &binding)) in
                                ctx.probe_names.iter().zip(&ctx.bindings).enumerate()
                            {
                                let sample = Sample {
                                    t,
                                    y: binding.eval_real(&row[1..])?,
                                };
                                if let Some(ring) = ctx.rings.get_mut(idx) {
                                    let _ = ring.push(sample);
                                }
                                result.append_real(name, sample)?;
                            }
                        }
                    }
                    Response::Paused { sim_time_s } => {
                        let send_resume = {
                            let mut guard =
                                ctx.control.state.lock().unwrap_or_else(|e| e.into_inner());
                            if guard.paused {
                                guard.pause_ack = true;
                                guard.sim_state = SimState::Paused { sim_time_s };
                                ctx.control.cv.notify_all();
                                false
                            } else {
                                !guard.cancelled && !guard.finished
                            }
                        };
                        if send_resume && let Ok(mut w) = ctx.stdin.lock() {
                            let _ = write_request(&mut *w, &Request::Resume);
                        }
                    }
                    Response::Resumed => {
                        let mut guard = ctx.control.state.lock().unwrap_or_else(|e| e.into_inner());
                        if !guard.paused && !guard.cancelled {
                            let t = last_t.unwrap_or(0.0);
                            let progress = if stop_s > 0.0 {
                                Some((t / stop_s).clamp(0.0, 1.0) as f32)
                            } else {
                                None
                            };
                            guard.sim_state = SimState::Running {
                                sim_time_s: t,
                                progress,
                            };
                        }
                    }
                    Response::RunDone { .. } => return Ok(result),
                    Response::Cancelled { .. } => return Err(SimError::Cancelled),
                    Response::Error {
                        kind,
                        message,
                        detail_lines,
                    } => {
                        return Err(map_worker_error(
                            kind,
                            &message,
                            &detail_lines,
                            &WorkerErrorContext {
                                phase: SimPhase::Transient,
                                step_t: last_t,
                                ir: &ctx.ir,
                                probes: &ctx.probes,
                                raw_to_probe_name: &ctx.raw_to_probe_name,
                                source_map: ctx.source_map.as_deref(),
                            },
                        ));
                    }
                    _ => return Err(SimError::WorkerCrashed),
                }
            }
        }
    }
}

fn read_ready_with_timeout(
    stdout: &mut BufReader<ChildStdout>,
    kill_gate: &Arc<KillGate>,
    timeout: Duration,
) -> io::Result<Option<Response>> {
    let done = Arc::new((Mutex::new(false), Condvar::new()));
    let done_bg = Arc::clone(&done);
    let kill_bg = Arc::clone(kill_gate);
    let watchdog = std::thread::Builder::new()
        .name("omnia-ngspice-init-watchdog".into())
        .spawn(move || {
            let (lock, cv) = &*done_bg;
            let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            let (guard, _) = cv
                .wait_timeout_while(guard, timeout, |finished| !*finished)
                .unwrap_or_else(|e| e.into_inner());
            if !*guard {
                kill_bg.terminate_now();
            }
        })
        .ok();

    let mut init_buf = Vec::with_capacity(4096);
    let res = read_response(stdout, &mut init_buf);
    {
        let (lock, cv) = &*done;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        *guard = true;
        cv.notify_all();
    }
    if let Some(handle) = watchdog {
        let _ = handle.join();
    }
    res
}

fn read_next_or_cancel(
    stdout: &mut BufReader<ChildStdout>,
    buf: &mut Vec<u8>,
    control: &RunControl,
) -> Result<Response, SimError> {
    match read_response(stdout, buf) {
        Ok(Some(resp)) => Ok(resp),
        Ok(None) | Err(_) => {
            if control.is_cancelled() {
                Err(SimError::Cancelled)
            } else {
                Err(SimError::WorkerCrashed)
            }
        }
    }
}

#[derive(Clone, Copy)]
enum SignalScalar {
    Ground,
    RawIndex(usize),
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
    fn eval_real(self, raw: &[f64]) -> Result<f64, SimError> {
        match self {
            Self::Single(s) => eval_scalar_real(raw, s),
            Self::Negated(s) => {
                let v = -eval_scalar_real(raw, s)?;
                Ok(if v == 0.0 { 0.0 } else { v })
            }
            Self::Diff { pos, neg } => {
                Ok(eval_scalar_real(raw, pos)? - eval_scalar_real(raw, neg)?)
            }
        }
    }

    fn eval_complex(self, raw_re_im: &[f64]) -> Result<(f64, f64), SimError> {
        match self {
            Self::Single(s) => eval_scalar_complex(raw_re_im, s),
            Self::Negated(s) => {
                let (re, im) = eval_scalar_complex(raw_re_im, s)?;
                let re = -re;
                let im = -im;
                Ok((
                    if re == 0.0 { 0.0 } else { re },
                    if im == 0.0 { 0.0 } else { im },
                ))
            }
            Self::Diff { pos, neg } => {
                let (pr, pi) = eval_scalar_complex(raw_re_im, pos)?;
                let (nr, ni) = eval_scalar_complex(raw_re_im, neg)?;
                Ok((pr - nr, pi - ni))
            }
        }
    }
}

#[inline]
fn eval_scalar_real(raw: &[f64], scalar: SignalScalar) -> Result<f64, SimError> {
    match scalar {
        SignalScalar::Ground => Ok(0.0),
        SignalScalar::RawIndex(idx) => raw.get(idx).copied().ok_or(SimError::WorkerCrashed),
    }
}

#[inline]
fn eval_scalar_complex(raw_re_im: &[f64], scalar: SignalScalar) -> Result<(f64, f64), SimError> {
    match scalar {
        SignalScalar::Ground => Ok((0.0, 0.0)),
        SignalScalar::RawIndex(idx) => {
            let base = idx * 2;
            match (raw_re_im.get(base), raw_re_im.get(base + 1)) {
                (Some(&re), Some(&im)) => Ok((re, im)),
                _ => Err(SimError::WorkerCrashed),
            }
        }
    }
}

fn build_signal_bindings(
    probes: &[ResolvedProbe],
) -> (Vec<String>, BTreeMap<String, String>, Vec<SignalBinding>) {
    let mut raw_vectors: Vec<String> = Vec::new();
    let mut index_by_raw: BTreeMap<String, usize> = BTreeMap::new();
    let mut raw_to_probe_name: BTreeMap<String, String> = BTreeMap::new();
    let mut bindings = Vec::with_capacity(probes.len());

    let mut intern = |raw_name: String, probe_name: &str| -> SignalScalar {
        let key = raw_name.to_ascii_lowercase();
        if let Some(&idx) = index_by_raw.get(&key) {
            return SignalScalar::RawIndex(idx);
        }
        let idx = raw_vectors.len();
        raw_vectors.push(key.clone());
        index_by_raw.insert(key.clone(), idx);
        raw_to_probe_name
            .entry(key)
            .or_insert_with(|| probe_name.to_owned());
        SignalScalar::RawIndex(idx)
    };

    for probe in probes {
        let binding = match &probe.target {
            ResolvedProbeTarget::NodeVoltage(node) => {
                if node.is_ground() {
                    SignalBinding::Single(SignalScalar::Ground)
                } else {
                    SignalBinding::Single(intern(node.spice_name(), &probe.name))
                }
            }
            ResolvedProbeTarget::DiffVoltage { pos, neg } => {
                let pos_slot = if pos.is_ground() {
                    SignalScalar::Ground
                } else {
                    intern(pos.spice_name(), &probe.name)
                };
                let neg_slot = if neg.is_ground() {
                    SignalScalar::Ground
                } else {
                    intern(neg.spice_name(), &probe.name)
                };
                SignalBinding::Diff {
                    pos: pos_slot,
                    neg: neg_slot,
                }
            }
            ResolvedProbeTarget::BranchCurrent {
                spice_name,
                negated,
                ..
            } => {
                let raw = format!("{}#branch", spice_name.to_ascii_lowercase());
                let scalar = intern(raw, &probe.name);
                if *negated {
                    SignalBinding::Negated(scalar)
                } else {
                    SignalBinding::Single(scalar)
                }
            }
        };
        bindings.push(binding);
    }

    (raw_vectors, raw_to_probe_name, bindings)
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

fn build_deck_and_kind(
    ir: &CircuitIr,
    source_map: Option<&SourceMap>,
    analysis: &Analysis,
    options: &SolverOptions,
) -> Result<(String, RunKind), SimError> {
    if let Some(sm) = source_map {
        let lowered = ir
            .resolve_analysis(analysis, sm)
            .map_err(|_| SimError::InvalidRequest("invalid analysis parameters or source"))?;
        let deck = emit_netlist_with(ir, &lowered, options)
            .map_err(|_| SimError::InvalidRequest("invalid solver options or lowered analysis"))?;
        let kind = run_kind_from_lowered(lowered.kind());
        return Ok((deck, kind));
    }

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

    let base_deck = ir
        .emit_netlist_with_options(options)
        .map_err(|_| SimError::InvalidRequest("invalid solver options or lowered analysis"))?;
    if matches_lowered {
        return Ok((base_deck, run_kind_from_lowered(lowered)));
    }

    let (card, kind) = format_override_analysis_card(analysis)?;
    let rewritten = replace_analysis_card(&base_deck, &card);
    Ok((rewritten, kind))
}

fn run_kind_from_lowered(kind: &LoweredAnalysisKind) -> RunKind {
    match kind {
        LoweredAnalysisKind::Op => RunKind::Op,
        LoweredAnalysisKind::Dc { .. } => RunKind::Dc,
        LoweredAnalysisKind::Ac { .. } => RunKind::Ac,
        LoweredAnalysisKind::Tran {
            start_s, stop_s, ..
        } => RunKind::Tran {
            start_s: start_s.get(),
            stop_s: stop_s.get(),
        },
    }
}

fn format_override_analysis_card(analysis: &Analysis) -> Result<(String, RunKind), SimError> {
    match *analysis {
        Analysis::Op => Ok((".op".to_owned(), RunKind::Op)),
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
            let s_step = format_spice_number(step_s)
                .ok_or(SimError::InvalidRequest("invalid transient step"))?;
            let s_stop = format_spice_number(stop_s)
                .ok_or(SimError::InvalidRequest("invalid transient stop"))?;
            let mut card = format!(".tran {s_step} {s_stop}");
            if let Some(tmax) = max_step_s {
                if !tmax.is_finite() || tmax <= 0.0 {
                    return Err(SimError::InvalidRequest("invalid transient max_step"));
                }
                let s_start = format_spice_number(start_s)
                    .ok_or(SimError::InvalidRequest("invalid transient start"))?;
                let s_tmax = format_spice_number(tmax)
                    .ok_or(SimError::InvalidRequest("invalid transient max_step"))?;
                card.push(' ');
                card.push_str(&s_start);
                card.push(' ');
                card.push_str(&s_tmax);
            } else if start_s > 0.0 {
                let s_start = format_spice_number(start_s)
                    .ok_or(SimError::InvalidRequest("invalid transient start"))?;
                card.push(' ');
                card.push_str(&s_start);
            }
            if uic {
                card.push_str(" uic");
            }
            Ok((card, RunKind::Tran { start_s, stop_s }))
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
            let kw = match sweep {
                AcSweep::Dec => "dec",
                AcSweep::Oct => "oct",
                AcSweep::Lin => "lin",
            };
            let s_start = format_spice_number(f_start_hz)
                .ok_or(SimError::InvalidRequest("invalid AC start"))?;
            let s_stop = format_spice_number(f_stop_hz)
                .ok_or(SimError::InvalidRequest("invalid AC stop"))?;
            Ok((format!(".ac {kw} {points} {s_start} {s_stop}"), RunKind::Ac))
        }
        Analysis::Dc { .. } => Err(SimError::InvalidRequest(
            "DC sweep analysis override requires SourceMap or pre-lowered DC analysis",
        )),
    }
}

fn replace_analysis_card(deck: &str, new_card: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    let mut replaced = false;
    for line in deck.lines() {
        let lower = line.trim_start().to_ascii_lowercase();
        let is_analysis = lower == ".op"
            || lower.starts_with(".op ")
            || lower.starts_with(".dc ")
            || lower.starts_with(".ac ")
            || lower.starts_with(".tran ");
        if is_analysis && !replaced {
            lines.push(new_card);
            replaced = true;
        } else if lower == ".end" && !replaced {
            lines.push(new_card);
            lines.push(line);
            replaced = true;
        } else {
            lines.push(line);
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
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

fn worker_binary_name() -> &'static str {
    if cfg!(windows) {
        "omnia-ngspice-worker.exe"
    } else {
        "omnia-ngspice-worker"
    }
}

fn lib_candidate_names() -> &'static [&'static str] {
    if cfg!(windows) {
        &["libngspice-0.dll", "ngspice.dll", "libngspice.dll"]
    } else if cfg!(target_os = "macos") {
        &["libngspice.dylib", "libngspice.0.dylib"]
    } else {
        &["libngspice.so", "libngspice.so.0"]
    }
}

/// Subdirectory of the executable's directory that holds the audited `SD12` ngspice bundle
/// (`omnia-ngspice-worker`, the replaceable `libngspice` and its licence and source material) in
/// a release archive laid out by `scripts/package-release.{sh,ps1}` (`docs/release-plan.md`).
pub const RELEASE_BUNDLE_SUBDIR: &str = "ngspice";

/// Process inputs for worker and library discovery, captured once so the search order itself
/// is a pure function that tests can drive without mutating the process environment.
#[derive(Debug, Default, Clone)]
struct DiscoveryEnv {
    /// `OMNIA_NGSPICE_WORKER`.
    worker_override: Option<PathBuf>,
    /// `OMNIA_NGSPICE_LIB` then `NGSPICE_LIB`, in that priority order.
    lib_overrides: Vec<PathBuf>,
    /// Directory of the running executable (`std::env::current_exe`).
    exe_dir: Option<PathBuf>,
}

impl DiscoveryEnv {
    fn from_process() -> Self {
        Self {
            worker_override: std::env::var_os("OMNIA_NGSPICE_WORKER").map(PathBuf::from),
            lib_overrides: ["OMNIA_NGSPICE_LIB", "NGSPICE_LIB"]
                .iter()
                .filter_map(|var| std::env::var_os(var).map(PathBuf::from))
                .collect(),
            exe_dir: std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf)),
        }
    }
}

fn resolve_worker_bin(explicit: Option<&Path>) -> Option<PathBuf> {
    find_worker_bin(explicit, &DiscoveryEnv::from_process())
}

fn resolve_lib_path(explicit: Option<&Path>, worker_bin: &Path) -> Option<PathBuf> {
    find_lib_path(explicit, worker_bin, &DiscoveryEnv::from_process())
}

/// Worker search order: an explicit path (no fallback when it is missing), then
/// `OMNIA_NGSPICE_WORKER` when it names a file, then beside the executable, then the release
/// bundle subdirectory beside the executable, then the macOS `.app` bundle's
/// `../Resources/ngspice` directory, then the executable's parent directory (Cargo's
/// `target/<profile>/deps` test layout).
fn find_worker_bin(explicit: Option<&Path>, env: &DiscoveryEnv) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return p.is_file().then(|| p.to_path_buf());
    }
    if let Some(p) = &env.worker_override
        && p.is_file()
    {
        return Some(p.clone());
    }
    let name = worker_binary_name();
    let dir = env.exe_dir.as_deref()?;
    let mut candidates = vec![dir.join(name), dir.join(RELEASE_BUNDLE_SUBDIR).join(name)];
    if let Some(parent) = dir.parent() {
        candidates.push(
            parent
                .join("Resources")
                .join(RELEASE_BUNDLE_SUBDIR)
                .join(name),
        );
        candidates.push(parent.join(name));
    }
    candidates.into_iter().find(|c| c.is_file())
}

/// Library search order: an explicit path (no fallback when it is missing), then
/// `OMNIA_NGSPICE_LIB` and `NGSPICE_LIB` when they name a file (the LGPLv2.1 s.6 replacement
/// route), then beside the worker, then beside the executable.
fn find_lib_path(
    explicit: Option<&Path>,
    worker_bin: &Path,
    env: &DiscoveryEnv,
) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return p.is_file().then(|| p.to_path_buf());
    }
    if let Some(p) = env.lib_overrides.iter().find(|p| p.is_file()) {
        return Some(p.clone());
    }
    let dirs = [worker_bin.parent(), env.exe_dir.as_deref()];
    dirs.into_iter()
        .flatten()
        .flat_map(|dir| lib_candidate_names().iter().map(move |name| dir.join(name)))
        .find(|c| c.is_file())
}

struct SpawnedWorker {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    kill_gate: Arc<KillGate>,
}

fn spawn_worker(worker_bin: &Path, lib_path: &Path) -> Result<SpawnedWorker, SimError> {
    let mut cmd = Command::new(worker_bin);
    cmd.arg("--lib")
        .arg(lib_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    // The worker is a console program. Started from the GUI-subsystem `omnia-app`, which has no
    // console, Windows would open a new console window for it on every simulation run.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    // On Windows, if the library sits in a bundle directory with exempt runtime DLLs, ensure
    // that directory is searchable when `libloading` loads `libngspice-0.dll`.
    #[cfg(windows)]
    if let Some(lib_dir) = lib_path.parent() {
        let mut path_val = std::ffi::OsString::from(lib_dir.as_os_str());
        if let Some(existing) = std::env::var_os("PATH") {
            path_val.push(";");
            path_val.push(existing);
        }
        cmd.env("PATH", path_val);
    }

    let mut child = cmd.spawn().map_err(|_| SimError::EngineUnavailable)?;
    let kill_gate = Arc::new(KillGate::for_child(&child));
    let stdin = match child.stdin.take() {
        Some(s) => BufWriter::new(s),
        None => {
            kill_gate.terminate_and_reap(child);
            return Err(SimError::WorkerCrashed);
        }
    };
    let stdout = match child.stdout.take() {
        Some(s) => BufReader::with_capacity(64 * 1024, s),
        None => {
            kill_gate.terminate_and_reap(child);
            return Err(SimError::WorkerCrashed);
        }
    };
    Ok(SpawnedWorker {
        child,
        stdin,
        stdout,
        kill_gate,
    })
}

struct KillGate {
    state: Mutex<KillState>,
}

struct KillState {
    alive: bool,
    #[cfg(unix)]
    pid: u32,
    #[cfg(windows)]
    process_handle: usize,
}

#[cfg(windows)]
const HOST_KILL_EXIT_CODE: u32 = 0x5030_4B49;

impl KillGate {
    fn for_child(child: &Child) -> Self {
        #[cfg(unix)]
        let pid = child.id();
        #[cfg(windows)]
        let process_handle = duplicate_child_handle(child);
        Self {
            state: Mutex::new(KillState {
                alive: true,
                #[cfg(unix)]
                pid,
                #[cfg(windows)]
                process_handle,
            }),
        }
    }

    fn terminate_now(&self) {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.alive {
            return;
        }
        #[cfg(unix)]
        {
            unsafe extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            const SIGKILL: i32 = 9;
            if let Ok(pid) = i32::try_from(guard.pid)
                && pid > 0
            {
                unsafe {
                    kill(pid, SIGKILL);
                }
            }
        }
        #[cfg(windows)]
        {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn TerminateProcess(process: *mut std::ffi::c_void, exit_code: u32) -> i32;
            }
            if guard.process_handle != 0 {
                unsafe {
                    TerminateProcess(
                        guard.process_handle as *mut std::ffi::c_void,
                        HOST_KILL_EXIT_CODE,
                    );
                }
            }
        }
    }

    fn try_reap(&self, child: &mut Child) -> bool {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(child.try_wait(), Ok(Some(_))) {
            guard.alive = false;
            true
        } else {
            false
        }
    }

    fn terminate_and_reap(&self, mut child: Child) {
        self.terminate_now();
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.alive = false;
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(windows)]
impl Drop for KillGate {
    fn drop(&mut self) {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
        }
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.process_handle != 0 {
            unsafe {
                CloseHandle(guard.process_handle as *mut std::ffi::c_void);
            }
        }
    }
}

#[cfg(windows)]
fn duplicate_child_handle(child: &Child) -> usize {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    const DUPLICATE_SAME_ACCESS: u32 = 0x0000_0002;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn DuplicateHandle(
            src_proc: *mut c_void,
            src_handle: *mut c_void,
            dst_proc: *mut c_void,
            dst_handle: *mut *mut c_void,
            desired_access: u32,
            inherit_handle: i32,
            options: u32,
        ) -> i32;
    }
    let mut dup: *mut c_void = std::ptr::null_mut();
    let cur = unsafe { GetCurrentProcess() };
    let ok = unsafe {
        DuplicateHandle(
            cur,
            child.as_raw_handle(),
            cur,
            &mut dup,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if ok != 0 { dup as usize } else { 0 }
}

/// Checks whether a given OS PID is currently alive (`SINV5` orphan verification helper).
#[cfg(unix)]
pub fn pid_is_alive(pid: u32) -> io::Result<bool> {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let pid_i32 = i32::try_from(pid)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "pid exceeds i32"))?;
    let rc = unsafe { kill(pid_i32, 0) };
    if rc == 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        Some(3) /* ESRCH */ => Ok(false),
        Some(1) /* EPERM */ => Ok(true),
        _ => Err(err),
    }
}

/// Checks whether a given OS PID is currently alive (`SINV5` orphan verification helper).
#[cfg(windows)]
pub fn pid_is_alive(pid: u32) -> io::Result<bool> {
    use std::ffi::c_void;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    const ERROR_INVALID_PARAMETER: i32 = 87;
    const ERROR_ACCESS_DENIED: i32 = 5;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> *mut c_void;
        fn GetExitCodeProcess(process: *mut c_void, exit_code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        let err = io::Error::last_os_error();
        return match err.raw_os_error() {
            Some(ERROR_INVALID_PARAMETER) => Ok(false),
            Some(ERROR_ACCESS_DENIED) => Ok(true),
            _ => Err(err),
        };
    }
    let mut code: u32 = 0;
    let ok = unsafe { GetExitCodeProcess(handle, &mut code) };
    let err = if ok == 0 {
        Some(io::Error::last_os_error())
    } else {
        None
    };
    unsafe {
        CloseHandle(handle);
    }
    if let Some(e) = err {
        return Err(e);
    }
    Ok(code == STILL_ACTIVE)
}

#[cfg(test)]
mod discovery_tests {
    //! Release-archive discovery (`SD12`, `SINV11`, `docs/release-plan.md`): a freshly unpacked
    //! archive finds its co-located worker and `libngspice` with no environment variables, and
    //! the `OMNIA_NGSPICE_*` overrides still take precedence for LGPLv2.1 s.6 replacement.

    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "omnia-sim-ngspice-discovery-{tag}-{}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn touch(&self, rel: &str) -> PathBuf {
            let path = self.0.join(rel);
            fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
            fs::write(&path, b"").expect("write file");
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn lib_name() -> &'static str {
        lib_candidate_names()[0]
    }

    fn env_in(exe_dir: &Path) -> DiscoveryEnv {
        DiscoveryEnv {
            exe_dir: Some(exe_dir.to_path_buf()),
            ..DiscoveryEnv::default()
        }
    }

    #[test]
    fn release_layout_finds_bundle_subdir_worker_and_lib_without_env() {
        let root = TempDir::new("bundle");
        let worker = root.touch(&format!("{RELEASE_BUNDLE_SUBDIR}/{}", worker_binary_name()));
        let lib = root.touch(&format!("{RELEASE_BUNDLE_SUBDIR}/{}", lib_name()));
        let env = env_in(&root.0);
        let found_worker = find_worker_bin(None, &env).expect("worker found");
        assert_eq!(found_worker, worker);
        assert_eq!(find_lib_path(None, &found_worker, &env), Some(lib));
    }

    #[test]
    fn app_bundle_layout_finds_resources_ngspice_worker_and_lib_without_env() {
        let root = TempDir::new("app-bundle");
        let macos_dir = root.0.join("Omnia.app/Contents/MacOS");
        fs::create_dir_all(&macos_dir).expect("create MacOS dir");
        let worker = root.touch(&format!(
            "Omnia.app/Contents/Resources/{RELEASE_BUNDLE_SUBDIR}/{}",
            worker_binary_name()
        ));
        let lib = root.touch(&format!(
            "Omnia.app/Contents/Resources/{RELEASE_BUNDLE_SUBDIR}/{}",
            lib_name()
        ));
        let env = env_in(&macos_dir);
        let found_worker = find_worker_bin(None, &env).expect("worker found in Resources/ngspice");
        assert_eq!(found_worker, worker);
        assert_eq!(find_lib_path(None, &found_worker, &env), Some(lib));
    }

    #[test]
    fn co_located_worker_and_lib_are_found_and_preferred_over_bundle_subdir() {
        let root = TempDir::new("colocated");
        let worker = root.touch(worker_binary_name());
        let lib = root.touch(lib_name());
        root.touch(&format!("{RELEASE_BUNDLE_SUBDIR}/{}", worker_binary_name()));
        root.touch(&format!("{RELEASE_BUNDLE_SUBDIR}/{}", lib_name()));
        let env = env_in(&root.0);
        let found_worker = find_worker_bin(None, &env).expect("worker found");
        assert_eq!(found_worker, worker);
        assert_eq!(find_lib_path(None, &found_worker, &env), Some(lib));
    }

    #[test]
    fn parent_directory_worker_is_found_for_cargo_test_layout() {
        let root = TempDir::new("parent");
        let worker = root.touch(worker_binary_name());
        let deps = root.0.join("deps");
        fs::create_dir_all(&deps).expect("create deps");
        assert_eq!(find_worker_bin(None, &env_in(&deps)), Some(worker));
    }

    #[test]
    fn env_overrides_win_over_co_located_files() {
        let root = TempDir::new("override");
        let bundled_worker = root.touch(worker_binary_name());
        root.touch(lib_name());
        let custom_worker = root.touch(&format!("custom/{}", worker_binary_name()));
        let omnia_lib = root.touch(&format!("replacement/{}", lib_name()));
        let ngspice_lib = root.touch(&format!("other/{}", lib_name()));

        let mut env = env_in(&root.0);
        env.worker_override = Some(custom_worker.clone());
        env.lib_overrides = vec![omnia_lib.clone(), ngspice_lib.clone()];
        assert_eq!(find_worker_bin(None, &env), Some(custom_worker));
        assert_eq!(
            find_lib_path(None, &bundled_worker, &env),
            Some(omnia_lib),
            "OMNIA_NGSPICE_LIB outranks NGSPICE_LIB and the bundled library"
        );

        env.lib_overrides = vec![ngspice_lib.clone()];
        assert_eq!(
            find_lib_path(None, &bundled_worker, &env),
            Some(ngspice_lib)
        );
    }

    #[test]
    fn override_naming_no_file_falls_back_to_bundled_files() {
        let root = TempDir::new("missing-override");
        let worker = root.touch(worker_binary_name());
        let lib = root.touch(lib_name());
        let mut env = env_in(&root.0);
        env.worker_override = Some(root.0.join("absent-worker"));
        env.lib_overrides = vec![root.0.join("absent-lib")];
        assert_eq!(find_worker_bin(None, &env), Some(worker.clone()));
        assert_eq!(find_lib_path(None, &worker, &env), Some(lib));
    }

    #[test]
    fn explicit_paths_win_and_do_not_fall_back() {
        let root = TempDir::new("explicit");
        let worker = root.touch(worker_binary_name());
        root.touch(lib_name());
        let explicit_lib = root.touch(&format!("explicit/{}", lib_name()));
        let env = env_in(&root.0);
        assert_eq!(find_worker_bin(Some(&worker), &env), Some(worker.clone()));
        assert_eq!(
            find_lib_path(Some(&explicit_lib), &worker, &env),
            Some(explicit_lib)
        );
        let missing = root.0.join("missing");
        assert_eq!(find_worker_bin(Some(&missing), &env), None);
        assert_eq!(find_lib_path(Some(&missing), &worker, &env), None);
    }

    #[test]
    fn nothing_found_reports_none() {
        let root = TempDir::new("empty");
        let env = env_in(&root.0);
        assert_eq!(find_worker_bin(None, &env), None);
        assert_eq!(
            find_lib_path(None, &root.0.join(worker_binary_name()), &env),
            None
        );
        assert_eq!(find_worker_bin(None, &DiscoveryEnv::default()), None);
    }
}
