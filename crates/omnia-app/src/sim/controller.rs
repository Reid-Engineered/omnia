//! `SimController`: the per-workspace simulation state machine (S3.1; `SD1`, `SD2`,
//! `SD8`, `SD11`, `SK9`, `SQ7`).
//!
//! It owns one run at a time for the active document: analysis and engine selection,
//! the ERC gate, off-thread Pause/Stop and Resume over a [`SimRunHandle`], the live sim
//! time, and stale invalidation. A result is stale exactly when the live document's
//! `(lineage, revision)` pair no longer equals the pair captured when its snapshot was
//! taken (`XD7`) — so replacing the document at the same revision, a `SetParam`-only
//! edit, and an `UpdatePartDef` that changes neither topology nor text all stale it.
//! Editing while `Running` stops the run cleanly and marks the results stale (`SQ7`).

use crate::actions::{AnalysisChoice, EngineChoice, SimState};
use gpui::{Context, Entity, EventEmitter};
use omnia_circuit::{Bindings, Circuit};
use omnia_doc::{Doc, DocLineage};
use omnia_sim::{
    AcSweep, Analysis, EngineKind, ErcDiagnostic, ErcSeverity, LowerError, MAX_PROBES, ProbeSpec,
    SimEngine, SimError, SimResult, SimRunHandle, SimState as EngineState, SolverOptions,
    StaleBindings, blocks_run, run_erc,
};
use omnia_symbols::SymbolLibrary;
use std::{
    collections::BTreeSet,
    fmt,
    sync::{
        Arc, Mutex, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// `SK9` (`K13`): ERC runs 150 ms after the last revision change.
pub const ERC_DEBOUNCE: Duration = Duration::from_millis(150);
/// How often the controller mirrors a running handle's sim time into the UI.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Typed failure from simulation preparation or execution (`SD13`).
/// Displayed only at the UI edge rather than stringified inside the worker boundary.
#[derive(Clone, Debug, PartialEq)]
pub enum SimFailure {
    /// Snapshot bindings did not match the document `(lineage, revision)` (`CD18`).
    BindingsStale,
    /// ERC rejected stale bindings (`CD18`, `SD8`).
    Erc(StaleBindings),
    /// Deterministic circuit lowering failed (`SD7`).
    Lower(LowerError),
    /// Engine startup, execution, or worker error (`SD13`).
    Engine(SimError),
}

impl fmt::Display for SimFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BindingsStale => f.write_str("circuit bindings stale"),
            Self::Erc(err) => write!(f, "{err}"),
            Self::Lower(err) => write!(f, "{err}"),
            Self::Engine(err) => write!(f, "{err}"),
        }
    }
}

/// Lifecycle of the controller's one run (mirrors [`omnia_sim::SimState`] plus `Stale`).
#[derive(Clone, Debug, PartialEq)]
pub enum SimPhase {
    Idle,
    Running {
        sim_time_s: f64,
    },
    Paused {
        sim_time_s: f64,
    },
    Completed {
        sim_time_s: f64,
    },
    Failed(SimFailure),
    /// Results (or a stopped run) whose document has since changed (`SD11`, `SQ7`).
    Stale,
}

impl SimPhase {
    /// The `CommandState` projection the toolbar shows.
    pub fn command_state(&self) -> SimState {
        match self {
            Self::Idle | Self::Completed { .. } | Self::Stale => SimState::Idle,
            Self::Running { .. } => SimState::Running,
            Self::Paused { .. } => SimState::Paused,
            Self::Failed(_) => SimState::Failed,
        }
    }

    /// Sim time for the toolbar pill, if any run has produced one.
    pub fn sim_time_s(&self) -> Option<f64> {
        match self {
            Self::Running { sim_time_s }
            | Self::Paused { sim_time_s }
            | Self::Completed { sim_time_s } => Some(*sim_time_s),
            _ => None,
        }
    }
}

/// Events the workspace folds into `CommandState`, the status bar and the sheet.
#[derive(Clone, Debug, PartialEq)]
pub enum SimEvent {
    /// Phase, selection or sim time changed; re-sync `CommandState` from the controller.
    StateChanged,
    /// Fresh ERC diagnostics for the live document pair.
    ErcChanged,
}

/// Builds the engine for a run. Injected so tests can substitute a fake engine.
pub type EngineFactory = Arc<dyn Fn(EngineKind) -> Box<dyn SimEngine> + Send + Sync>;

fn build_real_engine(
    kind: EngineKind,
    options: SolverOptions,
) -> Result<Box<dyn SimEngine>, SimError> {
    match kind {
        EngineKind::Ngspice => {
            omnia_sim_ngspice::NgspiceEngine::with_options(options).map(|e| Box::new(e) as _)
        }
        EngineKind::RisC => {
            omnia_sim_risc::RiscEngine::with_options(options).map(|e| Box::new(e) as _)
        }
    }
}

type SharedHandle = Arc<Mutex<Option<Box<dyn SimRunHandle>>>>;

/// Builds the `omnia_sim::Analysis` for `choice` against `doc` (`SD2` defaults).
/// Runs off the UI thread during run preparation so the DC-sweep part scan never
/// stalls UI frames.
fn analysis_spec_for(choice: AnalysisChoice, doc: &Doc) -> Analysis {
    match choice {
        AnalysisChoice::Transient => Analysis::Tran {
            step_s: 1e-5,
            stop_s: 1e-2,
            start_s: 0.0,
            max_step_s: None,
            uic: false,
        },
        AnalysisChoice::AcSweep => Analysis::Ac {
            sweep: AcSweep::Dec,
            points: 10,
            f_start_hz: 10.0,
            f_stop_hz: 100_000.0,
        },
        AnalysisChoice::DcSweep => {
            // Deterministic single-source sweep over the lowest-named independent voltage
            // source, breaking ties by lowest `PartId`; lowering refuses the run with a
            // typed error when there is none.
            let source = doc
                .parts()
                .filter(|(_, part)| part.designator.starts_with('V'))
                .min_by(|(id_a, part_a), (id_b, part_b)| {
                    part_a
                        .designator
                        .cmp(&part_b.designator)
                        .then_with(|| id_a.cmp(id_b))
                })
                .map_or(omnia_doc::PartId(0), |(id, _)| id);
            Analysis::Dc {
                source,
                start: 0.0,
                stop: 5.0,
                step: 0.05,
            }
        }
        AnalysisChoice::DcOp => Analysis::Op,
    }
}

