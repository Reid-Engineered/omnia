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
use gpui::{Context, Entity, EventEmitter, SharedString};
use omnia_circuit::{Bindings, Circuit};
use omnia_doc::{Doc, DocLineage, EmbeddedSimBinding, ParamValue, PartId, PrimitiveKind};
use omnia_sim::{
    AcSweep, Analysis, EngineKind, ErcDiagnostic, ErcSeverity, LowerError, LowerOptions,
    MAX_PROBES, MultimeterFunction, ProbeSpec, SampleRing, SampleRingConsumer, SimEngine, SimError,
    SimResult, SimRunHandle, SimState as EngineState, SolverOptions, StaleBindings, Trace,
    TraceKind, blocks_run, run_erc_with_options,
};
use omnia_symbols::{SymbolClass, SymbolLibrary};
use std::{
    collections::{BTreeMap, BTreeSet},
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
    /// An explicit Run attempt was blocked by one or more ERC errors (`SD8`).
    /// Never emitted by passive debounced background ERC.
    RunBlockedByErc,
    /// A simulation run entered `SimPhase::Failed` during preparation, execution, or reaping.
    RunFailed(SimFailure),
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

/// Returns `true` when any capacitor or inductor in `doc` declares an explicit or non-zero
/// `ic` parameter so transient simulation starts with `uic = true` (`STC-wien-01`, `SD3`).
fn doc_has_initial_conditions(doc: &Doc) -> bool {
    doc.parts().any(|(part_id, _)| {
        let Some(def_id) = doc.part_def_id(part_id) else {
            return false;
        };
        let Some(def) = doc.part_def(def_id) else {
            return false;
        };
        if !matches!(
            def.sim,
            EmbeddedSimBinding::Primitive {
                kind: PrimitiveKind::Capacitor | PrimitiveKind::Inductor,
                ..
            }
        ) {
            return false;
        }
        let Some(ParamValue::Real { value, .. }) = doc.resolved_param(part_id, "ic") else {
            return false;
        };
        let overridden = doc
            .part_params(part_id)
            .is_some_and(|params| params.contains_key("ic"));
        overridden || value.get() != 0.0
    })
}

/// Builds the `omnia_sim::Analysis` for `choice` against `doc` (`SD2` defaults).
/// Runs off the UI thread during run preparation so the DC-sweep and `.ic` part scans
/// never stall UI frames.
fn analysis_spec_for(choice: AnalysisChoice, doc: &Doc) -> Analysis {
    match choice {
        AnalysisChoice::Transient => Analysis::Tran {
            step_s: 20e-6,
            stop_s: 40e-3,
            start_s: 0.0,
            max_step_s: Some(20e-6),
            uic: doc_has_initial_conditions(doc),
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

/// Terminal binding for one 2-port instrument input (`XMM` / `XBP`), distinguishing a
/// lowered non-ground probe signal from declared reference ground (`SD10`, `SK10`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstrumentPort {
    Signal(String),
    Ground,
}

/// Deterministic probe signal names routed to floating instruments (`SD4`, `SD10`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstrumentBindings {
    pub scope_ch_a: Option<String>,
    pub scope_ch_b: Option<String>,
    pub multimeter_pos: Option<InstrumentPort>,
    pub multimeter_neg: Option<InstrumentPort>,
    pub multimeter_current: Option<String>,
    pub multimeter_function: MultimeterFunction,
    pub multimeter_part_present: bool,
    pub bode_in: Option<InstrumentPort>,
    pub bode_out: Option<InstrumentPort>,
}

impl InstrumentBindings {
    /// Human-readable subtitle for the floating oscilloscope header/screen.
    pub fn scope_subtitle(&self) -> SharedString {
        match (&self.scope_ch_a, &self.scope_ch_b) {
            (Some(a), Some(b)) => SharedString::from(format!("Ch A: {a}  ·  Ch B: {b}")),
            (Some(a), None) => SharedString::from(format!("Ch A: {a}")),
            (None, Some(b)) => SharedString::from(format!("Ch B: {b}")),
            (None, None) => SharedString::new_static("Ready"),
        }
    }

    /// `true` when both oscilloscope channels resolve to the same non-ground signal name.
    pub fn scope_shared_probe(&self) -> bool {
        self.scope_ch_a.is_some() && self.scope_ch_a == self.scope_ch_b
    }
}

/// Live SPSC `SampleRingConsumer` endpoints attached to `OscilloscopeView` (`SD11`, `SK6`).
pub struct ScopeStreamChannels {
    pub ch_a: Option<SampleRingConsumer>,
    pub ch_b: Option<SampleRingConsumer>,
    pub subtitle: SharedString,
    /// `true` when returned after closing `OscilloscopeView` mid-run (`S3.6`), signalling
    /// that completed static traces must backfill history dropped during close.
    pub resumed_after_close: bool,
}

/// Returns the primary placed instrument part for `symbol_name`, ordered
/// deterministically by `(designator, PartId)` (`SD4`, `S3.6`).
pub fn primary_instrument_part(
    doc: &Doc,
    symbols: &SymbolLibrary,
    symbol_name: &str,
) -> Option<PartId> {
    doc.parts()
        .filter(|(_, part)| {
            symbols
                .try_get(part.symbol)
                .is_some_and(|sym| sym.class == SymbolClass::Instrument && sym.name == symbol_name)
        })
        .min_by(|(id_a, a), (id_b, b)| a.designator.cmp(&b.designator).then_with(|| id_a.cmp(id_b)))
        .map(|(id, _)| id)
}

/// Builds per-run [`LowerOptions`] binding the primary placed `XMM` multimeter to
/// `multimeter_function` (`SD10`, `S5.1`).
fn lower_options_for(
    doc: &Doc,
    symbols: &SymbolLibrary,
    multimeter_function: MultimeterFunction,
) -> LowerOptions {
    let mut opts = LowerOptions::default();
    if multimeter_function != MultimeterFunction::Voltage
        && let Some(xmm) = primary_instrument_part(doc, symbols, "Instrument-Omnia-XMM")
    {
        opts.multimeter_functions.insert(xmm, multimeter_function);
    }
    opts
}

/// Collects deterministic voltage probes for connected non-ground nets (`SD4`, `SD7`, `SK12`),
/// prioritizing nets wired to placed `XSC`/`XMM`/`XBP` instrument pins (plus the `XMM` ammeter
/// branch current when [`MultimeterFunction::Current`] is active, `SD10`) before labelled and
/// unlabelled fallback nets up to [`MAX_PROBES`].
fn collect_run_probes(
    doc: &Doc,
    bindings: &Bindings<'_>,
    symbols: &SymbolLibrary,
    multimeter_function: MultimeterFunction,
) -> (Vec<ProbeSpec>, InstrumentBindings) {
    let mut net_labels: BTreeMap<omnia_doc::NetId, String> = BTreeMap::new();
    let mut labelled: Vec<(String, omnia_doc::NetId)> = Vec::new();
    let mut unlabelled: Vec<omnia_doc::NetId> = Vec::new();
    let mut unlabelled_base: BTreeMap<omnia_doc::NetId, String> = BTreeMap::new();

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
            let owned = label.to_owned();
            net_labels.insert(bnet.net, owned.clone());
            labelled.push((owned, bnet.net));
        } else {
            let idx = unlabelled.len() + 1;
            unlabelled_base.insert(bnet.net, format!("N{idx}"));
            unlabelled.push(bnet.net);
        }
    }

    labelled.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    // Pick the primary placed instrument of each kind deterministically by `(designator, PartId)`.
    let first_xsc = primary_instrument_part(doc, symbols, "Instrument-Omnia-XSC");
    let first_xmm = primary_instrument_part(doc, symbols, "Instrument-Omnia-XMM");
    let first_xbp = primary_instrument_part(doc, symbols, "Instrument-Omnia-XBP");

    let pin_net = |part_opt: Option<PartId>, pin_idx: u32| -> Option<omnia_doc::NetId> {
        let part_id = part_opt?;
        let net = bindings.net_of_pin(part_id, pin_idx)?.net;
        (net_labels.contains_key(&net) || unlabelled_base.contains_key(&net)).then_some(net)
    };

    let xsc_a = pin_net(first_xsc, 0);
    let xsc_b = pin_net(first_xsc, 1);
    let xmm_pos = pin_net(first_xmm, 0);
    let xmm_neg = pin_net(first_xmm, 1);
    let xbp_in = pin_net(first_xbp, 0);
    let xbp_out = pin_net(first_xbp, 1);

    let mut used_names: BTreeSet<String> = BTreeSet::new();
    let mut net_to_probe: BTreeMap<omnia_doc::NetId, String> = BTreeMap::new();
    let mut probes: Vec<ProbeSpec> = Vec::new();

    let mut multimeter_current: Option<String> = None;
    if multimeter_function == MultimeterFunction::Current
        && let Some(xmm_part) = first_xmm
        && probes.len() < MAX_PROBES
    {
        let base = doc
            .part(xmm_part)
            .map(|p| p.designator.trim())
            .filter(|d| !d.is_empty())
            .unwrap_or("XMM1");
        let mut candidate = format!("I({base})");
        let mut suffix = 2usize;
        while !used_names.insert(candidate.to_ascii_lowercase()) {
            candidate = format!("I({base}_{suffix})");
            suffix += 1;
        }
        probes.push(ProbeSpec::branch_current(candidate.clone(), xmm_part));
        multimeter_current = Some(candidate);
    }

    let mut ensure_probe = |net: omnia_doc::NetId| {
        if net_to_probe.contains_key(&net) || probes.len() >= MAX_PROBES {
            return;
        }
        let base = net_labels
            .get(&net)
            .or_else(|| unlabelled_base.get(&net))
            .cloned()
            .unwrap_or_else(|| format!("N{}", net.0));
        let mut candidate = format!("V({base})");
        let mut suffix = 2usize;
        while !used_names.insert(candidate.to_ascii_lowercase()) {
            candidate = format!("V({base}_{suffix})");
            suffix += 1;
        }
        net_to_probe.insert(net, candidate.clone());
        probes.push(ProbeSpec::net_id_voltage(candidate, net));
    };

    for net in [xsc_a, xsc_b, xmm_pos, xmm_neg, xbp_in, xbp_out]
        .into_iter()
        .flatten()
    {
        ensure_probe(net);
    }
    for (_, net) in labelled {
        ensure_probe(net);
    }
    for net in unlabelled {
        ensure_probe(net);
    }

    let pin_port = |part_opt: Option<PartId>, pin_idx: u32| -> Option<InstrumentPort> {
        let part_id = part_opt?;
        let bnet = bindings.net_of_pin(part_id, pin_idx)?;
        if bnet.is_ground_reference() {
            Some(InstrumentPort::Ground)
        } else {
            net_to_probe
                .get(&bnet.net)
                .cloned()
                .map(InstrumentPort::Signal)
        }
    };

    let (scope_ch_a, scope_ch_b) = if first_xsc.is_some() {
        (
            xsc_a.and_then(|net| net_to_probe.get(&net).cloned()),
            xsc_b.and_then(|net| net_to_probe.get(&net).cloned()),
        )
    } else {
        (
            probes.first().map(|p| p.name.clone()),
            probes.get(1).map(|p| p.name.clone()),
        )
    };
    let (multimeter_pos, multimeter_neg) = if first_xmm.is_some() {
        (pin_port(first_xmm, 0), pin_port(first_xmm, 1))
    } else {
        (
            probes
                .first()
                .map(|p| InstrumentPort::Signal(p.name.clone())),
            Some(InstrumentPort::Ground),
        )
    };
    let (bode_in, bode_out) = if first_xbp.is_some() {
        (pin_port(first_xbp, 0), pin_port(first_xbp, 1))
    } else if probes.len() >= 2 {
        (
            Some(InstrumentPort::Signal(probes[0].name.clone())),
            Some(InstrumentPort::Signal(probes[1].name.clone())),
        )
    } else {
        (
            None,
            probes
                .first()
                .map(|p| InstrumentPort::Signal(p.name.clone())),
        )
    };

    let instrument_bindings = InstrumentBindings {
        scope_ch_a,
        scope_ch_b,
        multimeter_pos,
        multimeter_neg,
        multimeter_current,
        multimeter_function,
        multimeter_part_present: first_xmm.is_some(),
        bode_in,
        bode_out,
    };

    (probes, instrument_bindings)
}