/// Collects deterministic voltage probes for connected non-ground nets (`SD4`, `SD7`, `SK12`),
/// prioritizing explicitly labelled nets before unlabelled nets up to [`MAX_PROBES`].
fn collect_default_probes(doc: &Doc, bindings: &Bindings<'_>) -> Vec<ProbeSpec> {
    let mut labelled: Vec<(String, omnia_doc::NetId)> = Vec::new();
    let mut unlabelled: Vec<omnia_doc::NetId> = Vec::new();

    for bnet in bindings.nets() {
        if bnet.is_ground_reference() || bnet.pins.is_empty() {
            continue;
        }
        let best_label = bnet
            .labels
            .iter()
            .filter_map(|&id| doc.label(id))
            .map(|label| label.text.trim())
            .filter(|text| !text.is_empty())
            .min();
        if let Some(label) = best_label {
            labelled.push((label.to_owned(), bnet.net));
        } else {
            unlabelled.push(bnet.net);
        }
    }

    labelled.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut used_names: BTreeSet<String> = BTreeSet::new();
    let mut probes: Vec<ProbeSpec> = Vec::new();

    let mut push_unique = |base: String, net: omnia_doc::NetId| {
        if probes.len() >= MAX_PROBES {
            return;
        }
        let mut candidate = format!("V({base})");
        let mut suffix = 2usize;
        while !used_names.insert(candidate.to_ascii_lowercase()) {
            candidate = format!("V({base}_{suffix})");
            suffix += 1;
        }
        probes.push(ProbeSpec::net_id_voltage(candidate, net));
    };

    for (label, net) in labelled {
        push_unique(label, net);
    }
    for (idx, net) in unlabelled.into_iter().enumerate() {
        push_unique(format!("N{}", idx + 1), net);
    }

    probes
}

pub struct SimController {
    analysis: AnalysisChoice,
    engine: EngineChoice,
    solver_options: SolverOptions,
    phase: SimPhase,
    /// Live `(lineage, revision)` the current ERC diagnostics describe, if any.
    erc_pair: Option<(DocLineage, u64)>,
    /// Monotonic counter bumped whenever `erc` or `erc_pair` changes (avoids cloning
    /// diagnostics on 100 ms sim-time ticks).
    erc_version: u64,
    erc: Vec<ErcDiagnostic>,
    /// Pair captured with the snapshot the current/last run was lowered from (`XD7`).
    run_pair: Option<(DocLineage, u64)>,
    /// Monotonic counter bumped whenever `last_result` is set or cleared.
    result_version: u64,
    /// Completed result from the last run, cleared on new run or stale invalidation.
    last_result: Option<SimResult>,
    /// Handle slot for the current run. Replaced on stop/clear so off-thread teardown
    /// never contends with a subsequent run's slot.
    handle: SharedHandle,
    /// `true` once `prepare` installed a live handle into `self.handle`.
    handle_installed: bool,
    /// Latched when `pause()` is requested while `prepare` is still running off-thread;
    /// applied as soon as the handle starts.
    pending_pause: bool,
    /// Cooperative cancel signal for an in-flight `prepare` background task.
    prepare_cancelled: Arc<AtomicBool>,
    custom_factory: Option<EngineFactory>,
    erc_gen: u64,
    run_gen: u64,
}

impl EventEmitter<SimEvent> for SimController {}

impl Drop for SimController {
    fn drop(&mut self) {
        self.prepare_cancelled.store(true, Ordering::SeqCst);
        if let Ok(mut slot) = self.handle.lock()
            && let Some(handle) = slot.take()
        {
            handle.cancel();
        }
    }
}

impl SimController {
    pub fn new() -> Self {
        Self::with_defaults(EngineChoice::default(), SolverOptions::INTERACTIVE)
    }

    /// Creates a `SimController` initialized with `engine` and `solver_options` from `Prefs`
    /// (`SQ6`, `SK2`, `S4.3`).
    pub fn with_defaults(engine: EngineChoice, solver_options: SolverOptions) -> Self {
        let solver_options = if solver_options.validate().is_ok() {
            solver_options
        } else {
            SolverOptions::INTERACTIVE
        };
        Self {
            analysis: AnalysisChoice::default(),
            engine,
            solver_options,
            phase: SimPhase::Idle,
            erc_pair: None,
            erc_version: 0,
            erc: Vec::new(),
            run_pair: None,
            result_version: 0,
            last_result: None,
            handle: Arc::new(Mutex::new(None)),
            handle_installed: false,
            pending_pause: false,
            prepare_cancelled: Arc::new(AtomicBool::new(false)),
            custom_factory: None,
            erc_gen: 0,
            run_gen: 0,
        }
    }

    pub fn with_factory(factory: EngineFactory) -> Self {
        let mut controller = Self::new();
        controller.custom_factory = Some(factory);
        controller
    }

    /// Replaces the engine factory (used by tests to inject a deterministic fake engine).
    pub fn set_factory(&mut self, factory: EngineFactory) {
        self.custom_factory = Some(factory);
    }

    pub fn analysis(&self) -> AnalysisChoice {
        self.analysis
    }

    pub fn engine(&self) -> EngineChoice {
        self.engine
    }

    /// Current solver tolerances passed to new runs (`SK2`, `S4.3`).
    pub fn solver_options(&self) -> SolverOptions {
        self.solver_options
    }

    /// Updates solver tolerances for subsequent runs without repainting `SheetView` (`UB3`).
    pub fn set_solver_options(&mut self, options: SolverOptions) {
        if options.validate().is_ok() {
            self.solver_options = options;
        }
    }

    pub fn phase(&self) -> &SimPhase {
        &self.phase
    }

    pub fn erc(&self) -> &[ErcDiagnostic] {
        &self.erc
    }

    /// Monotonic version of the stored ERC diagnostics and pair.
    pub fn erc_version(&self) -> u64 {
        self.erc_version
    }

    /// The `(lineage, revision)` pair the stored ERC diagnostics describe, if ERC has run.
    pub fn erc_pair(&self) -> Option<(DocLineage, u64)> {
        self.erc_pair
    }

    /// Whether the shown ERC diagnostics describe exactly `pair`.
    pub fn erc_is_fresh(&self, pair: (DocLineage, u64)) -> bool {
        self.erc_pair == Some(pair)
    }

    /// `true` when displayed results no longer match the live document (`XD7`).
    pub fn results_stale(&self, live_pair: (DocLineage, u64)) -> bool {
        self.run_pair.is_some_and(|pair| pair != live_pair)
    }

    /// Monotonic version of the stored `last_result`.
    pub fn result_version(&self) -> u64 {
        self.result_version
    }

    /// Last completed simulation result, if any and not yet invalidated.
    pub fn last_result(&self) -> Option<&SimResult> {
        self.last_result.as_ref()
    }

    pub fn select_analysis(&mut self, analysis: AnalysisChoice, cx: &mut Context<Self>) {
        if self.analysis != analysis {
            self.analysis = analysis;
            cx.emit(SimEvent::StateChanged);
            cx.notify();
        }
    }

    pub fn select_engine(&mut self, engine: EngineChoice, cx: &mut Context<Self>) {
        // Switching engines mid-run would orphan the handle's engine; the toolbar
        // disables it then, and the controller refuses it too.
        if matches!(
            self.phase,
            SimPhase::Running { .. } | SimPhase::Paused { .. }
        ) {
            return;
        }
        if self.engine != engine {
            self.engine = engine;
            cx.emit(SimEvent::StateChanged);
            cx.notify();
        }
    }

    /// The `omnia_sim::Analysis` for the current selection (`SD2` defaults).
    pub fn analysis_spec(&self, doc: &Doc) -> Analysis {
        analysis_spec_for(self.analysis, doc)
    }

    fn engine_kind(&self) -> EngineKind {
        match self.engine {
            EngineChoice::Ngspice => EngineKind::Ngspice,
            EngineChoice::RiscPreview => EngineKind::RisC,
        }
    }

    /// Cancels and drops any active handle off the UI thread (`SD11`, `D8`):
    /// replaces `self.handle` with a fresh slot and moves any join-on-drop work
    /// onto `cx.background_executor()`, never blocking on a mutex held by an
    /// in-flight `pause()`.
    fn cancel_active_handle(&mut self, cx: &mut Context<Self>) {
        self.prepare_cancelled.store(true, Ordering::SeqCst);
        self.handle_installed = false;
        self.pending_pause = false;
        let old_slot = std::mem::replace(&mut self.handle, Arc::new(Mutex::new(None)));
        let taken = match old_slot.try_lock() {
            Ok(mut guard) => Ok(guard.take()),
            Err(TryLockError::WouldBlock) => Err(()),
            Err(TryLockError::Poisoned(poisoned)) => Ok(poisoned.into_inner().take()),
        };
        match taken {
            Ok(Some(handle)) => {
                handle.cancel();
                // Drop (which joins worker/monitor threads) runs off the UI thread.
                cx.background_executor()
                    .spawn(async move {
                        drop(handle);
                    })
                    .detach();
            }
            Ok(None) => {}
            Err(()) => {
                // Background `pause()` holds the slot; wait for it off the UI thread,
                // then cancel and drop the handle there.
                cx.background_executor()
                    .spawn(async move {
                        if let Some(handle) =
                            old_slot.lock().unwrap_or_else(|e| e.into_inner()).take()
                        {
                            handle.cancel();
                            drop(handle);
                        }
                    })
                    .detach();
            }
        }
    }

    /// Starts a run on `doc` (the live document entity). Takes a read-only `Doc::fork()`
    /// snapshot on the UI thread, then runs analysis resolution, circuit build, ERC,
    /// lowering, and engine start on the background executor (`SD11`, `D8`); an ERC
    /// `Error` blocks the run before any engine starts (`SD8` Run gate).
    pub fn run(&mut self, doc: &Entity<Doc>, cx: &mut Context<Self>) {
        if matches!(
            self.phase,
            SimPhase::Running { .. } | SimPhase::Paused { .. }
        ) {
            return;
        }
        let (snapshot, pair) = {
            let live = doc.read(cx);
            (live.fork(), (live.lineage(), live.revision()))
        };
        let analysis_choice = self.analysis;
        let custom_factory = self.custom_factory.clone();
        let solver_options = self.solver_options;
        let kind = self.engine_kind();
        self.cancel_active_handle(cx);
        let cancelled = Arc::new(AtomicBool::new(false));
        self.prepare_cancelled = cancelled.clone();
        if self.last_result.take().is_some() {
            self.result_version += 1;
        }
        self.run_pair = Some(pair);
        self.run_gen += 1;
        let generation = self.run_gen;
        self.phase = SimPhase::Running { sim_time_s: 0.0 };
        cx.emit(SimEvent::StateChanged);
        cx.notify();
        let prepare = cx.background_executor().spawn(async move {
            let analysis = analysis_spec_for(analysis_choice, &snapshot);
            let symbols = SymbolLibrary::builtin();
            let circuit = Circuit::build(&snapshot, &symbols);
            let bindings = circuit
                .bindings(&snapshot)
                .map_err(|_| SimFailure::BindingsStale)?;
            let diagnostics = run_erc(&snapshot, &bindings).map_err(SimFailure::Erc)?;
            if blocks_run(&diagnostics) {
                return Ok::<_, SimFailure>(RunOutcome::ErcBlocked(diagnostics));
            }
            if cancelled.load(Ordering::SeqCst) {
                return Ok(RunOutcome::Cancelled);
            }
            let probes = collect_default_probes(&snapshot, &bindings);
            let (ir, _map) = omnia_sim::CircuitIr::lower(&snapshot, &bindings, &analysis, &probes)
                .map_err(SimFailure::Lower)?;
            if cancelled.load(Ordering::SeqCst) {
                return Ok(RunOutcome::Cancelled);
            }
            let engine = match custom_factory {
                Some(factory) => factory(kind),
                None => build_real_engine(kind, solver_options).map_err(SimFailure::Engine)?,
            };
            let handle = engine
                .start(Arc::new(ir), analysis, Vec::new(), Vec::new())
                .map_err(SimFailure::Engine)?;
            if cancelled.load(Ordering::SeqCst) {
                handle.cancel();
                drop(handle);
                return Ok(RunOutcome::Cancelled);
            }
            Ok(RunOutcome::Started {
                handle,
                erc: diagnostics,
            })
        });
        cx.spawn(async move |this, cx| {
            let mut outcome = Some(prepare.await);
            let _ = this.update(cx, |this, cx| {
                let outcome = outcome.take().expect("outcome present");
                if this.run_gen != generation {
                    if let Ok(RunOutcome::Started { handle, .. }) = outcome {
                        handle.cancel();
                        cx.background_executor()
                            .spawn(async move {
                                drop(handle);
                            })
                            .detach();
                    }
                    return;
                }
                match outcome {
                    Ok(RunOutcome::Started { handle, erc }) => {
                        *this.handle.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
                        this.handle_installed = true;
                        this.erc = erc;
                        this.erc_pair = Some(pair);
                        this.erc_version += 1;
                        cx.emit(SimEvent::ErcChanged);
                        this.poll_run(cx);
                        if std::mem::take(&mut this.pending_pause) {
                            this.pause(cx);
                        }
                    }
                    Ok(RunOutcome::Cancelled) => {}
                    Ok(RunOutcome::ErcBlocked(diagnostics)) => {
                        this.erc = diagnostics;
                        this.erc_pair = Some(pair);
                        this.erc_version += 1;
                        this.run_pair = None;
                        this.pending_pause = false;
                        this.phase = SimPhase::Idle;
                        cx.emit(SimEvent::ErcChanged);
                        cx.emit(SimEvent::StateChanged);
                        cx.notify();
                    }
                    Err(failure) => {
                        this.run_pair = None;
                        this.pending_pause = false;
                        this.phase = SimPhase::Failed(failure);
                        cx.emit(SimEvent::StateChanged);
                        cx.notify();
                    }
                }
            });
            // Controller was dropped while `prepare` was in flight: cancel and drop off-thread.
            if let Some(Ok(RunOutcome::Started { handle, .. })) = outcome {
                cx.background_executor()
                    .spawn(async move {
                        handle.cancel();
                        drop(handle);
                    })
                    .detach();
            }
        })
        .detach();
    }