pub struct SimController {
    analysis: AnalysisChoice,
    engine: EngineChoice,
    solver_options: SolverOptions,
    /// Electrical function used for the primary placed `XMM` multimeter on subsequent runs and
    /// ERC checks (`SD10`, `S5.1`).
    multimeter_function: MultimeterFunction,
    phase: SimPhase,
    /// Live `(lineage, revision)` the current ERC diagnostics describe, if any.
    erc_pair: Option<(DocLineage, u64)>,
    /// Multimeter function the current ERC diagnostics were computed under (`SD10`).
    erc_multimeter_function: MultimeterFunction,
    /// Monotonic counter bumped whenever `erc` or `erc_pair` changes (avoids cloning
    /// diagnostics on 100 ms sim-time ticks).
    erc_version: u64,
    erc: Vec<ErcDiagnostic>,
    /// Pair captured with the snapshot the current/last run was lowered from (`XD7`).
    run_pair: Option<(DocLineage, u64)>,
    /// Analysis choice captured when the current/last active run started, if any.
    run_analysis: Option<AnalysisChoice>,
    /// Monotonic counter bumped whenever `last_result` is set or cleared.
    result_version: u64,
    /// Completed result from the last run, cleared on new run or stale invalidation.
    last_result: Option<SimResult>,
    /// Instrument probe signal bindings resolved for the current/last run (`SD4`, `S3.6`).
    instrument_bindings: InstrumentBindings,
    /// Monotonic counter bumped whenever new live oscilloscope streams are installed.
    stream_version: u64,
    /// Pending SPSC `SampleRingConsumer`s awaiting attachment to `OscilloscopeView`.
    pending_scope_streams: Option<ScopeStreamChannels>,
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
            multimeter_function: MultimeterFunction::Voltage,
            phase: SimPhase::Idle,
            erc_pair: None,
            erc_multimeter_function: MultimeterFunction::Voltage,
            erc_version: 0,
            erc: Vec::new(),
            run_pair: None,
            run_analysis: None,
            result_version: 0,
            last_result: None,
            instrument_bindings: InstrumentBindings::default(),
            stream_version: 0,
            pending_scope_streams: None,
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