    /// Mirrors the live handle's state until it completes, fails or is stopped.
    /// Uses `try_lock()` so an in-flight background `pause()` never blocks the UI thread.
    fn poll_run(&mut self, cx: &mut Context<Self>) {
        let generation = self.run_gen;
        let handle_slot = self.handle.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                let mut keep_polling = true;
                let alive = this
                    .update(cx, |this, cx| {
                        if this.run_gen != generation {
                            keep_polling = false;
                            return false;
                        }
                        let state = match handle_slot.try_lock() {
                            Ok(guard) => guard.as_ref().map(|handle| handle.state()),
                            // Background `pause()` / `resume()` is currently using the handle;
                            // retry on the next tick without blocking the UI thread (`SD11`/`D8`).
                            Err(TryLockError::WouldBlock) => return true,
                            Err(TryLockError::Poisoned(p)) => {
                                p.into_inner().as_ref().map(|handle| handle.state())
                            }
                        };
                        match state {
                            Some(EngineState::Running { sim_time_s, .. }) => {
                                let next = SimPhase::Running { sim_time_s };
                                if this.phase != next {
                                    this.phase = next;
                                    cx.emit(SimEvent::StateChanged);
                                    cx.notify();
                                }
                                true
                            }
                            Some(EngineState::Paused { sim_time_s }) => {
                                let next = SimPhase::Paused { sim_time_s };
                                if this.phase != next {
                                    this.phase = next;
                                    cx.emit(SimEvent::StateChanged);
                                    cx.notify();
                                }
                                true
                            }
                            Some(EngineState::Completed) => {
                                let time = this.phase.sim_time_s().unwrap_or(0.0);
                                this.phase = SimPhase::Completed { sim_time_s: time };
                                this.handle_installed = false;
                                this.pending_pause = false;
                                let finished =
                                    handle_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
                                if let Some(handle) = finished {
                                    this.reap_completed(handle, generation, cx);
                                }
                                cx.emit(SimEvent::StateChanged);
                                cx.notify();
                                keep_polling = false;
                                false
                            }
                            Some(EngineState::Failed(error)) => {
                                this.phase = SimPhase::Failed(SimFailure::Engine(error));
                                this.run_pair = None;
                                this.handle_installed = false;
                                this.pending_pause = false;
                                if let Some(handle) =
                                    handle_slot.lock().unwrap_or_else(|e| e.into_inner()).take()
                                {
                                    cx.background_executor()
                                        .spawn(async move {
                                            drop(handle);
                                        })
                                        .detach();
                                }
                                cx.emit(SimEvent::StateChanged);
                                cx.notify();
                                keep_polling = false;
                                false
                            }
                            Some(EngineState::Idle) | None => {
                                keep_polling = false;
                                false
                            }
                        }
                    })
                    .unwrap_or(false);
                if !alive || !keep_polling {
                    break;
                }
            }
        })
        .detach();
    }

    /// Joins a completed handle off the UI thread and stores its [`SimResult`].
    fn reap_completed(
        &self,
        handle: Box<dyn SimRunHandle>,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let wait = cx.background_executor().spawn(async move { handle.wait() });
        cx.spawn(async move |this, cx| {
            let result = wait.await;
            let _ = this.update(cx, |this, cx| {
                if this.run_gen != generation {
                    return;
                }
                match result {
                    Ok(sim_result) => {
                        this.last_result = Some(sim_result);
                        this.result_version += 1;
                        cx.emit(SimEvent::StateChanged);
                        cx.notify();
                    }
                    Err(error) => {
                        this.run_pair = None;
                        this.phase = SimPhase::Failed(SimFailure::Engine(error));
                        cx.emit(SimEvent::StateChanged);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Requests a pause off the UI thread (`SD11`, `D8`): `NgspiceRunHandle::pause`
    /// waits on a condvar (up to 2 s) for worker acknowledgement, so `handle.pause()`
    /// never runs on the GPUI UI thread. If the run is still preparing, latches a
    /// pending pause that fires as soon as the handle starts.
    pub fn pause(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.phase, SimPhase::Running { .. }) {
            return;
        }
        if !self.handle_installed {
            self.pending_pause = true;
            return;
        }
        let handle_slot = self.handle.clone();
        let generation = self.run_gen;
        let pause_task = cx.background_executor().spawn(async move {
            let guard = handle_slot.lock().unwrap_or_else(|e| e.into_inner());
            let handle = guard.as_ref()?;
            handle.pause().ok()?;
            Some(handle.state())
        });
        cx.spawn(async move |this, cx| {
            let paused_state = pause_task.await;
            let _ = this.update(cx, |this, cx| {
                if this.run_gen != generation {
                    return;
                }
                if let Some(state) = paused_state {
                    let sim_time_s = match state {
                        EngineState::Paused { sim_time_s }
                        | EngineState::Running { sim_time_s, .. } => sim_time_s,
                        _ => this.phase.sim_time_s().unwrap_or(0.0),
                    };
                    let next = SimPhase::Paused { sim_time_s };
                    if this.phase != next {
                        this.phase = next;
                        cx.emit(SimEvent::StateChanged);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Resumes a paused run without blocking the UI thread (`SD11`, `D8`).
    pub fn resume(&mut self, cx: &mut Context<Self>) {
        self.pending_pause = false;
        let handle_slot = self.handle.clone();
        let resumed_now = match handle_slot.try_lock() {
            Ok(guard) => Some(guard.as_ref().is_some_and(|handle| handle.resume().is_ok())),
            Err(TryLockError::WouldBlock) => None,
            Err(TryLockError::Poisoned(_)) => Some(false),
        };
        match resumed_now {
            Some(true) => {
                if let SimPhase::Paused { sim_time_s } = self.phase {
                    self.phase = SimPhase::Running { sim_time_s };
                }
                cx.emit(SimEvent::StateChanged);
                cx.notify();
            }
            Some(false) => {}
            None => {
                let generation = self.run_gen;
                let resume_task = cx.background_executor().spawn(async move {
                    let guard = handle_slot.lock().unwrap_or_else(|e| e.into_inner());
                    let handle = guard.as_ref()?;
                    handle.resume().ok()?;
                    Some(handle.state())
                });
                cx.spawn(async move |this, cx| {
                    let resumed = resume_task.await;
                    let _ = this.update(cx, |this, cx| {
                        if this.run_gen != generation {
                            return;
                        }
                        if let Some(state) = resumed {
                            let sim_time_s = match state {
                                EngineState::Running { sim_time_s, .. }
                                | EngineState::Paused { sim_time_s } => sim_time_s,
                                _ => this.phase.sim_time_s().unwrap_or(0.0),
                            };
                            let next = SimPhase::Running { sim_time_s };
                            if this.phase != next {
                                this.phase = next;
                                cx.emit(SimEvent::StateChanged);
                                cx.notify();
                            }
                        }
                    });
                })
                .detach();
            }
        }
    }

    /// Stops the run (`SK11`): cancels the handle and returns to `Idle` (or `Stale`
    /// when the document already moved on, per `SQ7`).
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.cancel_active_handle(cx);
        self.run_gen += 1;
        if !matches!(self.phase, SimPhase::Stale) {
            self.run_pair = None;
            if self.last_result.take().is_some() {
                self.result_version += 1;
            }
            self.phase = SimPhase::Idle;
        }
        cx.emit(SimEvent::StateChanged);
        cx.notify();
    }

    /// Clears the live document context (e.g. when the last tab closes or switches
    /// to a loading tab): cancels any active run and pending ERC.
    pub fn clear_live_doc(&mut self, cx: &mut Context<Self>) {
        self.cancel_active_handle(cx);
        self.run_gen += 1;
        self.erc_gen += 1;
        self.run_pair = None;
        if self.last_result.take().is_some() {
            self.result_version += 1;
        }
        self.erc.clear();
        self.erc_pair = None;
        self.erc_version += 1;
        self.phase = SimPhase::Idle;
        cx.emit(SimEvent::ErcChanged);
        cx.emit(SimEvent::StateChanged);
        cx.notify();
    }

    /// Notes the live document's current pair after an edit, tab switch or document
    /// replacement (`SD11`, `XD7`). While running, the run is stopped cleanly and
    /// the results marked stale (`SQ7`); ERC is re-scheduled debounced (`SK9`).
    pub fn note_live_doc(&mut self, doc: &Entity<Doc>, cx: &mut Context<Self>) {
        let pair = {
            let live = doc.read(cx);
            (live.lineage(), live.revision())
        };
        let mut state_changed = false;
        if self.results_stale(pair) {
            let was_running = matches!(
                self.phase,
                SimPhase::Running { .. } | SimPhase::Paused { .. }
            );
            if was_running {
                self.cancel_active_handle(cx);
                self.run_gen += 1;
            }
            if was_running || matches!(self.phase, SimPhase::Completed { .. }) {
                if self.last_result.take().is_some() {
                    self.result_version += 1;
                }
                self.phase = SimPhase::Stale;
                state_changed = true;
            }
        } else if matches!(self.phase, SimPhase::Failed(_)) && self.erc_pair != Some(pair) {
            self.phase = SimPhase::Idle;
            state_changed = true;
        }
        if state_changed {
            cx.emit(SimEvent::StateChanged);
            cx.notify();
        }
        self.schedule_erc(doc, cx);
    }

    /// Schedules debounced background ERC for the live document (`SK9`, `D8`).
    /// Forks the document only after the debounce window settles so rapid edits do
    /// zero redundant forks. Always advances `erc_gen` — even on a fresh early return —
    /// so a rapid tab switch A -> B -> A cancels B's pending debounce.
    pub fn schedule_erc(&mut self, doc: &Entity<Doc>, cx: &mut Context<Self>) {
        let pair = {
            let live = doc.read(cx);
            (live.lineage(), live.revision())
        };
        self.erc_gen += 1;
        if self.erc_is_fresh(pair) {
            return;
        }
        let generation = self.erc_gen;
        let doc = doc.downgrade();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ERC_DEBOUNCE).await;
            let snapshot_pair = this
                .update(cx, |this, cx| {
                    if this.erc_gen != generation {
                        return None;
                    }
                    let doc = doc.upgrade()?;
                    let live = doc.read(cx);
                    Some((live.fork(), (live.lineage(), live.revision())))
                })
                .ok()
                .flatten();
            let Some((snapshot, pair)) = snapshot_pair else {
                return;
            };
            let job = cx.background_executor().spawn(async move {
                let symbols = SymbolLibrary::builtin();
                let circuit = Circuit::build(&snapshot, &symbols);
                let bindings = circuit.bindings(&snapshot).ok()?;
                run_erc(&snapshot, &bindings).ok()
            });
            let diagnostics = job.await;
            let _ = this.update(cx, |this, cx| {
                if this.erc_gen != generation {
                    return;
                }
                if let Some(diagnostics) = diagnostics {
                    this.erc = diagnostics;
                    this.erc_pair = Some(pair);
                    this.erc_version += 1;
                    cx.emit(SimEvent::ErcChanged);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Counts by severity for the status-bar indicator.
    pub fn erc_counts(&self) -> (usize, usize) {
        let errors = self
            .erc
            .iter()
            .filter(|d| d.severity == ErcSeverity::Error)
            .count();
        let warnings = self
            .erc
            .iter()
            .filter(|d| d.severity == ErcSeverity::Warning)
            .count();
        (errors, warnings)
    }
}

enum RunOutcome {
    Started {
        handle: Box<dyn SimRunHandle>,
        erc: Vec<ErcDiagnostic>,
    },
    Cancelled,
    ErcBlocked(Vec<ErcDiagnostic>),
}

impl Default for SimController {
    fn default() -> Self {
        Self::new()
    }
}

/// The controller is an entity, not a visible region; it renders nothing.
impl gpui::Render for SimController {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut Context<Self>,
    ) -> impl gpui::IntoElement {
        gpui::div()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, TestAppContext};
    use omnia_doc::{Command, ItemId, Orient, Pt};
    use omnia_sim::{CircuitIr, ProbeSpec, SampleRingProducer, SimError, SimResult};
    use std::sync::{
        Condvar,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    #[derive(Default)]
    struct FakeInner {
        paused: AtomicBool,
        cancelled: AtomicBool,
        completed: AtomicBool,
        starts: AtomicUsize,
        waits: AtomicUsize,
    }

    struct FakeHandle {
        inner: Arc<FakeInner>,
        ir: Arc<CircuitIr>,
    }

    impl SimRunHandle for FakeHandle {
        fn state(&self) -> EngineState {
            if self.inner.completed.load(Ordering::SeqCst) {
                EngineState::Completed
            } else if self.inner.paused.load(Ordering::SeqCst) {
                EngineState::Paused { sim_time_s: 0.004 }
            } else {
                EngineState::Running {
                    sim_time_s: 0.004,
                    progress: None,
                }
            }
        }

        fn pause(&self) -> Result<(), SimError> {
            self.inner.paused.store(true, Ordering::SeqCst);
            Ok(())
        }

        fn resume(&self) -> Result<(), SimError> {
            self.inner.paused.store(false, Ordering::SeqCst);
            Ok(())
        }

        fn cancel(&self) {
            self.inner.cancelled.store(true, Ordering::SeqCst);
        }

        fn wait(self: Box<Self>) -> Result<SimResult, SimError> {
            self.inner.waits.fetch_add(1, Ordering::SeqCst);
            Ok(SimResult::new(&self.ir))
        }
    }

    struct FakeEngine {
        inner: Arc<FakeInner>,
    }

    impl SimEngine for FakeEngine {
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
            self.inner.starts.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(FakeHandle {
                inner: self.inner.clone(),
                ir,
            }))
        }
    }

    fn fake_controller(
        cx: &mut TestAppContext,
    ) -> (
        Entity<SimController>,
        Arc<FakeInner>,
        &mut gpui::VisualTestContext,
    ) {
        let inner = Arc::new(FakeInner::default());
        let factory_inner = inner.clone();
        let (controller, cx) = cx.add_window_view(|_, _| {
            SimController::with_factory(Arc::new(move |_| {
                Box::new(FakeEngine {
                    inner: factory_inner.clone(),
                }) as Box<dyn SimEngine>
            }))
        });
        (controller, inner, cx)
    }

    fn empty_doc(cx: &mut gpui::VisualTestContext) -> Entity<Doc> {
        cx.new(|_| Doc::new())
    }

    fn modelled_resistor_doc(cx: &mut gpui::VisualTestContext) -> (Entity<Doc>, omnia_doc::PartId) {
        let doc = empty_doc(cx);
        let part = cx.update(|_, cx| {
            doc.update(cx, |doc, _| {
                let catalog = omnia_parts::Catalog::builtin();
                let cmd = catalog
                    .place_command_with_value(
                        "omnia:resistor",
                        Pt { x: 0, y: 0 },
                        Orient::IDENTITY,
                        "R1".into(),
                        Some("10k"),
                    )
                    .expect("resistor places");
                let change = doc.apply(cmd).expect("apply places");
                let [ItemId::Part(part)] = change.added.as_slice() else {
                    panic!("one part added");
                };
                *part
            })
        });
        (doc, part)
    }

    /// Run → Pause → Resume → Stop over a fake engine (S3.1 done-when).
    #[gpui::test]
    fn run_pause_resume_stop(cx: &mut TestAppContext) {
        let (controller, inner, cx) = fake_controller(cx);
        let doc = empty_doc(cx);
        cx.update(|_, cx| controller.update(cx, |c, cx| c.run(&doc, cx)));
        cx.run_until_parked();
        assert_eq!(inner.starts.load(Ordering::SeqCst), 1);
        cx.update(|_, cx| {
            assert!(matches!(
                controller.read(cx).phase(),
                SimPhase::Running { .. }
            ));
        });
        cx.update(|_, cx| controller.update(cx, |c, cx| c.pause(cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(matches!(
                controller.read(cx).phase(),
                SimPhase::Paused { .. }
            ));
        });
        cx.update(|_, cx| controller.update(cx, |c, cx| c.resume(cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(matches!(
                controller.read(cx).phase(),
                SimPhase::Running { .. }
            ));
        });
        cx.update(|_, cx| controller.update(cx, |c, cx| c.stop(cx)));
        cx.run_until_parked();
        assert!(inner.cancelled.load(Ordering::SeqCst));
        cx.update(|_, cx| {
            assert_eq!(controller.read(cx).phase(), &SimPhase::Idle);
        });
    }

    /// `pause()` runs off the UI thread (`SD11`/`D8`): a blocking `handle.pause()`
    /// never stalls `controller.pause(cx)`, and once it returns the phase mirrors
    /// `SimPhase::Paused`.
    #[gpui::test]
    fn pause_runs_off_ui_thread_without_blocking(cx: &mut TestAppContext) {
        struct Gate {
            entered: Mutex<bool>,
            release: Mutex<bool>,
            cv: Condvar,
            paused: AtomicBool,
        }
        struct BlockingPauseHandle {
            gate: Arc<Gate>,
            ir: Arc<CircuitIr>,
        }
        impl SimRunHandle for BlockingPauseHandle {
            fn state(&self) -> EngineState {
                if self.gate.paused.load(Ordering::SeqCst) {
                    EngineState::Paused { sim_time_s: 0.005 }
                } else {
                    EngineState::Running {
                        sim_time_s: 0.005,
                        progress: None,
                    }
                }
            }
            fn pause(&self) -> Result<(), SimError> {
                {
                    let mut entered = self.gate.entered.lock().unwrap();
                    *entered = true;
                    self.gate.cv.notify_all();
                }
                let mut rel = self.gate.release.lock().unwrap();
                while !*rel {
                    rel = self.gate.cv.wait(rel).unwrap();
                }
                self.gate.paused.store(true, Ordering::SeqCst);
                Ok(())
            }
            fn resume(&self) -> Result<(), SimError> {
                self.gate.paused.store(false, Ordering::SeqCst);
                Ok(())
            }
            fn cancel(&self) {
                *self.gate.release.lock().unwrap() = true;
                self.gate.cv.notify_all();
            }
            fn wait(self: Box<Self>) -> Result<SimResult, SimError> {
                Ok(SimResult::new(&self.ir))
            }
        }
        struct BlockingPauseEngine {
            gate: Arc<Gate>,
        }
        impl SimEngine for BlockingPauseEngine {
            fn kind(&self) -> EngineKind {
                EngineKind::Ngspice
            }
            fn start(
                &self,
                ir: Arc<CircuitIr>,
                _analysis: Analysis,
                _probes: Vec<ProbeSpec>,
                _rings: Vec<SampleRingProducer>,
            ) -> Result<Box<dyn SimRunHandle>, SimError> {
                Ok(Box::new(BlockingPauseHandle {
                    gate: self.gate.clone(),
                    ir,
                }))
            }
        }

        let gate = Arc::new(Gate {
            entered: Mutex::new(false),
            release: Mutex::new(false),
            cv: Condvar::new(),
            paused: AtomicBool::new(false),
        });
        let factory_gate = gate.clone();
        let (controller, cx) = cx.add_window_view(|_, _| {
            SimController::with_factory(Arc::new(move |_| {
                Box::new(BlockingPauseEngine {
                    gate: factory_gate.clone(),
                }) as Box<dyn SimEngine>
            }))
        });
        let doc = empty_doc(cx);
        cx.update(|_, cx| controller.update(cx, |c, cx| c.run(&doc, cx)));
        cx.run_until_parked();

        // Trigger pause on the UI thread: must return immediately without blocking,
        // even though `release` is still false!
        cx.update(|_, cx| controller.update(cx, |c, cx| c.pause(cx)));
        // Verify we returned on the UI thread while `pause()` has not completed yet.
        assert!(!gate.paused.load(Ordering::SeqCst));

        // Release the gate on another thread once `pause()` runs (or immediately so the
        // GPUI test executor finishes it cleanly when parked).
        {
            let mut rel = gate.release.lock().unwrap();
            *rel = true;
            gate.cv.notify_all();
        }
        cx.run_until_parked();
        assert!(*gate.entered.lock().unwrap());
        cx.update(|_, cx| {
            assert_eq!(
                controller.read(cx).phase(),
                &SimPhase::Paused { sim_time_s: 0.005 }
            );
        });
        cx.update(|_, cx| controller.update(cx, |c, cx| c.stop(cx)));
        cx.run_until_parked();
    }

    /// Calling `pause()` while run preparation is still in flight latches a pending
    /// pause that triggers once the handle starts.
    #[gpui::test]
    fn pause_during_prepare_latches_until_handle_starts(cx: &mut TestAppContext) {
        let (controller, inner, cx) = fake_controller(cx);
        let doc = empty_doc(cx);
        // Call `run` then immediately `pause` before the background prepare task runs.
        cx.update(|_, cx| {
            controller.update(cx, |c, cx| {
                c.run(&doc, cx);
                c.pause(cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(inner.starts.load(Ordering::SeqCst), 1);
        assert!(inner.paused.load(Ordering::SeqCst));
        cx.update(|_, cx| {
            assert!(matches!(
                controller.read(cx).phase(),
                SimPhase::Paused { .. }
            ));
        });
        cx.update(|_, cx| controller.update(cx, |c, cx| c.stop(cx)));
        cx.run_until_parked();
    }

    /// An ERC `Error` (unmodelled/ungrounded sheet) blocks Run before the engine
    /// starts (`SD8` Run gate).
    #[gpui::test]
    fn erc_error_blocks_run(cx: &mut TestAppContext) {
        let (controller, inner, cx) = fake_controller(cx);
        let (doc, _part) = modelled_resistor_doc(cx);
        cx.update(|_, cx| controller.update(cx, |c, cx| c.run(&doc, cx)));
        cx.run_until_parked();
        assert_eq!(
            inner.starts.load(Ordering::SeqCst),
            0,
            "engine must not start"
        );
        cx.update(|_, cx| {
            let c = controller.read(cx);
            assert_eq!(c.phase(), &SimPhase::Idle);
            assert!(
                c.erc().iter().any(|d| d.severity == ErcSeverity::Error),
                "ERC errors shown: {:?}",
                c.erc()
            );
        });
    }

    /// Debounced background ERC waits `ERC_DEBOUNCE` (150 ms, `SK9`) before running
    /// and coalesces rapid revisions.
    #[gpui::test]
    fn debounced_erc_waits_150ms_and_reports_diagnostics(cx: &mut TestAppContext) {
        let (controller, _inner, cx) = fake_controller(cx);
        let (doc, _part) = modelled_resistor_doc(cx);
        cx.update(|_, cx| controller.update(cx, |c, cx| c.schedule_erc(&doc, cx)));
        // Before 150 ms elapses, ERC has not populated yet.
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(controller.read(cx).erc_pair(), None);
        });
        // Once the remaining debounce settles, background ERC lands with ERC001 (no ground).
        cx.executor().advance_clock(Duration::from_millis(60));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let live = doc.read(cx);
            let pair = (live.lineage(), live.revision());
            let c = controller.read(cx);
            assert!(c.erc_is_fresh(pair));
            assert!(
                c.erc_counts().0 >= 1,
                "expected ERC error on ungrounded resistor"
            );
        });
    }

    /// Switching A -> B -> A within the 150 ms debounce cancels B's pending debounce so
    /// A's fresh ERC is never overwritten by B.
    #[gpui::test]
    fn schedule_erc_fresh_return_cancels_pending_other_doc(cx: &mut TestAppContext) {
        let (controller, _inner, cx) = fake_controller(cx);
        let doc_a = empty_doc(cx);
        let (doc_b, _) = modelled_resistor_doc(cx);
        let pair_a = cx.update(|_, cx| {
            let live = doc_a.read(cx);
            (live.lineage(), live.revision())
        });

        // Settle ERC for doc A (0 errors).
        cx.update(|_, cx| controller.update(cx, |c, cx| c.schedule_erc(&doc_a, cx)));
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        cx.update(|_, cx| assert!(controller.read(cx).erc_is_fresh(pair_a)));

        // Switch to doc B, then switch right back to doc A before B's 150 ms timer fires.
        cx.update(|_, cx| {
            controller.update(cx, |c, cx| {
                c.schedule_erc(&doc_b, cx);
                c.schedule_erc(&doc_a, cx);
            });
        });
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let c = controller.read(cx);
            assert!(
                c.erc_is_fresh(pair_a),
                "B's cancelled debounce must not overwrite A's fresh ERC"
            );
            assert_eq!(c.erc_counts(), (0, 0));
        });
    }

    /// Completing a run reaps the handle and stores `SimResult`, then replacing the
    /// live document with another at the same revision stales the results (`XD7`).
    #[gpui::test]
    fn stale_on_document_replaced_at_same_revision(cx: &mut TestAppContext) {
        let (controller, inner, cx) = fake_controller(cx);
        let doc = empty_doc(cx);
        cx.update(|_, cx| controller.update(cx, |c, cx| c.run(&doc, cx)));
        cx.run_until_parked();
        inner.completed.store(true, Ordering::SeqCst);
        cx.executor().advance_clock(POLL_INTERVAL * 2);
        cx.run_until_parked();
        assert_eq!(inner.waits.load(Ordering::SeqCst), 1);
        cx.update(|_, cx| {
            assert!(matches!(
                controller.read(cx).phase(),
                SimPhase::Completed { .. }
            ));
            assert!(controller.read(cx).last_result().is_some());
        });
        // A different lineage at the same revision (0) is a replacement, not an edit.
        let replacement = empty_doc(cx);
        cx.update(|_, cx| controller.update(cx, |c, cx| c.note_live_doc(&replacement, cx)));
        cx.update(|_, cx| {
            assert_eq!(controller.read(cx).phase(), &SimPhase::Stale);
            assert!(controller.read(cx).last_result().is_none());
        });
    }

    /// A grounded modelled sheet: ERC warnings only, so the Run gate passes.
    fn grounded_doc(cx: &mut gpui::VisualTestContext) -> (Entity<Doc>, omnia_doc::PartId) {
        let (doc, part) = modelled_resistor_doc(cx);
        cx.update(|_, cx| {
            doc.update(cx, |doc, _| {
                let catalog = omnia_parts::Catalog::builtin();
                let cmd = catalog
                    .place_command_with_value(
                        "omnia:ground",
                        Pt {
                            x: 20_320_000,
                            y: 0,
                        },
                        Orient::IDENTITY,
                        "".into(),
                        None,
                    )
                    .expect("ground places");
                doc.apply(cmd).expect("ground applies");
            })
        });
        (doc, part)
    }

    fn run_until_running(
        controller: &Entity<SimController>,
        doc: &Entity<Doc>,
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.update(|_, cx| controller.update(cx, |c, cx| c.run(doc, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(
                matches!(controller.read(cx).phase(), SimPhase::Running { .. }),
                "run started, phase {:?}",
                controller.read(cx).phase()
            );
        });
    }

    /// Editing while running stops the run and stales results (`SQ7`); a
    /// `SetParam`-only edit counts (`XD7`).
    #[gpui::test]
    fn stale_on_set_param_only_edit_while_running(cx: &mut TestAppContext) {
        let (controller, inner, cx) = fake_controller(cx);
        let (doc, part) = grounded_doc(cx);
        run_until_running(&controller, &doc, cx);
        cx.update(|_, cx| {
            doc.update(cx, |doc, _| {
                // A different resistance: same topology, different parameter (XD7).
                let value = omnia_doc::ParamValue::Real {
                    raw: "20k".into(),
                    value: omnia_doc::FiniteF64::new(20_000.0).unwrap(),
                };
                doc.apply(Command::SetParam {
                    part,
                    name: "resistance".into(),
                    value: Some(value),
                })
                .expect("setparam applies");
            });
            controller.update(cx, |c, cx| c.note_live_doc(&doc, cx));
        });
        cx.run_until_parked();
        assert!(
            inner.cancelled.load(Ordering::SeqCst),
            "edit while running stops the run (SQ7)"
        );
        cx.update(|_, cx| {
            assert_eq!(controller.read(cx).phase(), &SimPhase::Stale);
        });
    }

    /// An `UpdatePartDef` that changes neither topology nor sheet text still
    /// stales results (`XD7`).
    #[gpui::test]
    fn stale_on_update_part_def_unchanged_topology(cx: &mut TestAppContext) {
        let (controller, inner, cx) = fake_controller(cx);
        let (doc, part) = grounded_doc(cx);
        run_until_running(&controller, &doc, cx);
        inner.completed.store(true, Ordering::SeqCst);
        cx.executor().advance_clock(POLL_INTERVAL * 2);
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(matches!(
                controller.read(cx).phase(),
                SimPhase::Completed { .. }
            ));
            doc.update(cx, |doc, _| {
                let from = doc.part_def_id(part).expect("def id");
                let mut to = doc.part_def(from).expect("def").clone();
                to.description = "changed off-sheet metadata".into();
                doc.apply(Command::UpdatePartDef {
                    from,
                    to: std::sync::Arc::new(to),
                })
                .expect("update applies");
            });
            controller.update(cx, |c, cx| c.note_live_doc(&doc, cx));
        });
        cx.update(|_, cx| {
            assert_eq!(controller.read(cx).phase(), &SimPhase::Stale);
        });
    }
}