    /// Analysis choice captured when the current/last active run started, if any.
    pub fn run_analysis(&self) -> Option<AnalysisChoice> {
        self.run_analysis
    }

    /// Elapsed/final simulation time in seconds for an active or completed `Transient`
    /// run; `None` for `DC OP`, `AC Sweep`, `DC Sweep`, `Idle`, `Stale`, or `Failed`.
    pub fn transient_time_s(&self) -> Option<f64> {
        (self.run_analysis == Some(AnalysisChoice::Transient))
            .then(|| self.phase.sim_time_s())
            .flatten()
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

    /// Whether the shown ERC diagnostics describe exactly `pair` under the current multimeter
    /// electrical configuration (`SD10`).
    pub fn erc_is_fresh(&self, pair: (DocLineage, u64)) -> bool {
        self.erc_pair == Some(pair) && self.erc_multimeter_function == self.multimeter_function
    }

    /// Current electrical measurement function for the primary placed `XMM` multimeter (`SD10`).
    pub fn multimeter_function(&self) -> MultimeterFunction {
        self.multimeter_function
    }

    /// Updates the electrical measurement function for subsequent runs and re-schedules ERC on
    /// `doc` when provided (`SD10`, `S5.1`). Never mutates `Doc` (`SINV3`).
    pub fn set_multimeter_function(
        &mut self,
        function: MultimeterFunction,
        doc: Option<&Entity<Doc>>,
        cx: &mut Context<Self>,
    ) {
        if self.multimeter_function == function {
            return;
        }
        self.multimeter_function = function;
        if let Some(doc) = doc {
            self.schedule_erc(doc, cx);
        }
        cx.emit(SimEvent::StateChanged);
        cx.notify();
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

    /// Monotonic generation id for the active or last started run.
    pub fn run_gen(&self) -> u64 {
        self.run_gen
    }

    /// Instrument probe signal bindings resolved for the current/last run (`SD4`, `S3.6`).
    pub fn instrument_bindings(&self) -> &InstrumentBindings {
        &self.instrument_bindings
    }

    /// Monotonic version of live oscilloscope stream availability.
    pub fn stream_version(&self) -> u64 {
        self.stream_version
    }

    /// Claims the pending live oscilloscope `SampleRingConsumer` endpoints for the active run.
    pub fn take_scope_streams(&mut self) -> Option<ScopeStreamChannels> {
        self.pending_scope_streams.take()
    }

    /// Restores live oscilloscope `SampleRingConsumer` endpoints when an open floating frame is
    /// closed mid-run (`S3.6`) so reopening the frame before the run finishes continues streaming.
    pub fn return_scope_streams(&mut self, run_gen: u64, mut streams: ScopeStreamChannels) {
        if self.run_gen == run_gen
            && matches!(
                self.phase,
                SimPhase::Running { .. } | SimPhase::Paused { .. }
            )
        {
            streams.resumed_after_close = true;
            self.pending_scope_streams = Some(streams);
            self.stream_version += 1;
        }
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
        let multimeter_function = self.multimeter_function;
        let kind = self.engine_kind();
        self.cancel_active_handle(cx);
        self.pending_scope_streams = None;
        self.instrument_bindings = InstrumentBindings::default();
        let cancelled = Arc::new(AtomicBool::new(false));
        self.prepare_cancelled = cancelled.clone();
        if self.last_result.take().is_some() {
            self.result_version += 1;
        }
        self.run_pair = Some(pair);
        self.run_analysis = Some(analysis_choice);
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
            let lower_options = lower_options_for(&snapshot, &symbols, multimeter_function);
            let diagnostics = run_erc_with_options(&snapshot, &bindings, &lower_options)
                .map_err(SimFailure::Erc)?;
            if blocks_run(&diagnostics) {
                return Ok::<_, SimFailure>(RunOutcome::ErcBlocked(diagnostics));
            }
            if cancelled.load(Ordering::SeqCst) {
                return Ok(RunOutcome::Cancelled);
            }
            let (probes, instrument_bindings) =
                collect_run_probes(&snapshot, &bindings, &symbols, multimeter_function);
            let (ir, _map) = omnia_sim::CircuitIr::lower_with_options(
                &snapshot,
                &bindings,
                &analysis,
                &probes,
                &lower_options,
            )
            .map_err(SimFailure::Lower)?;
            if cancelled.load(Ordering::SeqCst) {
                return Ok(RunOutcome::Cancelled);
            }
            let (producers, scope_streams) = if matches!(analysis, Analysis::Tran { .. })
                && !ir.probes().is_empty()
            {
                let mut producers = Vec::with_capacity(ir.probes().len());
                let mut ch_a_consumer = None;
                let mut ch_b_consumer = None;
                let same_ch = instrument_bindings.scope_shared_probe();
                for probe in ir.probes() {
                    let (producer, consumer) = SampleRing::split();
                    producers.push(producer);
                    if instrument_bindings.scope_ch_a.as_deref() == Some(probe.name.as_str()) {
                        ch_a_consumer = Some(consumer);
                    } else if !same_ch
                        && instrument_bindings.scope_ch_b.as_deref() == Some(probe.name.as_str())
                    {
                        ch_b_consumer = Some(consumer);
                    }
                }
                let streams = (ch_a_consumer.is_some() || ch_b_consumer.is_some()).then(|| {
                    ScopeStreamChannels {
                        ch_a: ch_a_consumer,
                        ch_b: ch_b_consumer,
                        subtitle: instrument_bindings.scope_subtitle(),
                        resumed_after_close: false,
                    }
                });
                (producers, streams)
            } else {
                (Vec::new(), None)
            };
            let engine = match custom_factory {
                Some(factory) => factory(kind),
                None => build_real_engine(kind, solver_options).map_err(SimFailure::Engine)?,
            };
            let handle = engine
                .start(Arc::new(ir), analysis, Vec::new(), producers)
                .map_err(SimFailure::Engine)?;
            if cancelled.load(Ordering::SeqCst) {
                handle.cancel();
                drop(handle);
                return Ok(RunOutcome::Cancelled);
            }
            Ok(RunOutcome::Started {
                handle,
                erc: diagnostics,
                instrument_bindings: Box::new(instrument_bindings),
                scope_streams,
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
                    Ok(RunOutcome::Started {
                        handle,
                        erc,
                        instrument_bindings,
                        scope_streams,
                    }) => {
                        *this.handle.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
                        this.handle_installed = true;
                        this.erc = erc;
                        this.erc_pair = Some(pair);
                        this.erc_multimeter_function = multimeter_function;
                        this.erc_version += 1;
                        this.instrument_bindings = *instrument_bindings;
                        this.pending_scope_streams = scope_streams;
                        if this.pending_scope_streams.is_some() {
                            this.stream_version += 1;
                        }
                        cx.emit(SimEvent::ErcChanged);
                        cx.emit(SimEvent::StateChanged);
                        cx.notify();
                        this.poll_run(cx);
                        if std::mem::take(&mut this.pending_pause) {
                            this.pause(cx);
                        }
                    }
                    Ok(RunOutcome::Cancelled) => {}
                    Ok(RunOutcome::ErcBlocked(diagnostics)) => {
                        this.erc = diagnostics;
                        this.erc_pair = Some(pair);
                        this.erc_multimeter_function = multimeter_function;
                        this.erc_version += 1;
                        this.run_pair = None;
                        this.run_analysis = None;
                        this.pending_pause = false;
                        this.pending_scope_streams = None;
                        this.phase = SimPhase::Idle;
                        cx.emit(SimEvent::ErcChanged);
                        cx.emit(SimEvent::StateChanged);
                        cx.emit(SimEvent::RunBlockedByErc);
                        cx.notify();
                    }
                    Err(failure) => {
                        this.run_pair = None;
                        this.run_analysis = None;
                        this.pending_pause = false;
                        this.pending_scope_streams = None;
                        this.phase = SimPhase::Failed(failure.clone());
                        cx.emit(SimEvent::StateChanged);
                        cx.emit(SimEvent::RunFailed(failure));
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
                                let failure = SimFailure::Engine(error);
                                this.phase = SimPhase::Failed(failure.clone());
                                this.run_pair = None;
                                this.run_analysis = None;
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
                                cx.emit(SimEvent::RunFailed(failure));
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

    /// Returns the final sample timestamp across transient traces in `result`, if any.
    fn final_transient_time_s(result: &SimResult) -> Option<f64> {
        result
            .traces()
            .filter_map(|(_, trace)| match trace {
                Trace::Real(TraceKind::Transient, samples) => samples.last().map(|s| s.t),
                _ => None,
            })
            .filter(|t| t.is_finite() && *t >= 0.0)
            .reduce(f64::max)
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
                if this.run_gen != generation || !matches!(this.phase, SimPhase::Completed { .. }) {
                    return;
                }
                match result {
                    Ok(sim_result) => {
                        if let (SimPhase::Completed { sim_time_s }, Some(final_t)) =
                            (&mut this.phase, Self::final_transient_time_s(&sim_result))
                        {
                            *sim_time_s = sim_time_s.max(final_t);
                        }
                        this.last_result = Some(sim_result);
                        this.result_version += 1;
                        cx.emit(SimEvent::StateChanged);
                        cx.notify();
                    }
                    Err(error) => {
                        let failure = SimFailure::Engine(error);
                        this.run_pair = None;
                        this.run_analysis = None;
                        this.phase = SimPhase::Failed(failure.clone());
                        cx.emit(SimEvent::StateChanged);
                        cx.emit(SimEvent::RunFailed(failure));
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
        self.pending_scope_streams = None;
        self.run_gen += 1;
        if !matches!(self.phase, SimPhase::Stale) {
            self.run_pair = None;
            self.run_analysis = None;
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
        self.pending_scope_streams = None;
        self.instrument_bindings = InstrumentBindings::default();
        self.run_gen += 1;
        self.erc_gen += 1;
        self.run_pair = None;
        self.run_analysis = None;
        if self.last_result.take().is_some() {
            self.result_version += 1;
        }
        self.erc.clear();
        self.erc_pair = None;
        self.erc_multimeter_function = self.multimeter_function;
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
            }
            if was_running || matches!(self.phase, SimPhase::Completed { .. }) {
                self.pending_scope_streams = None;
                self.run_gen += 1;
                self.run_analysis = None;
                if self.last_result.take().is_some() {
                    self.result_version += 1;
                }
                self.phase = SimPhase::Stale;
                state_changed = true;
            }
        } else if matches!(self.phase, SimPhase::Failed(_)) && self.erc_pair != Some(pair) {
            self.pending_scope_streams = None;
            self.run_analysis = None;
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
        let multimeter_function = self.multimeter_function;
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
                let lower_options = lower_options_for(&snapshot, &symbols, multimeter_function);
                run_erc_with_options(&snapshot, &bindings, &lower_options).ok()
            });
            let diagnostics = job.await;
            let _ = this.update(cx, |this, cx| {
                if this.erc_gen != generation {
                    return;
                }
                if let Some(diagnostics) = diagnostics {
                    this.erc = diagnostics;
                    this.erc_pair = Some(pair);
                    this.erc_multimeter_function = multimeter_function;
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
        instrument_bindings: Box<InstrumentBindings>,
        scope_streams: Option<ScopeStreamChannels>,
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

    #[test]
    fn s3_6_analysis_spec_detects_ic_and_uses_40ms_default() {
        let catalog = omnia_parts::Catalog::builtin();
        let mut doc = Doc::new();
        let c1_cmd = catalog
            .place_command_with_value(
                "omnia:capacitor",
                Pt { x: 0, y: 0 },
                Orient::IDENTITY,
                "C1".into(),
                Some("22n"),
            )
            .unwrap();
        let c1_change = doc.apply(c1_cmd).unwrap();
        let [ItemId::Part(c1)] = c1_change.added.as_slice() else {
            panic!("one capacitor");
        };
        let c1 = *c1;
        assert_eq!(
            analysis_spec_for(AnalysisChoice::Transient, &doc),
            Analysis::Tran {
                step_s: 20e-6,
                stop_s: 40e-3,
                start_s: 0.0,
                max_step_s: Some(20e-6),
                uic: false,
            }
        );

        let ic = omnia_doc::parse_value("5m", Some("V")).unwrap();
        doc.apply(Command::SetParam {
            part: c1,
            name: "ic".into(),
            value: Some(ParamValue::Real {
                raw: "5m".into(),
                value: ic,
            }),
        })
        .unwrap();
        assert_eq!(
            analysis_spec_for(AnalysisChoice::Transient, &doc),
            Analysis::Tran {
                step_s: 20e-6,
                stop_s: 40e-3,
                start_s: 0.0,
                max_step_s: Some(20e-6),
                uic: true,
            }
        );
    }

    #[test]
    fn s3_6_collect_run_probes_prioritizes_placed_instruments() {
        let catalog = omnia_parts::Catalog::builtin();
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let place = |doc: &mut Doc, source: &str, x: i32, y: i32, des: &str| -> PartId {
            let cmd = catalog
                .place_command(source, Pt { x, y }, Orient::IDENTITY, des.into())
                .unwrap();
            let change = doc.apply(cmd).unwrap();
            let [ItemId::Part(pid)] = change.added.as_slice() else {
                panic!("one part");
            };
            *pid
        };

        let gnd = place(&mut doc, "omnia:ground", 0, 20_320_000, "");
        let v1 = place(&mut doc, "omnia:vsource-dc", -20_320_000, 0, "V1");
        let r1 = place(&mut doc, "omnia:resistor", 0, 0, "R1");
        let xsc = place(&mut doc, "omnia:oscilloscope", 40_640_000, 0, "XSC1");
        let xmm = place(&mut doc, "omnia:multimeter", 40_640_000, 30_480_000, "XMM1");

        let gp = doc.pins(gnd).unwrap()[0];
        let vp = doc.pins(v1).unwrap().to_vec();
        let rp = doc.pins(r1).unwrap().to_vec();
        let xscp = doc.pins(xsc).unwrap().to_vec();
        let xmmp = doc.pins(xmm).unwrap().to_vec();

        doc.apply(Command::AddLabel(omnia_doc::Label {
            at: vp[0],
            text: "AAA".into(),
        }))
        .unwrap();
        doc.apply(Command::AddLabel(omnia_doc::Label {
            at: rp[1],
            text: "ZZZ_OUT".into(),
        }))
        .unwrap();
        doc.apply(Command::AddLabel(omnia_doc::Label {
            at: xscp[0],
            text: "ZZZ_OUT".into(),
        }))
        .unwrap();
        doc.apply(Command::AddLabel(omnia_doc::Label {
            at: xscp[1],
            text: "MID".into(),
        }))
        .unwrap();
        doc.apply(Command::AddLabel(omnia_doc::Label {
            at: xmmp[0],
            text: "ZZZ_OUT".into(),
        }))
        .unwrap();
        let corner_v = Pt {
            x: vp[1].x,
            y: gp.y,
        };
        let corner_xmm = Pt {
            x: xmmp[1].x,
            y: gp.y,
        };
        doc.apply(Command::AddWires(vec![
            omnia_doc::Wire {
                a: vp[1],
                b: corner_v,
            },
            omnia_doc::Wire { a: corner_v, b: gp },
            omnia_doc::Wire {
                a: xmmp[1],
                b: corner_xmm,
            },
            omnia_doc::Wire {
                a: corner_xmm,
                b: gp,
            },
        ]))
        .unwrap();

        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let (probes, inst) =
            collect_run_probes(&doc, &bindings, &symbols, MultimeterFunction::Voltage);

        // XSC1 Ch A ("ZZZ_OUT") and Ch B ("MID") are prioritized ahead of alphabetical "AAA".
        assert_eq!(probes[0].name, "V(ZZZ_OUT)");
        assert_eq!(probes[1].name, "V(MID)");
        assert_eq!(inst.scope_ch_a.as_deref(), Some("V(ZZZ_OUT)"));
        assert_eq!(inst.scope_ch_b.as_deref(), Some("V(MID)"));
        assert_eq!(
            inst.multimeter_pos,
            Some(InstrumentPort::Signal("V(ZZZ_OUT)".to_owned()))
        );
        assert_eq!(inst.multimeter_neg, Some(InstrumentPort::Ground));
    }

    #[test]
    fn s3_6_collect_run_probes_preserves_grounded_port_semantics() {
        let catalog = omnia_parts::Catalog::builtin();
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let place = |doc: &mut Doc, source: &str, x: i32, y: i32, des: &str| -> PartId {
            let cmd = catalog
                .place_command(source, Pt { x, y }, Orient::IDENTITY, des.into())
                .unwrap();
            let change = doc.apply(cmd).unwrap();
            let [ItemId::Part(pid)] = change.added.as_slice() else {
                panic!("one part");
            };
            *pid
        };
        let label_pin = |doc: &mut Doc, part: PartId, idx: usize, name: &str| {
            let at = doc.pins(part).unwrap()[idx];
            doc.apply(Command::AddLabel(omnia_doc::Label {
                at,
                text: name.into(),
            }))
            .unwrap();
        };

        let gnd = place(&mut doc, "omnia:ground", 0, 20_320_000, "");
        let v1 = place(&mut doc, "omnia:vsource-dc", -20_320_000, 0, "V1");
        let xmm = place(&mut doc, "omnia:multimeter", 40_640_000, 0, "XMM1");
        let xbp = place(
            &mut doc,
            "omnia:bode-plotter",
            40_640_000,
            30_480_000,
            "XBP1",
        );

        label_pin(&mut doc, gnd, 0, "0");
        label_pin(&mut doc, v1, 0, "VIN");
        label_pin(&mut doc, v1, 1, "0");
        // Inverted XMM1 (+ on Ground, - on VIN) and grounded XBP1 IN.
        label_pin(&mut doc, xmm, 0, "0");
        label_pin(&mut doc, xmm, 1, "VIN");
        label_pin(&mut doc, xbp, 0, "0");
        label_pin(&mut doc, xbp, 1, "VOUT");
        let r1 = place(&mut doc, "omnia:resistor", 0, 0, "R1");
        label_pin(&mut doc, r1, 0, "VIN");
        label_pin(&mut doc, r1, 1, "VOUT");

        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let (_probes, inst) =
            collect_run_probes(&doc, &bindings, &symbols, MultimeterFunction::Voltage);

        assert_eq!(inst.multimeter_pos, Some(InstrumentPort::Ground));
        assert_eq!(
            inst.multimeter_neg,
            Some(InstrumentPort::Signal("V(VIN)".to_owned()))
        );
        assert_eq!(inst.bode_in, Some(InstrumentPort::Ground));
        assert_eq!(
            inst.bode_out,
            Some(InstrumentPort::Signal("V(VOUT)".to_owned()))
        );
    }

    /// Editing or switching documents after `poll_run` enters `Completed` but before
    /// `reap_completed` returns must increment `run_gen` and discard the late result.
    #[gpui::test]
    fn s3_6_note_live_doc_during_reap_completed_discards_stale_result(cx: &mut TestAppContext) {
        let (controller, inner, cx) = fake_controller(cx);
        let doc = empty_doc(cx);
        let replacement = empty_doc(cx);
        run_until_running(&controller, &doc, cx);

        let triggered = Arc::new(AtomicBool::new(false));
        let triggered_obs = triggered.clone();
        let replacement_obs = replacement.clone();
        let _sub = cx.update(|_, cx| {
            cx.observe(&controller, move |ctrl, cx| {
                if !triggered_obs.load(Ordering::SeqCst)
                    && matches!(ctrl.read(cx).phase(), SimPhase::Completed { .. })
                    && ctrl.read(cx).last_result().is_none()
                {
                    triggered_obs.store(true, Ordering::SeqCst);
                    ctrl.update(cx, |c, cx| c.note_live_doc(&replacement_obs, cx));
                }
            })
        });

        inner.completed.store(true, Ordering::SeqCst);
        cx.executor().advance_clock(POLL_INTERVAL * 2);
        cx.run_until_parked();

        assert!(
            triggered.load(Ordering::SeqCst),
            "observer must intercept Completed before reap_completed lands"
        );
        assert_eq!(inner.waits.load(Ordering::SeqCst), 1);
        cx.update(|_, cx| {
            let c = controller.read(cx);
            assert_eq!(c.phase(), &SimPhase::Stale);
            assert!(c.last_result().is_none());
        });
    }

    #[gpui::test]
    fn s3_6_reap_completed_sets_final_transient_sim_time_and_leaves_op_none(
        cx: &mut TestAppContext,
    ) {
        use omnia_sim::Sample;

        struct TraceHandle {
            inner: Arc<FakeInner>,
            ir: Arc<CircuitIr>,
            analysis: Analysis,
        }
        impl SimRunHandle for TraceHandle {
            fn state(&self) -> EngineState {
                if self.inner.completed.load(Ordering::SeqCst) {
                    EngineState::Completed
                } else {
                    match self.analysis {
                        Analysis::Tran { .. } => EngineState::Running {
                            sim_time_s: 0.030,
                            progress: None,
                        },
                        _ => EngineState::Running {
                            sim_time_s: 0.0,
                            progress: None,
                        },
                    }
                }
            }
            fn pause(&self) -> Result<(), SimError> {
                Ok(())
            }
            fn resume(&self) -> Result<(), SimError> {
                Ok(())
            }
            fn cancel(&self) {}
            fn wait(self: Box<Self>) -> Result<SimResult, SimError> {
                let mut res = SimResult::new(&self.ir);
                match self.analysis {
                    Analysis::Tran { .. } => {
                        res.store_real(
                            "V(N1)",
                            TraceKind::Transient,
                            &[Sample { t: 0.0, y: 0.0 }, Sample { t: 0.040, y: 1.0 }],
                        )
                        .unwrap();
                    }
                    Analysis::Ac { .. } => {
                        res.store_ac(
                            "V(N1)",
                            &[omnia_sim::AcSample {
                                hz: 1_000.0,
                                magnitude: 1.0,
                                phase_deg: 0.0,
                            }],
                        )
                        .unwrap();
                    }
                    _ => {
                        res.store_real(
                            "V(N1)",
                            TraceKind::OperatingPoint,
                            &[Sample { t: 0.0, y: 1.0 }],
                        )
                        .unwrap();
                    }
                }
                Ok(res)
            }
        }
        struct TraceEngine {
            inner: Arc<FakeInner>,
        }
        impl SimEngine for TraceEngine {
            fn kind(&self) -> EngineKind {
                EngineKind::RisC
            }
            fn start(
                &self,
                ir: Arc<CircuitIr>,
                analysis: Analysis,
                _probes: Vec<ProbeSpec>,
                _rings: Vec<SampleRingProducer>,
            ) -> Result<Box<dyn SimRunHandle>, SimError> {
                Ok(Box::new(TraceHandle {
                    inner: self.inner.clone(),
                    ir,
                    analysis,
                }))
            }
        }

        let inner = Arc::new(FakeInner::default());
        let factory_inner = inner.clone();
        let (controller, cx) = cx.add_window_view(|_, _| {
            SimController::with_factory(Arc::new(move |_| {
                Box::new(TraceEngine {
                    inner: factory_inner.clone(),
                }) as Box<dyn SimEngine>
            }))
        });
        let doc = empty_doc(cx);

        // 1. Transient run finishes at t = 0.040 s even though last Running poll showed 0.030 s.
        cx.update(|_, cx| {
            controller.update(cx, |c, cx| {
                c.select_analysis(AnalysisChoice::Transient, cx);
                c.run(&doc, cx);
            });
        });
        cx.run_until_parked();
        inner.completed.store(true, Ordering::SeqCst);
        cx.executor().advance_clock(POLL_INTERVAL * 2);
        cx.run_until_parked();
        cx.update(|_, cx| {
            let c = controller.read(cx);
            assert_eq!(c.phase(), &SimPhase::Completed { sim_time_s: 0.040 });
            assert_eq!(c.run_analysis(), Some(AnalysisChoice::Transient));
            assert_eq!(c.transient_time_s(), Some(0.040));
        });

        // Switching the analysis selector after completion does not clobber the captured run analysis.
        cx.update(|_, cx| {
            controller.update(cx, |c, cx| c.select_analysis(AnalysisChoice::DcOp, cx));
        });
        cx.update(|_, cx| {
            let c = controller.read(cx);
            assert_eq!(c.run_analysis(), Some(AnalysisChoice::Transient));
            assert_eq!(c.transient_time_s(), Some(0.040));
        });

        // 2. OperatingPoint leaves Completed { sim_time_s: 0.0 } and transient_time_s() == None.
        inner.completed.store(false, Ordering::SeqCst);
        cx.update(|_, cx| {
            controller.update(cx, |c, cx| {
                c.select_analysis(AnalysisChoice::DcOp, cx);
                c.run(&doc, cx);
            });
        });
        cx.run_until_parked();
        inner.completed.store(true, Ordering::SeqCst);
        cx.executor().advance_clock(POLL_INTERVAL * 2);
        cx.run_until_parked();
        cx.update(|_, cx| {
            let c = controller.read(cx);
            assert_eq!(c.phase(), &SimPhase::Completed { sim_time_s: 0.0 });
            assert_eq!(c.run_analysis(), Some(AnalysisChoice::DcOp));
            assert_eq!(c.transient_time_s(), None);
        });

        // 3. AC Sweep also yields transient_time_s() == None.
        inner.completed.store(false, Ordering::SeqCst);
        cx.update(|_, cx| {
            controller.update(cx, |c, cx| {
                c.select_analysis(AnalysisChoice::AcSweep, cx);
                c.run(&doc, cx);
            });
        });
        cx.run_until_parked();
        inner.completed.store(true, Ordering::SeqCst);
        cx.executor().advance_clock(POLL_INTERVAL * 2);
        cx.run_until_parked();
        cx.update(|_, cx| {
            let c = controller.read(cx);
            assert_eq!(c.phase(), &SimPhase::Completed { sim_time_s: 0.0 });
            assert_eq!(c.run_analysis(), Some(AnalysisChoice::AcSweep));
            assert_eq!(c.transient_time_s(), None);
        });
    }

    #[gpui::test]
    fn debounced_erc_does_not_emit_run_blocked_but_explicit_run_does(cx: &mut TestAppContext) {
        let (controller, _inner, cx) = fake_controller(cx);
        let (doc, _part) = modelled_resistor_doc(cx);
        let events = Arc::new(Mutex::new(Vec::<SimEvent>::new()));
        let events_sub = events.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&controller, move |_ctrl, event: &SimEvent, _cx| {
                events_sub.lock().unwrap().push(event.clone());
            })
        });

        cx.update(|_, cx| controller.update(cx, |c, cx| c.schedule_erc(&doc, cx)));
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        {
            let recorded = events.lock().unwrap();
            assert!(recorded.contains(&SimEvent::ErcChanged));
            assert!(
                !recorded.contains(&SimEvent::RunBlockedByErc),
                "passive debounced ERC must never emit RunBlockedByErc: {recorded:?}"
            );
        }

        events.lock().unwrap().clear();
        cx.update(|_, cx| controller.update(cx, |c, cx| c.run(&doc, cx)));
        cx.run_until_parked();
        {
            let recorded = events.lock().unwrap();
            assert!(
                recorded.contains(&SimEvent::RunBlockedByErc),
                "explicit Run blocked by ERC must emit RunBlockedByErc: {recorded:?}"
            );
        }
    }

    #[gpui::test]
    fn all_three_failure_paths_emit_run_failed(cx: &mut TestAppContext) {
        #[derive(Clone, Copy)]
        enum FailMode {
            StartErr,
            PollFailed,
            WaitErr,
        }
        struct FailingHandle {
            mode: FailMode,
        }
        impl SimRunHandle for FailingHandle {
            fn state(&self) -> EngineState {
                match self.mode {
                    FailMode::StartErr => EngineState::Idle,
                    FailMode::PollFailed => {
                        EngineState::Failed(SimError::TimestepTooSmall { t: 0.001 })
                    }
                    FailMode::WaitErr => EngineState::Completed,
                }
            }
            fn pause(&self) -> Result<(), SimError> {
                Ok(())
            }
            fn resume(&self) -> Result<(), SimError> {
                Ok(())
            }
            fn cancel(&self) {}
            fn wait(self: Box<Self>) -> Result<SimResult, SimError> {
                Err(SimError::ResultCapReached)
            }
        }
        struct FailingEngine {
            mode: FailMode,
        }
        impl SimEngine for FailingEngine {
            fn kind(&self) -> EngineKind {
                EngineKind::RisC
            }
            fn start(
                &self,
                _ir: Arc<CircuitIr>,
                _analysis: Analysis,
                _probes: Vec<ProbeSpec>,
                _rings: Vec<SampleRingProducer>,
            ) -> Result<Box<dyn SimRunHandle>, SimError> {
                match self.mode {
                    FailMode::StartErr => Err(SimError::WorkerCrashed),
                    FailMode::PollFailed | FailMode::WaitErr => {
                        Ok(Box::new(FailingHandle { mode: self.mode }))
                    }
                }
            }
        }

        for (mode, expected) in [
            (FailMode::StartErr, SimError::WorkerCrashed),
            (
                FailMode::PollFailed,
                SimError::TimestepTooSmall { t: 0.001 },
            ),
            (FailMode::WaitErr, SimError::ResultCapReached),
        ] {
            let (controller, cx) = cx.add_window_view(|_, _| {
                SimController::with_factory(Arc::new(move |_| {
                    Box::new(FailingEngine { mode }) as Box<dyn SimEngine>
                }))
            });
            let doc = empty_doc(cx);
            let events = Arc::new(Mutex::new(Vec::<SimEvent>::new()));
            let events_sub = events.clone();
            let _sub = cx.update(|_, cx| {
                cx.subscribe(&controller, move |_ctrl, event: &SimEvent, _cx| {
                    events_sub.lock().unwrap().push(event.clone());
                })
            });

            cx.update(|_, cx| controller.update(cx, |c, cx| c.run(&doc, cx)));
            cx.run_until_parked();
            if !matches!(mode, FailMode::StartErr) {
                cx.executor().advance_clock(POLL_INTERVAL * 2);
                cx.run_until_parked();
            }

            let expected_failure = SimFailure::Engine(expected);
            cx.update(|_, cx| {
                assert_eq!(
                    controller.read(cx).phase(),
                    &SimPhase::Failed(expected_failure.clone())
                );
            });
            let recorded = events.lock().unwrap();
            let run_failed: Vec<&SimFailure> = recorded
                .iter()
                .filter_map(|event| match event {
                    SimEvent::RunFailed(failure) => Some(failure),
                    _ => None,
                })
                .collect();
            assert_eq!(
                run_failed,
                vec![&expected_failure],
                "expected exactly one RunFailed({expected_failure:?}) in {recorded:?}"
            );
        }
    }
}
