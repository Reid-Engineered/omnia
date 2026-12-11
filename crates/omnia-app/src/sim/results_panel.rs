//! Bottom-dock Results panel (`S3.5`; `SD4`, `SD13`, `UK11`, `UB3`, `UQ14`):
//!
//! Renders inside `U1.7`'s `dock-results` bottom dock with tabbed views:
//! - Multi-trace waveform plot (`TRAN`, `AC` magnitude dB + phase deg, `DC`, `OP` levels),
//! - Operating Point & deterministic Measurements table (`vpp`, `vrms`, `vavg`, `freq`,
//!   `duty`, `rise_time`, `bandwidth_3db`, `phase_margin`),
//! - Diagnostics / ERC list (clicking a row emits [`ResultsPanelEvent::JumpTo`] to select
//!   the attributed part on the sheet without repainting `SheetView`),
//! - Deterministic CSV export (`export_csv`, byte-identical across runs and trace order).
//!
//! All colours come from `omnia-theme` tokens (`INV6`), and interactive controls use
//! `UQ14`/`UG16`-clean pointer activation (`no_pointer_focus` + mouse-down/up) so focus
//! never leaves the sheet and `UB3` (`0` `SheetView` paints) holds.

use crate::{
    sim::{SimController, SimFailure, SimPhase},
    theme::{self, ThemeObserver},
    widgets::button::no_pointer_focus,
};
use gpui::{
    Bounds, Context, EventEmitter, FontWeight, Hsla, IntoElement, MouseButton, PathBuilder, Pixels,
    Render, Role, SharedString, Window, canvas, div, point, prelude::*, px,
};
use omnia_doc::{DocLineage, PartId};
use omnia_sim::{
    AcSample, ErcDiagnostic, ErcSeverity, Sample, SimError, SimResult, Trace, TraceKind,
    format_spice_number, measure,
};
use omnia_theme::{Rgba, Theme};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    path::PathBuf,
    rc::Rc,
};

const MAX_PLOT_BUCKETS: usize = 512;
const PLOT_GRID_X: usize = 8;
const PLOT_GRID_Y: usize = 4;

/// Active tab inside [`ResultsPanel`] (`SD4`, `S3.5`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResultsTab {
    #[default]
    Plot,
    OperatingPoint,
    Diagnostics,
}

impl ResultsTab {
    pub const ALL: [Self; 3] = [Self::Plot, Self::OperatingPoint, Self::Diagnostics];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Plot => "results-tab-plot",
            Self::OperatingPoint => "results-tab-op",
            Self::Diagnostics => "results-tab-diagnostics",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Plot => "Plot",
            Self::OperatingPoint => "OP & Measures",
            Self::Diagnostics => "Diagnostics",
        }
    }
}

/// Events emitted by [`ResultsPanel`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResultsPanelEvent {
    /// Focus/select an attributed part on the sheet (`SD4`, `S3.5`).
    JumpTo(PartId),
    /// Deterministic CSV export payload produced for the active results.
    ExportCsv(String),
}

impl EventEmitter<ResultsPanelEvent> for ResultsPanel {}

/// Classification of the active plot in [`ResultsPanel`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlotKind {
    OperatingPoint,
    Transient,
    Dc,
    Ac,
}

/// One real-valued series (`TRAN` or `DC`) prepared for plotting.
#[derive(Clone, Debug, PartialEq)]
pub struct RealSeries {
    pub name: String,
    pub samples: Vec<Sample>,
}

/// One AC frequency-response series prepared for dual magnitude/phase plotting.
#[derive(Clone, Debug, PartialEq)]
pub struct AcSeries {
    pub name: String,
    pub samples: Vec<AcSample>,
}

/// One Operating Point DC level entry prepared for plotting.
#[derive(Clone, Debug, PartialEq)]
pub struct OpLevel {
    pub name: String,
    pub value: f64,
}

/// Deterministic plot payload extracted from a [`SimResult`].
#[derive(Clone, Debug, PartialEq)]
pub struct PlotModel {
    pub kind: PlotKind,
    pub real_series: Vec<RealSeries>,
    pub ac_series: Vec<AcSeries>,
    pub op_levels: Vec<OpLevel>,
    pub x_bounds: (f64, f64),
    pub y_bounds: (f64, f64),
    pub phase_bounds: (f64, f64),
}

impl PlotModel {
    /// Builds a deterministic [`PlotModel`] from `result`, sorting traces by name (`SINV2`).
    /// Returns `None` when `result` contains no traces.
    pub fn from_result(result: &SimResult) -> Option<Self> {
        let mut traces: Vec<(&str, &Trace)> = result.traces().collect();
        if traces.is_empty() {
            return None;
        }
        traces.sort_by(|a, b| a.0.cmp(b.0));

        let mut real_tran = Vec::new();
        let mut real_dc = Vec::new();
        let mut op_levels = Vec::new();
        let mut ac_series = Vec::new();

        for (name, trace) in traces {
            match trace {
                Trace::Real(TraceKind::Transient, samples) => {
                    real_tran.push(RealSeries {
                        name: name.to_owned(),
                        samples: samples.clone(),
                    });
                }
                Trace::Real(TraceKind::Dc, samples) => {
                    real_dc.push(RealSeries {
                        name: name.to_owned(),
                        samples: samples.clone(),
                    });
                }
                Trace::Real(TraceKind::OperatingPoint, samples) => {
                    if let Some(first) = samples.first() {
                        op_levels.push(OpLevel {
                            name: name.to_owned(),
                            value: first.y,
                        });
                    }
                }
                Trace::Ac(samples) => {
                    ac_series.push(AcSeries {
                        name: name.to_owned(),
                        samples: samples.clone(),
                    });
                }
            }
        }

        if !ac_series.is_empty() {
            let (x_bounds, y_bounds, phase_bounds) = ac_bounds(&ac_series);
            return Some(Self {
                kind: PlotKind::Ac,
                real_series: Vec::new(),
                ac_series,
                op_levels: Vec::new(),
                x_bounds,
                y_bounds,
                phase_bounds,
            });
        }
        if !real_tran.is_empty() {
            let (x_bounds, y_bounds) = real_bounds(&real_tran);
            return Some(Self {
                kind: PlotKind::Transient,
                real_series: real_tran,
                ac_series: Vec::new(),
                op_levels: Vec::new(),
                x_bounds,
                y_bounds,
                phase_bounds: (0.0, 0.0),
            });
        }
        if !real_dc.is_empty() {
            let (x_bounds, y_bounds) = real_bounds(&real_dc);
            return Some(Self {
                kind: PlotKind::Dc,
                real_series: real_dc,
                ac_series: Vec::new(),
                op_levels: Vec::new(),
                x_bounds,
                y_bounds,
                phase_bounds: (0.0, 0.0),
            });
        }
        if !op_levels.is_empty() {
            let mut y_min = 0.0_f64;
            let mut y_max = 0.0_f64;
            for level in &op_levels {
                if level.value.is_finite() {
                    y_min = y_min.min(level.value);
                    y_max = y_max.max(level.value);
                }
            }
            let y_bounds = pad_range(y_min, y_max);
            return Some(Self {
                kind: PlotKind::OperatingPoint,
                real_series: Vec::new(),
                ac_series: Vec::new(),
                op_levels,
                x_bounds: (0.0, 1.0),
                y_bounds,
                phase_bounds: (0.0, 0.0),
            });
        }
        None
    }

    /// All trace names in deterministic sorted order.
    pub fn trace_names(&self) -> Vec<&str> {
        match self.kind {
            PlotKind::Ac => self.ac_series.iter().map(|s| s.name.as_str()).collect(),
            PlotKind::Transient | PlotKind::Dc => {
                self.real_series.iter().map(|s| s.name.as_str()).collect()
            }
            PlotKind::OperatingPoint => self.op_levels.iter().map(|s| s.name.as_str()).collect(),
        }
    }
}

/// Measurement values computed for one trace in the Operating Point & Measurements table.
#[derive(Clone, Debug, PartialEq)]
pub struct MeasurementRow {
    pub signal: String,
    pub kind: MeasurementKind,
}

/// Analysis-specific deterministic measurement values for one signal.
#[derive(Clone, Debug, PartialEq)]
pub enum MeasurementKind {
    OperatingPoint {
        value: f64,
    },
    Transient {
        min: Option<f64>,
        max: Option<f64>,
        vpp: Option<f64>,
        vrms: Option<f64>,
        vavg: Option<f64>,
        freq: Option<f64>,
        duty: Option<f64>,
        rise_time: Option<f64>,
    },
    Ac {
        dc_gain_db: Option<f64>,
        peak_db: Option<f64>,
        bandwidth_3db_hz: Option<f64>,
        phase_margin_deg: Option<f64>,
    },
    Dc {
        min: Option<f64>,
        max: Option<f64>,
        span: Option<f64>,
    },
}

/// Computes deterministic measurement rows for every trace in `result`, sorted by signal name.
pub fn compute_measurements(result: &SimResult) -> Vec<MeasurementRow> {
    let mut traces: Vec<(&str, &Trace)> = result.traces().collect();
    traces.sort_by(|a, b| a.0.cmp(b.0));

    let mut rows = Vec::with_capacity(traces.len());
    for (name, trace) in traces {
        let kind = match trace {
            Trace::Real(TraceKind::OperatingPoint, samples) => {
                let value = samples.first().map_or(f64::NAN, |s| s.y);
                MeasurementKind::OperatingPoint { value }
            }
            Trace::Real(TraceKind::Transient, samples) => {
                let (min, max) = min_max_y(samples);
                MeasurementKind::Transient {
                    min,
                    max,
                    vpp: measure::vpp(samples),
                    vrms: measure::vrms(samples),
                    vavg: measure::vavg(samples),
                    freq: measure::freq(samples),
                    duty: measure::duty(samples),
                    rise_time: measure::rise_time(samples),
                }
            }
            Trace::Real(TraceKind::Dc, samples) => {
                let (min, max) = min_max_y(samples);
                MeasurementKind::Dc {
                    min,
                    max,
                    span: measure::vpp(samples),
                }
            }
            Trace::Ac(samples) => {
                let dc_gain_db = samples
                    .iter()
                    .filter(|s| s.hz.is_finite() && s.hz > 0.0)
                    .min_by(|a, b| a.hz.total_cmp(&b.hz))
                    .and_then(|s| mag_to_db(s.magnitude));
                let peak_db = samples
                    .iter()
                    .filter_map(|s| mag_to_db(s.magnitude))
                    .reduce(f64::max);
                MeasurementKind::Ac {
                    dc_gain_db,
                    peak_db,
                    bandwidth_3db_hz: measure::bandwidth_3db(samples),
                    phase_margin_deg: measure::phase_margin(samples),
                }
            }
        };
        rows.push(MeasurementRow {
            signal: name.to_owned(),
            kind,
        });
    }
    rows
}

/// Exports `result` to deterministic RFC-4180 CSV with LF line endings.
///
/// Traces are sorted by signal name so output is byte-identical regardless of trace
/// insertion order or hash-map seeding. `-0.0` is normalized to `0.0`.
pub fn export_csv(result: &SimResult) -> String {
    let mut traces: Vec<(&str, &Trace)> = result.traces().collect();
    if traces.is_empty() {
        return String::new();
    }
    traces.sort_by(|a, b| a.0.cmp(b.0));

    let mut ac_traces: Vec<(&str, &[AcSample])> = Vec::new();
    let mut tran_traces: Vec<(&str, &[Sample])> = Vec::new();
    let mut dc_traces: Vec<(&str, &[Sample])> = Vec::new();
    let mut op_traces: Vec<(&str, &[Sample])> = Vec::new();

    for (name, trace) in traces {
        match trace {
            Trace::Ac(samples) => ac_traces.push((name, samples.as_slice())),
            Trace::Real(TraceKind::Transient, samples) => {
                tran_traces.push((name, samples.as_slice()))
            }
            Trace::Real(TraceKind::Dc, samples) => dc_traces.push((name, samples.as_slice())),
            Trace::Real(TraceKind::OperatingPoint, samples) => {
                op_traces.push((name, samples.as_slice()))
            }
        }
    }

    let mut out = String::new();
    if !ac_traces.is_empty() {
        write_ac_csv(&mut out, &ac_traces);
    } else if !tran_traces.is_empty() {
        write_real_csv(&mut out, "time_s", &tran_traces);
    } else if !dc_traces.is_empty() {
        write_real_csv(&mut out, "sweep", &dc_traces);
    } else if !op_traces.is_empty() {
        out.push_str("signal,value\n");
        for (name, samples) in op_traces {
            push_csv_cell(&mut out, name);
            out.push(',');
            if let Some(first) = samples.first() {
                push_csv_number(&mut out, first.y);
            }
            out.push('\n');
        }
    }
    out
}

fn write_real_csv(out: &mut String, x_header: &str, traces: &[(&str, &[Sample])]) {
    push_csv_cell(out, x_header);
    for (name, _) in traces {
        out.push(',');
        push_csv_cell(out, name);
    }
    out.push('\n');

    if grids_match_real(traces) {
        let len = traces.first().map_or(0, |(_, s)| s.len());
        for i in 0..len {
            push_csv_number(out, traces[0].1[i].t);
            for (_, samples) in traces {
                out.push(',');
                push_csv_number(out, samples[i].y);
            }
            out.push('\n');
        }
        return;
    }

    let mut axes: Vec<f64> = traces
        .iter()
        .flat_map(|(_, samples)| samples.iter().map(|s| normalize_zero(s.t)))
        .collect();
    axes.sort_by(f64::total_cmp);
    axes.dedup_by(|a, b| a.to_bits() == b.to_bits());

    let sorted_traces: Vec<Vec<Sample>> = traces
        .iter()
        .map(|(_, samples)| {
            let mut copy = samples.to_vec();
            copy.sort_by(|a, b| normalize_zero(a.t).total_cmp(&normalize_zero(b.t)));
            copy
        })
        .collect();

    let mut cursors = vec![0usize; sorted_traces.len()];
    for x in axes {
        push_csv_number(out, x);
        let x_bits = x.to_bits();
        for (idx, samples) in sorted_traces.iter().enumerate() {
            out.push(',');
            while cursors[idx] < samples.len()
                && normalize_zero(samples[cursors[idx]].t).total_cmp(&x) == std::cmp::Ordering::Less
            {
                cursors[idx] += 1;
            }
            if cursors[idx] < samples.len()
                && normalize_zero(samples[cursors[idx]].t).to_bits() == x_bits
            {
                push_csv_number(out, samples[cursors[idx]].y);
                cursors[idx] += 1;
            }
        }
        out.push('\n');
    }
}

fn write_ac_csv(out: &mut String, traces: &[(&str, &[AcSample])]) {
    out.push_str("hz");
    for (name, _) in traces {
        out.push(',');
        push_csv_cell(out, &format!("{name}_mag"));
        out.push(',');
        push_csv_cell(out, &format!("{name}_phase_deg"));
    }
    out.push('\n');

    if grids_match_ac(traces) {
        let len = traces.first().map_or(0, |(_, s)| s.len());
        for i in 0..len {
            push_csv_number(out, traces[0].1[i].hz);
            for (_, samples) in traces {
                out.push(',');
                push_csv_number(out, samples[i].magnitude);
                out.push(',');
                push_csv_number(out, samples[i].phase_deg);
            }
            out.push('\n');
        }
        return;
    }

    let mut axes: Vec<f64> = traces
        .iter()
        .flat_map(|(_, samples)| samples.iter().map(|s| normalize_zero(s.hz)))
        .collect();
    axes.sort_by(f64::total_cmp);
    axes.dedup_by(|a, b| a.to_bits() == b.to_bits());

    let sorted_traces: Vec<Vec<AcSample>> = traces
        .iter()
        .map(|(_, samples)| {
            let mut copy = samples.to_vec();
            copy.sort_by(|a, b| normalize_zero(a.hz).total_cmp(&normalize_zero(b.hz)));
            copy
        })
        .collect();

    let mut cursors = vec![0usize; sorted_traces.len()];
    for hz in axes {
        push_csv_number(out, hz);
        let hz_bits = hz.to_bits();
        for (idx, samples) in sorted_traces.iter().enumerate() {
            while cursors[idx] < samples.len()
                && normalize_zero(samples[cursors[idx]].hz).total_cmp(&hz)
                    == std::cmp::Ordering::Less
            {
                cursors[idx] += 1;
            }
            if cursors[idx] < samples.len()
                && normalize_zero(samples[cursors[idx]].hz).to_bits() == hz_bits
            {
                out.push(',');
                push_csv_number(out, samples[cursors[idx]].magnitude);
                out.push(',');
                push_csv_number(out, samples[cursors[idx]].phase_deg);
                cursors[idx] += 1;
            } else {
                out.push_str(",,");
            }
        }
        out.push('\n');
    }
}

fn grids_match_real(traces: &[(&str, &[Sample])]) -> bool {
    let Some((_, first)) = traces.first() else {
        return true;
    };
    if first.windows(2).any(|w| {
        normalize_zero(w[0].t).total_cmp(&normalize_zero(w[1].t)) != std::cmp::Ordering::Less
    }) {
        return false;
    }
    traces[1..].iter().all(|(_, s)| {
        s.len() == first.len()
            && s.iter()
                .zip(first.iter())
                .all(|(a, b)| normalize_zero(a.t).to_bits() == normalize_zero(b.t).to_bits())
    })
}

fn grids_match_ac(traces: &[(&str, &[AcSample])]) -> bool {
    let Some((_, first)) = traces.first() else {
        return true;
    };
    if first.windows(2).any(|w| {
        normalize_zero(w[0].hz).total_cmp(&normalize_zero(w[1].hz)) != std::cmp::Ordering::Less
    }) {
        return false;
    }
    traces[1..].iter().all(|(_, s)| {
        s.len() == first.len()
            && s.iter()
                .zip(first.iter())
                .all(|(a, b)| normalize_zero(a.hz).to_bits() == normalize_zero(b.hz).to_bits())
    })
}

fn normalize_zero(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

fn push_csv_number(out: &mut String, v: f64) {
    let v = normalize_zero(v);
    if let Some(formatted) = format_spice_number(v) {
        out.push_str(&formatted);
    } else if v.is_nan() {
        out.push_str("NaN");
    } else if v.is_sign_positive() {
        out.push_str("Inf");
    } else {
        out.push_str("-Inf");
    }
}

fn push_csv_cell(out: &mut String, text: &str) {
    if text.contains([',', '"', '\n', '\r']) {
        out.push('"');
        for ch in text.chars() {
            if ch == '"' {
                out.push_str("\"\"");
            } else {
                out.push(ch);
            }
        }
        out.push('"');
    } else {
        out.push_str(text);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DiagnosticEntry {
    severity: ErcSeverity,
    code: String,
    message: String,
    hint: Option<String>,
    parts: Vec<PartId>,
}

enum ResultPayload {
    Replace {
        plot: Option<Rc<PlotModel>>,
        measurements: Vec<MeasurementRow>,
        csv_cache: Option<String>,
    },
    Clear,
    KeepStale,
}

/// Prepared state delta from [`SimController`] to [`ResultsPanel`].
pub struct ResultsSyncPatch {
    next_lineage: Option<DocLineage>,
    next_erc: Option<(u64, Option<Vec<ErcDiagnostic>>)>,
    next_failure: Option<Option<SimFailure>>,
    next_stale: Option<bool>,
    next_result: Option<(u64, ResultPayload)>,
}

/// Bottom-dock Results view (`S3.5`; `SD4`, `SD13`, `UK11`, `UB3`).
pub struct ResultsPanel {
    active_tab: ResultsTab,
    plot: Option<Rc<PlotModel>>,
    measurements: Vec<MeasurementRow>,
    csv_cache: Option<String>,
    hidden_traces: Rc<BTreeSet<String>>,
    diagnostics: Vec<ErcDiagnostic>,
    failure: Option<SimFailure>,
    stale: bool,
    export_status: Option<String>,
    /// Tracks click cycling per diagnostic row when multiple parts are attributed.
    row_cursors: BTreeMap<usize, usize>,
    synced_erc_version: Option<u64>,
    synced_result_version: Option<u64>,
    synced_phase_failed: Option<SimFailure>,
    synced_stale: Option<bool>,
    live_lineage: Option<DocLineage>,
    theme_observer: ThemeObserver,
    renders: u64,
}

impl Default for ResultsPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl ResultsPanel {
    pub fn new() -> Self {
        Self {
            active_tab: ResultsTab::Plot,
            plot: None,
            measurements: Vec::new(),
            csv_cache: None,
            hidden_traces: Rc::new(BTreeSet::new()),
            diagnostics: Vec::new(),
            failure: None,
            stale: false,
            export_status: None,
            row_cursors: BTreeMap::new(),
            synced_erc_version: None,
            synced_result_version: None,
            synced_phase_failed: None,
            synced_stale: None,
            live_lineage: None,
            theme_observer: ThemeObserver::default(),
            renders: 0,
        }
    }

    pub fn active_tab(&self) -> ResultsTab {
        self.active_tab
    }

    pub fn plot_model(&self) -> Option<&PlotModel> {
        self.plot.as_deref()
    }

    pub fn measurements(&self) -> &[MeasurementRow] {
        &self.measurements
    }

    pub fn diagnostics(&self) -> &[ErcDiagnostic] {
        &self.diagnostics
    }

    pub fn failure(&self) -> Option<&SimFailure> {
        self.failure.as_ref()
    }

    pub fn is_stale(&self) -> bool {
        self.stale
    }

    pub fn export_status(&self) -> Option<&str> {
        self.export_status.as_deref()
    }

    pub fn render_count(&self) -> u64 {
        self.renders
    }

    pub fn is_trace_visible(&self, name: &str) -> bool {
        !self.hidden_traces.contains(name)
    }

    /// Switches the active tab without touching `SheetView` (`UB3`).
    pub fn set_tab(&mut self, tab: ResultsTab, cx: &mut Context<Self>) {
        if self.active_tab != tab {
            self.active_tab = tab;
            cx.notify();
        }
    }

    /// Toggles visibility of trace `name` in the waveform plot.
    pub fn toggle_trace(&mut self, name: &str, cx: &mut Context<Self>) {
        let hidden = Rc::make_mut(&mut self.hidden_traces);
        if !hidden.remove(name) {
            hidden.insert(name.to_owned());
        }
        cx.notify();
    }

    /// Replaces the displayed simulation result and builds deterministic plot, measurement,
    /// and CSV models.
    pub fn set_result(&mut self, result: Option<&SimResult>, stale: bool, cx: &mut Context<Self>) {
        match result {
            Some(res) => {
                self.plot = PlotModel::from_result(res).map(Rc::new);
                self.measurements = compute_measurements(res);
                let csv = export_csv(res);
                self.csv_cache = (!csv.is_empty()).then_some(csv);
                Rc::make_mut(&mut self.hidden_traces).clear();
                self.failure = None;
                self.stale = stale;
                self.export_status = None;
            }
            None => {
                self.plot = None;
                self.measurements.clear();
                self.csv_cache = None;
                Rc::make_mut(&mut self.hidden_traces).clear();
                self.stale = stale;
                self.export_status = None;
            }
        }
        cx.notify();
    }

    /// Sets or clears the structured run failure (`SD13`).
    pub fn set_failure(&mut self, failure: Option<&SimFailure>, cx: &mut Context<Self>) {
        let next = failure.cloned();
        if self.failure != next {
            self.failure = next;
            self.row_cursors.clear();
            cx.notify();
        }
    }

    /// Replaces the displayed ERC diagnostic rows (`SD8`).
    pub fn set_diagnostics(&mut self, diagnostics: &[ErcDiagnostic], cx: &mut Context<Self>) {
        if self.diagnostics != diagnostics {
            self.diagnostics = diagnostics.to_vec();
            self.row_cursors.clear();
            cx.notify();
        }
    }

    /// Updates the stale flag without discarding plotted results (`SD11`, `SQ7`).
    pub fn set_stale(&mut self, stale: bool, cx: &mut Context<Self>) {
        if self.stale != stale {
            self.stale = stale;
            cx.notify();
        }
    }

    /// Returns the deterministic CSV text for the currently loaded simulation results, if any.
    pub fn export_csv(&self) -> Option<String> {
        self.csv_cache.clone()
    }

    /// Emits [`ResultsPanelEvent::ExportCsv`] with the deterministic CSV payload, if loaded.
    pub fn trigger_export_csv(&mut self, cx: &mut Context<Self>) {
        if let Some(csv) = self.csv_cache.clone() {
            self.export_status = Some("CSV exported".to_owned());
            cx.emit(ResultsPanelEvent::ExportCsv(csv));
            cx.notify();
        }
    }

    /// Prompts for a destination file path (`UG4`), writes the CSV payload off the UI thread
    /// (`D8`), and emits [`ResultsPanelEvent::ExportCsv`] on a successful write.
    pub fn export_csv_with_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(csv) = self.csv_cache.clone() else {
            return;
        };
        let dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let rx = cx.prompt_for_new_path(&dir, Some("results.csv"));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(chosen))) = rx.await else {
                return;
            };
            let target = if chosen
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("csv"))
            {
                chosen
            } else {
                let mut os = chosen.into_os_string();
                os.push(".csv");
                PathBuf::from(os)
            };
            let write_path = target.clone();
            let csv_for_event = csv.clone();
            let write_res = cx
                .background_executor()
                .spawn(async move { std::fs::write(&write_path, csv.as_bytes()) })
                .await;
            let _ = this.update(cx, |panel, cx| {
                let name = target
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("results.csv");
                match write_res {
                    Ok(()) => {
                        panel.export_status = Some(format!("Exported {name}"));
                        cx.emit(ResultsPanelEvent::ExportCsv(csv_for_event));
                    }
                    Err(err) => {
                        panel.export_status = Some(format!("Export failed: {err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Prepares a controller-sync update using immutable borrows of both `self` and
    /// `controller`, returning `None` when nothing changed (such as 100 ms `sim_time_s` ticks).
    pub fn prepare_sync_from_controller(
        &self,
        controller: &SimController,
        live_pair: Option<(DocLineage, u64)>,
    ) -> Option<ResultsSyncPatch> {
        let next_lineage = live_pair.map(|(lineage, _)| lineage);
        let switched_doc = self.live_lineage != next_lineage;

        let erc_ver = controller.erc_version();
        let next_erc = (self.synced_erc_version != Some(erc_ver)).then(|| {
            (
                erc_ver,
                if self.diagnostics != controller.erc() {
                    Some(controller.erc().to_vec())
                } else {
                    None
                },
            )
        });

        let failure = match controller.phase() {
            SimPhase::Failed(err) => Some(err.clone()),
            _ => None,
        };
        let next_failure = (self.synced_phase_failed != failure).then_some(failure);

        let stale = match live_pair {
            Some(pair) => {
                controller.results_stale(pair) || matches!(controller.phase(), SimPhase::Stale)
            }
            None => matches!(controller.phase(), SimPhase::Stale),
        };
        let next_stale = (self.synced_stale != Some(stale)).then_some(stale);

        let result_ver = controller.result_version();
        let next_result = (self.synced_result_version != Some(result_ver)).then(|| {
            if let Some(res) = controller.last_result() {
                let plot = PlotModel::from_result(res).map(Rc::new);
                let measurements = compute_measurements(res);
                let csv = export_csv(res);
                let csv_cache = (!csv.is_empty()).then_some(csv);
                (
                    result_ver,
                    ResultPayload::Replace {
                        plot,
                        measurements,
                        csv_cache,
                    },
                )
            } else if switched_doc || !matches!(controller.phase(), SimPhase::Stale) {
                (result_ver, ResultPayload::Clear)
            } else {
                (result_ver, ResultPayload::KeepStale)
            }
        });

        if next_erc.is_none()
            && next_failure.is_none()
            && next_stale.is_none()
            && next_result.is_none()
            && !switched_doc
        {
            return None;
        }

        Some(ResultsSyncPatch {
            next_lineage,
            next_erc,
            next_failure,
            next_stale,
            next_result,
        })
    }

    /// Applies a patch previously produced by [`Self::prepare_sync_from_controller`].
    pub fn apply_sync_patch(&mut self, patch: ResultsSyncPatch, cx: &mut Context<Self>) {
        let mut changed = false;
        self.live_lineage = patch.next_lineage;

        if let Some((erc_ver, diags)) = patch.next_erc {
            self.synced_erc_version = Some(erc_ver);
            if let Some(diags) = diags {
                self.diagnostics = diags;
                self.row_cursors.clear();
                changed = true;
            }
        }

        if let Some(failure) = patch.next_failure {
            self.synced_phase_failed = failure.clone();
            self.failure = failure;
            self.row_cursors.clear();
            changed = true;
        }

        if let Some((result_ver, payload)) = patch.next_result {
            self.synced_result_version = Some(result_ver);
            match payload {
                ResultPayload::Replace {
                    plot,
                    measurements,
                    csv_cache,
                } => {
                    self.plot = plot;
                    self.measurements = measurements;
                    self.csv_cache = csv_cache;
                    Rc::make_mut(&mut self.hidden_traces).clear();
                    self.export_status = None;
                    changed = true;
                }
                ResultPayload::Clear => {
                    if self.plot.is_some()
                        || !self.measurements.is_empty()
                        || self.csv_cache.is_some()
                    {
                        self.plot = None;
                        self.measurements.clear();
                        self.csv_cache = None;
                        Rc::make_mut(&mut self.hidden_traces).clear();
                        self.export_status = None;
                        changed = true;
                    }
                }
                ResultPayload::KeepStale => {}
            }
        }

        if let Some(stale) = patch.next_stale {
            self.synced_stale = Some(stale);
            if self.stale != stale {
                self.stale = stale;
                changed = true;
            }
        }

        if changed {
            cx.notify();
        }
    }

    fn diagnostic_entries(&self) -> Vec<DiagnosticEntry> {
        let mut entries = Vec::new();
        if let Some(failure) = &self.failure {
            let parts = match failure {
                SimFailure::Engine(
                    SimError::SingularMatrix { nodes } | SimError::NoConvergence { nodes, .. },
                ) => {
                    let mut all = Vec::new();
                    for node in nodes {
                        all.extend(node.parts.iter().copied());
                    }
                    all
                }
                _ => Vec::new(),
            };
            entries.push(DiagnosticEntry {
                severity: ErcSeverity::Error,
                code: "SIM".to_owned(),
                message: failure.to_string(),
                hint: None,
                parts,
            });
        }
        for diag in &self.diagnostics {
            entries.push(DiagnosticEntry {
                severity: diag.severity,
                code: diag.code.as_str().to_owned(),
                message: diag.message.clone(),
                hint: diag.hint.clone(),
                parts: diag.parts.clone(),
            });
        }
        entries
    }

    /// Simulates or handles a click on diagnostic row `row_index`, emitting
    /// [`ResultsPanelEvent::JumpTo`] when the row attributes one or more parts.
    pub fn click_diagnostic_row(&mut self, row_index: usize, cx: &mut Context<Self>) {
        let entries = self.diagnostic_entries();
        let Some(entry) = entries.get(row_index) else {
            return;
        };
        if entry.parts.is_empty() {
            return;
        }
        let cursor = self.row_cursors.entry(row_index).or_insert(0);
        let part = entry.parts[*cursor % entry.parts.len()];
        *cursor = (*cursor + 1) % entry.parts.len();
        cx.emit(ResultsPanelEvent::JumpTo(part));
    }
}

impl Render for ResultsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        let diag_count = self.diagnostics.len() + usize::from(self.failure.is_some());
        let has_csv = self.csv_cache.is_some();

        div()
            .id("results-panel-root")
            .debug_selector(|| "results-panel-root".to_owned())
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::color(active.bg_panel))
            .child(self.render_header(active, diag_count, has_csv, cx))
            .child(div().flex_1().min_h_0().w_full().overflow_hidden().child(
                match self.active_tab {
                    ResultsTab::Plot => self.render_plot_tab(active, cx).into_any_element(),
                    ResultsTab::OperatingPoint => {
                        self.render_measurements_tab(active).into_any_element()
                    }
                    ResultsTab::Diagnostics => {
                        self.render_diagnostics_tab(active, cx).into_any_element()
                    }
                },
            ))
    }
}

impl ResultsPanel {
    fn render_header(
        &self,
        active: &'static Theme,
        diag_count: usize,
        has_csv: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .h(px(34.0))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .px(px(12.0))
            .border_b_1()
            .border_color(theme::color(active.rule))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .font_family(crate::fonts::HEADER)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(12.5))
                            .text_color(theme::color(active.text_primary))
                            .child("Results"),
                    )
                    .child(
                        div()
                            .id("results-tab-list")
                            .role(Role::TabList)
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .children(ResultsTab::ALL.into_iter().map(|tab| {
                                let selected = self.active_tab == tab;
                                let label: SharedString = match tab {
                                    ResultsTab::Diagnostics if diag_count > 0 => {
                                        format!("{} ({diag_count})", tab.label()).into()
                                    }
                                    _ => tab.label().into(),
                                };
                                tab_button(
                                    tab.id(),
                                    label,
                                    selected,
                                    active,
                                    cx.listener(move |this, _, _, cx| {
                                        this.set_tab(tab, cx);
                                    }),
                                )
                            })),
                    )
                    .when(self.stale && self.plot.is_some(), |row| {
                        row.child(
                            div()
                                .id("results-stale-badge")
                                .debug_selector(|| "results-stale-badge".to_owned())
                                .px(px(8.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(theme::color(active.bg_inset))
                                .border_1()
                                .border_color(theme::color(active.mark_conflict))
                                .font_family("Inter")
                                .text_size(px(11.0))
                                .text_color(theme::color(active.text_primary))
                                .child("Stale — schematic changed"),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when_some(self.export_status.as_ref(), |row, status| {
                        row.child(
                            div()
                                .font_family("Inter")
                                .text_size(px(11.0))
                                .text_color(theme::color(active.text_secondary))
                                .child(status.clone()),
                        )
                    })
                    .child(action_button(
                        "results-export-csv",
                        "Export CSV",
                        !has_csv,
                        active,
                        cx.listener(|this, _, window, cx| {
                            this.export_csv_with_prompt(window, cx);
                        }),
                    )),
            )
    }

    fn render_plot_tab(&self, active: &'static Theme, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(failure) = &self.failure
            && self.plot.is_none()
        {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .justify_center()
                .p(px(12.0))
                .gap(px(4.0))
                .child(
                    div()
                        .font_family("Inter")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(12.0))
                        .text_color(theme::color(active.text_primary))
                        .child("Simulation failed"),
                )
                .child(
                    div()
                        .font_family("Source Code Pro")
                        .text_size(px(11.0))
                        .text_color(theme::color(active.text_secondary))
                        .child(failure.to_string()),
                )
                .into_any_element();
        }

        let Some(model) = self.plot.clone() else {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .font_family("Inter")
                .text_size(px(12.0))
                .text_color(theme::color(active.text_secondary))
                .child("Run a simulation to view waveforms and measurements")
                .into_any_element();
        };

        let trace_names: Vec<String> = model.trace_names().into_iter().map(str::to_owned).collect();
        let hidden = self.hidden_traces.clone();
        let x_labels = axis_x_labels(&model);
        let y_labels = axis_y_labels(&model);

        div()
            .size_full()
            .flex()
            .flex_col()
            .p(px(8.0))
            .gap(px(6.0))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .children(trace_names.into_iter().enumerate().map(|(idx, name)| {
                        let visible = !hidden.contains(&name);
                        let swatch = trace_color(active, idx);
                        let toggle_name = name.clone();
                        let id: SharedString = format!("results-legend-{idx}").into();
                        no_pointer_focus(div().id(id))
                            .role(Role::Button)
                            .aria_label(SharedString::from(name.clone()))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(theme::color(if visible {
                                active.bg_raised
                            } else {
                                active.bg_inset
                            }))
                            .border_1()
                            .border_color(theme::color(active.rule))
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, _, _| {})
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.toggle_trace(&toggle_name, cx);
                                }),
                            )
                            .child(div().w(px(8.0)).h(px(8.0)).rounded_full().bg(theme::color(
                                if visible {
                                    swatch
                                } else {
                                    active.text_secondary
                                },
                            )))
                            .child(
                                div()
                                    .font_family("Source Code Pro")
                                    .text_size(px(10.5))
                                    // UQ1/UD20: Gray `text/secondary` on `bg/inset` is 4.43:1 (< 4.5:1); use `text/primary`.
                                    .text_color(theme::color(active.text_primary))
                                    .child(name),
                            )
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_row()
                    .gap(px(6.0))
                    .child(
                        div()
                            .w(px(68.0))
                            .h_full()
                            .flex()
                            .flex_col()
                            .justify_between()
                            .items_end()
                            .font_family("Source Code Pro")
                            .text_size(px(10.0))
                            .text_color(theme::color(active.text_secondary))
                            .child(y_labels.0)
                            .child(y_labels.1),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .id("results-plot-canvas")
                                    .debug_selector(|| "results-plot-canvas".to_owned())
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .rounded(px(6.0))
                                    .bg(theme::color(active.instrument_screen))
                                    .border_1()
                                    .border_color(theme::color(active.rule))
                                    .overflow_hidden()
                                    .child(
                                        canvas(
                                            |_, _, _| {},
                                            move |bounds, (), window, _| {
                                                paint_plot(bounds, &model, &hidden, active, window);
                                            },
                                        )
                                        .size_full(),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .w_full()
                                    .flex()
                                    .justify_between()
                                    .font_family("Source Code Pro")
                                    .text_size(px(10.0))
                                    .text_color(theme::color(active.text_secondary))
                                    .child(x_labels.0)
                                    .child(x_labels.1),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_measurements_tab(&self, active: &'static Theme) -> impl IntoElement {
        if self.measurements.is_empty() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .font_family("Inter")
                .text_size(px(12.0))
                .text_color(theme::color(active.text_secondary))
                .child("No operating-point or measurement data yet")
                .into_any_element();
        }

        let first_kind = &self.measurements[0].kind;
        let headers: Vec<&'static str> = match first_kind {
            MeasurementKind::OperatingPoint { .. } => vec!["Signal", "Value"],
            MeasurementKind::Transient { .. } => {
                vec!["Signal", "Vpp", "Vrms", "Vavg", "Freq", "Duty", "Rise"]
            }
            MeasurementKind::Ac { .. } => {
                vec!["Signal", "DC Gain", "Peak", "-3 dB BW", "Phase Margin"]
            }
            MeasurementKind::Dc { .. } => vec!["Signal", "Min", "Max", "Span"],
        };

        div()
            .id("results-measurements-table")
            .debug_selector(|| "results-measurements-table".to_owned())
            .size_full()
            .flex()
            .flex_col()
            .p(px(8.0))
            .gap(px(4.0))
            .overflow_y_scroll()
            .child(table_row(
                "results-measure-header",
                headers.into_iter().map(str::to_owned).collect(),
                true,
                active,
            ))
            .children(self.measurements.iter().enumerate().map(|(idx, row)| {
                let cells = format_measurement_cells(row);
                table_row(
                    SharedString::from(format!("results-measure-row-{idx}")),
                    cells,
                    false,
                    active,
                )
            }))
            .into_any_element()
    }

    fn render_diagnostics_tab(
        &self,
        active: &'static Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let entries = self.diagnostic_entries();
        if entries.is_empty() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .font_family("Inter")
                .text_size(px(12.0))
                .text_color(theme::color(active.text_secondary))
                .child("ERC clear — zero errors or warnings")
                .into_any_element();
        }

        div()
            .id("results-diagnostics-list")
            .debug_selector(|| "results-diagnostics-list".to_owned())
            .size_full()
            .flex()
            .flex_col()
            .p(px(8.0))
            .gap(px(4.0))
            .overflow_y_scroll()
            .children(entries.into_iter().enumerate().map(|(idx, entry)| {
                let dot_color = match entry.severity {
                    ErcSeverity::Error => active.mark_conflict,
                    ErcSeverity::Warning => active.probe_a,
                    ErcSeverity::Info => active.text_secondary,
                };
                let clickable = !entry.parts.is_empty();
                let summary: SharedString = if let Some(hint) = &entry.hint {
                    format!("{} · {hint}", entry.message).into()
                } else {
                    entry.message.clone().into()
                };
                let target_note: SharedString = if entry.parts.is_empty() {
                    SharedString::default()
                } else if entry.parts.len() == 1 {
                    format!("part:{}", entry.parts[0].0).into()
                } else {
                    format!("{} parts", entry.parts.len()).into()
                };
                let row_id: SharedString = format!("results-diag-row-{idx}").into();
                let selector_id = row_id.clone();

                no_pointer_focus(div().id(row_id))
                    .debug_selector(move || selector_id.to_string())
                    .role(Role::Button)
                    .aria_label(SharedString::from(format!(
                        "{} {}",
                        entry.code, entry.message
                    )))
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(5.0))
                    .bg(theme::color(active.bg_inset))
                    .border_1()
                    .border_color(theme::color(active.rule))
                    .when(clickable, |row| row.cursor_pointer())
                    .on_mouse_down(MouseButton::Left, |_, _, _| {})
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.click_diagnostic_row(idx, cx);
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .w(px(8.0))
                                    .h(px(8.0))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(theme::color(dot_color)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .font_family("Source Code Pro")
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(11.0))
                                    .text_color(theme::color(active.text_primary))
                                    .child(entry.code),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family("Inter")
                                    .text_size(px(11.5))
                                    .text_color(theme::color(active.text_primary))
                                    .child(summary),
                            ),
                    )
                    .when(!target_note.is_empty(), |row| {
                        row.child(
                            div()
                                .flex_none()
                                .font_family("Source Code Pro")
                                .text_size(px(10.5))
                                // UQ1/UD20: Gray `text/secondary` on `bg/inset` is 4.43:1 (< 4.5:1); use `text/primary`.
                                .text_color(theme::color(active.text_primary))
                                .child(target_note),
                        )
                    })
            }))
            .into_any_element()
    }
}

fn tab_button(
    id: &'static str,
    label: SharedString,
    selected: bool,
    active: &'static Theme,
    on_click: impl Fn(&gpui::MouseUpEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    no_pointer_focus(div().id(id))
        .debug_selector(move || id.to_owned())
        .role(Role::Tab)
        .aria_label(label.clone())
        .px(px(8.0))
        .py(px(4.0))
        .rounded(px(6.0))
        .bg(theme::color(if selected {
            active.bg_raised
        } else {
            active.bg_inset
        }))
        .border_1()
        .border_color(theme::color(active.rule))
        .cursor_pointer()
        .font_family("Inter")
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_size(px(11.5))
        .text_color(theme::color(active.text_primary))
        .on_mouse_down(MouseButton::Left, |_, _, _| {})
        .on_mouse_up(MouseButton::Left, on_click)
        .child(label)
}

fn action_button(
    id: &'static str,
    label: &'static str,
    disabled: bool,
    active: &'static Theme,
    on_click: impl Fn(&gpui::MouseUpEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let base = no_pointer_focus(div().id(id))
        .debug_selector(move || id.to_owned())
        .role(Role::Button)
        .aria_label(SharedString::from(label))
        .px(px(10.0))
        .py(px(4.0))
        .rounded(px(6.0))
        .bg(theme::color(if disabled {
            active.bg_inset
        } else {
            active.bg_raised
        }))
        .border_1()
        .border_color(theme::color(active.rule))
        .font_family("Inter")
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(11.5))
        // UQ1/UD20: Gray `text/secondary` on `bg/inset` (disabled background) is 4.43:1 (< 4.5:1); use `text/primary`.
        .text_color(theme::color(active.text_primary))
        .child(label);
    if disabled {
        base
    } else {
        base.cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, _| {})
            .on_mouse_up(MouseButton::Left, on_click)
    }
}

fn table_row(
    id: impl Into<gpui::ElementId>,
    cells: Vec<String>,
    header: bool,
    active: &'static Theme,
) -> impl IntoElement {
    div()
        .id(id)
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(8.0))
        .py(px(4.0))
        .rounded(px(4.0))
        .bg(theme::color(if header {
            active.bg_raised
        } else {
            active.bg_inset
        }))
        .children(cells.into_iter().enumerate().map(|(col, cell)| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(if header || col == 0 {
                    "Inter"
                } else {
                    "Source Code Pro"
                })
                .font_weight(if header {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_size(px(if header { 11.0 } else { 11.5 }))
                .text_color(theme::color(if header {
                    active.text_secondary
                } else {
                    active.text_primary
                }))
                .child(cell)
        }))
}

fn trace_color(theme: &'static Theme, index: usize) -> Rgba {
    let palette = [
        theme.probe_a,
        theme.probe_b,
        theme.accent_mint,
        theme.mark_conflict,
        theme.stage_hover,
        theme.stage_tag_text,
    ];
    palette[index % palette.len()]
}

fn graticule_color(theme: &'static Theme) -> Hsla {
    let mut c = theme.stage_tag_text;
    c.a = (c.a * 0.14).clamp(0.0, 1.0);
    theme::color(c)
}

fn paint_plot(
    bounds: Bounds<Pixels>,
    model: &PlotModel,
    hidden: &BTreeSet<String>,
    active: &'static Theme,
    window: &mut Window,
) {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w < 16.0 || h < 16.0 {
        return;
    }
    let pad = 6.0_f32;
    let inner = Bounds {
        origin: point(bounds.origin.x + px(pad), bounds.origin.y + px(pad)),
        size: gpui::size(px((w - 2.0 * pad).max(4.0)), px((h - 2.0 * pad).max(4.0))),
    };

    match model.kind {
        PlotKind::Transient | PlotKind::Dc => {
            paint_grid(inner, PLOT_GRID_X, PLOT_GRID_Y, active, window);
            for (idx, series) in model.real_series.iter().enumerate() {
                if hidden.contains(&series.name) {
                    continue;
                }
                paint_real_series(
                    inner,
                    &series.samples,
                    model.x_bounds,
                    model.y_bounds,
                    theme::color(trace_color(active, idx)),
                    window,
                );
            }
        }
        PlotKind::Ac => {
            let iw = f32::from(inner.size.width);
            let ih = f32::from(inner.size.height);
            let split_gap = 6.0_f32;
            let half_h = ((ih - split_gap) * 0.5).max(4.0);
            let mag_rect = Bounds {
                origin: inner.origin,
                size: gpui::size(px(iw), px(half_h)),
            };
            let phase_rect = Bounds {
                origin: point(inner.origin.x, inner.origin.y + px(half_h + split_gap)),
                size: gpui::size(px(iw), px(half_h)),
            };
            paint_grid(mag_rect, PLOT_GRID_X, 2, active, window);
            paint_grid(phase_rect, PLOT_GRID_X, 2, active, window);

            for (idx, series) in model.ac_series.iter().enumerate() {
                if hidden.contains(&series.name) {
                    continue;
                }
                let color = theme::color(trace_color(active, idx));
                let mag_samples: Vec<Sample> = series
                    .samples
                    .iter()
                    .filter_map(|s| {
                        let x = (s.hz > 0.0 && s.hz.is_finite()).then(|| s.hz.log10())?;
                        let y = mag_to_db(s.magnitude)?;
                        Some(Sample { t: x, y })
                    })
                    .collect();
                paint_real_series(
                    mag_rect,
                    &mag_samples,
                    model.x_bounds,
                    model.y_bounds,
                    color,
                    window,
                );
                let phase_samples: Vec<Sample> = series
                    .samples
                    .iter()
                    .filter_map(|s| {
                        let x = (s.hz > 0.0 && s.hz.is_finite()).then(|| s.hz.log10())?;
                        s.phase_deg.is_finite().then_some(Sample {
                            t: x,
                            y: s.phase_deg,
                        })
                    })
                    .collect();
                paint_real_series(
                    phase_rect,
                    &phase_samples,
                    model.x_bounds,
                    model.phase_bounds,
                    color,
                    window,
                );
            }
        }
        PlotKind::OperatingPoint => {
            paint_grid(inner, PLOT_GRID_X, PLOT_GRID_Y, active, window);
            let visible_levels: Vec<(usize, &OpLevel)> = model
                .op_levels
                .iter()
                .enumerate()
                .filter(|(_, level)| !hidden.contains(&level.name) && level.value.is_finite())
                .collect();
            if visible_levels.is_empty() {
                return;
            }
            let iw = f32::from(inner.size.width);
            let ih = f32::from(inner.size.height);
            let x0 = f32::from(inner.origin.x);
            let y0 = f32::from(inner.origin.y);
            let (y_min, y_max) = model.y_bounds;
            let span_y = (y_max - y_min).max(1e-12);
            let zero_y = y0 + ih * (1.0 - ((0.0 - y_min) / span_y).clamp(0.0, 1.0) as f32);

            let slot_w = iw / (visible_levels.len() as f32).max(1.0);
            for (slot, (orig_idx, level)) in visible_levels.into_iter().enumerate() {
                let cx_pos = x0 + slot_w * (slot as f32 + 0.5);
                let val_y =
                    y0 + ih * (1.0 - ((level.value - y_min) / span_y).clamp(0.0, 1.0) as f32);
                let mut bar = PathBuilder::stroke(px((slot_w * 0.45).clamp(4.0, 24.0)));
                bar.move_to(point(px(cx_pos), px(zero_y)));
                bar.line_to(point(px(cx_pos), px(val_y)));
                if let Ok(path) = bar.build() {
                    window.paint_path(path, theme::color(trace_color(active, orig_idx)));
                }
            }
        }
    }
}

fn paint_grid(
    bounds: Bounds<Pixels>,
    cols: usize,
    rows: usize,
    active: &'static Theme,
    window: &mut Window,
) {
    let x0 = f32::from(bounds.origin.x);
    let y0 = f32::from(bounds.origin.y);
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    let mut p = PathBuilder::stroke(px(1.0));
    for c in 1..cols {
        let x = x0 + w * (c as f32 / cols as f32);
        p.move_to(point(px(x), px(y0)));
        p.line_to(point(px(x), px(y0 + h)));
    }
    for r in 1..rows {
        let y = y0 + h * (r as f32 / rows as f32);
        p.move_to(point(px(x0), px(y)));
        p.line_to(point(px(x0 + w), px(y)));
    }
    if let Ok(path) = p.build() {
        window.paint_path(path, graticule_color(active));
    }
}

fn paint_real_series(
    bounds: Bounds<Pixels>,
    samples: &[Sample],
    x_bounds: (f64, f64),
    y_bounds: (f64, f64),
    color: Hsla,
    window: &mut Window,
) {
    if samples.is_empty() {
        return;
    }
    let x0 = f32::from(bounds.origin.x);
    let y0 = f32::from(bounds.origin.y);
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    let span_x = (x_bounds.1 - x_bounds.0).max(1e-30);
    let span_y = (y_bounds.1 - y_bounds.0).max(1e-30);

    let buckets = (w.ceil() as usize).clamp(16, MAX_PLOT_BUCKETS);
    let downsampled = downsample_real(samples, buckets);

    let mut p = PathBuilder::stroke(px(1.6));
    let mut started = false;
    for sample in downsampled {
        if !sample.t.is_finite() || !sample.y.is_finite() {
            continue;
        }
        let nx = ((sample.t - x_bounds.0) / span_x).clamp(0.0, 1.0) as f32;
        let ny = ((sample.y - y_bounds.0) / span_y).clamp(0.0, 1.0) as f32;
        let pt = point(px(x0 + nx * w), px(y0 + (1.0 - ny) * h));
        if !started {
            p.move_to(pt);
            started = true;
        } else {
            p.line_to(pt);
        }
    }
    if started && let Ok(path) = p.build() {
        window.paint_path(path, color);
    }
}

/// Deterministic min/max bucket downsampling so large traces keep their envelope at bounded cost.
fn downsample_real(samples: &[Sample], max_buckets: usize) -> Vec<Sample> {
    if samples.len() <= max_buckets.saturating_mul(2) || max_buckets == 0 {
        return samples.to_vec();
    }
    let mut out = Vec::with_capacity(max_buckets * 2);
    let len = samples.len();
    for bucket in 0..max_buckets {
        let start = bucket * len / max_buckets;
        let end = ((bucket + 1) * len / max_buckets).max(start + 1).min(len);
        let slice = &samples[start..end];
        let mut min_idx = 0usize;
        let mut max_idx = 0usize;
        for (i, s) in slice.iter().enumerate().skip(1) {
            if s.y < slice[min_idx].y {
                min_idx = i;
            }
            if s.y > slice[max_idx].y {
                max_idx = i;
            }
        }
        if min_idx <= max_idx {
            out.push(slice[min_idx]);
            if max_idx != min_idx {
                out.push(slice[max_idx]);
            }
        } else {
            out.push(slice[max_idx]);
            out.push(slice[min_idx]);
        }
    }
    out
}

fn real_bounds(series: &[RealSeries]) -> ((f64, f64), (f64, f64)) {
    let mut x_min = f64::INFINITY;
    let mut x_max = f64::NEG_INFINITY;
    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    for s in series {
        for pt in &s.samples {
            if pt.t.is_finite() {
                x_min = x_min.min(pt.t);
                x_max = x_max.max(pt.t);
            }
            if pt.y.is_finite() {
                y_min = y_min.min(pt.y);
                y_max = y_max.max(pt.y);
            }
        }
    }
    (pad_range(x_min, x_max), pad_range(y_min, y_max))
}

fn ac_bounds(series: &[AcSeries]) -> ((f64, f64), (f64, f64), (f64, f64)) {
    let mut x_min = f64::INFINITY;
    let mut x_max = f64::NEG_INFINITY;
    let mut db_min = f64::INFINITY;
    let mut db_max = f64::NEG_INFINITY;
    let mut ph_min = f64::INFINITY;
    let mut ph_max = f64::NEG_INFINITY;
    for s in series {
        for pt in &s.samples {
            if pt.hz.is_finite() && pt.hz > 0.0 {
                let lx = pt.hz.log10();
                x_min = x_min.min(lx);
                x_max = x_max.max(lx);
            }
            if let Some(db) = mag_to_db(pt.magnitude) {
                db_min = db_min.min(db);
                db_max = db_max.max(db);
            }
            if pt.phase_deg.is_finite() {
                ph_min = ph_min.min(pt.phase_deg);
                ph_max = ph_max.max(pt.phase_deg);
            }
        }
    }
    (
        pad_range(x_min, x_max),
        pad_range(db_min, db_max),
        pad_range(ph_min, ph_max),
    )
}

fn pad_range(min: f64, max: f64) -> (f64, f64) {
    if !min.is_finite() || !max.is_finite() || min > max {
        return (0.0, 1.0);
    }
    if (max - min).abs() <= 1e-15 {
        return (min - 0.5, max + 0.5);
    }
    (min, max)
}

fn mag_to_db(mag: f64) -> Option<f64> {
    if !mag.is_finite() || mag <= 0.0 {
        return None;
    }
    let db = 20.0 * mag.log10();
    db.is_finite().then_some(db)
}

fn min_max_y(samples: &[Sample]) -> (Option<f64>, Option<f64>) {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    let mut any = false;
    for s in samples {
        if !s.t.is_finite() || !s.y.is_finite() {
            return (None, None);
        }
        lo = lo.min(s.y);
        hi = hi.max(s.y);
        any = true;
    }
    if any {
        (Some(lo), Some(hi))
    } else {
        (None, None)
    }
}

fn axis_x_labels(model: &PlotModel) -> (SharedString, SharedString) {
    match model.kind {
        PlotKind::Transient => (
            format_si(model.x_bounds.0, "s").into(),
            format_si(model.x_bounds.1, "s").into(),
        ),
        PlotKind::Dc => (
            format_si(model.x_bounds.0, "V").into(),
            format_si(model.x_bounds.1, "V").into(),
        ),
        PlotKind::Ac => (
            format_si(10_f64.powf(model.x_bounds.0), "Hz").into(),
            format_si(10_f64.powf(model.x_bounds.1), "Hz").into(),
        ),
        PlotKind::OperatingPoint => ("Signals".into(), "DC Operating Point".into()),
    }
}

fn axis_y_labels(model: &PlotModel) -> (SharedString, SharedString) {
    match model.kind {
        PlotKind::Ac => (
            format!("{:.1} dB", model.y_bounds.1).into(),
            format!("{:.0}°", model.phase_bounds.0).into(),
        ),
        _ => (
            format_si(model.y_bounds.1, "V").into(),
            format_si(model.y_bounds.0, "V").into(),
        ),
    }
}

fn format_measurement_cells(row: &MeasurementRow) -> Vec<String> {
    match &row.kind {
        MeasurementKind::OperatingPoint { value } => {
            vec![
                row.signal.clone(),
                format_opt_si(value.is_finite().then_some(*value), "V"),
            ]
        }
        MeasurementKind::Transient {
            vpp,
            vrms,
            vavg,
            freq,
            duty,
            rise_time,
            ..
        } => vec![
            row.signal.clone(),
            format_opt_si(*vpp, "V"),
            format_opt_si(*vrms, "V"),
            format_opt_si(*vavg, "V"),
            format_opt_si(*freq, "Hz"),
            duty.map_or_else(|| "—".to_owned(), |d| format!("{:.1}%", d * 100.0)),
            format_opt_si(*rise_time, "s"),
        ],
        MeasurementKind::Ac {
            dc_gain_db,
            peak_db,
            bandwidth_3db_hz,
            phase_margin_deg,
        } => vec![
            row.signal.clone(),
            dc_gain_db.map_or_else(|| "—".to_owned(), |v| format!("{v:.2} dB")),
            peak_db.map_or_else(|| "—".to_owned(), |v| format!("{v:.2} dB")),
            format_opt_si(*bandwidth_3db_hz, "Hz"),
            phase_margin_deg.map_or_else(|| "—".to_owned(), |v| format!("{v:.1}°")),
        ],
        MeasurementKind::Dc { min, max, span } => vec![
            row.signal.clone(),
            format_opt_si(*min, "V"),
            format_opt_si(*max, "V"),
            format_opt_si(*span, "V"),
        ],
    }
}

fn format_opt_si(value: Option<f64>, unit: &str) -> String {
    match value {
        Some(v) if v.is_finite() => format_si(v, unit),
        _ => "—".to_owned(),
    }
}

fn format_si(value: f64, unit: &str) -> String {
    if !value.is_finite() {
        return "—".to_owned();
    }
    let v = normalize_zero(value);
    let abs = v.abs();
    if abs == 0.0 {
        return format!("0 {unit}");
    }
    const PREFIXES: &[(f64, &str)] = &[
        (1e9, "G"),
        (1e6, "M"),
        (1e3, "k"),
        (1.0, ""),
        (1e-3, "m"),
        (1e-6, "µ"),
        (1e-9, "n"),
        (1e-12, "p"),
        (1e-15, "f"),
    ];
    for &(scale, prefix) in PREFIXES {
        if abs >= scale {
            let scaled = v / scale;
            let mut buf = String::new();
            let _ = write!(&mut buf, "{scaled:.3} {prefix}{unit}");
            return buf;
        }
    }
    format!("{v:.3e} {unit}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use omnia_circuit::Circuit;
    use omnia_doc::{Command, Doc, ItemId, Orient, Pt, Wire};
    use omnia_parts::Catalog;
    use omnia_sim::{Analysis, CircuitIr, ErcCode, ProbeSpec, SimEngine};
    use omnia_sim_risc::RiscEngine;
    use omnia_symbols::SymbolLibrary;
    use std::{
        cell::RefCell,
        f64::consts::TAU,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("omnia-s3-5-{label}-{}-{seq}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn empty_ir() -> CircuitIr {
        let doc = Doc::new();
        let symbols = SymbolLibrary::builtin();
        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[])
            .unwrap()
            .0
    }

    fn build_rc_doc() -> Doc {
        let mut doc = Doc::new();
        let catalog = Catalog::builtin();
        let mut place = |source: &str, at: Pt, des: &str, val: Option<&str>| -> PartId {
            let cmd = catalog
                .place_command_with_value(source, at, Orient::IDENTITY, des.into(), val)
                .unwrap();
            let change = doc.apply(cmd).unwrap();
            let [ItemId::Part(part)] = change.added.as_slice() else {
                panic!("one part");
            };
            *part
        };
        let v = place("omnia:vsource-ac", Pt { x: 0, y: 0 }, "V1", Some("1"));
        let r = place(
            "omnia:resistor",
            Pt {
                x: 20_320_000,
                y: -10_160_000,
            },
            "R1",
            Some("10k"),
        );
        let c = place(
            "omnia:capacitor",
            Pt {
                x: 40_640_000,
                y: 0,
            },
            "C1",
            Some("10n"),
        );
        let g = place(
            "omnia:ground",
            Pt {
                x: 20_320_000,
                y: 20_320_000,
            },
            "",
            None,
        );
        let vp = doc.pins(v).unwrap().to_vec();
        let rp = doc.pins(r).unwrap().to_vec();
        let cp = doc.pins(c).unwrap().to_vec();
        let gp = doc.pins(g).unwrap().to_vec();
        let mut wire = |pts: &[Pt]| {
            let segs: Vec<Wire> = pts
                .windows(2)
                .filter(|w| w[0] != w[1])
                .map(|w| Wire { a: w[0], b: w[1] })
                .collect();
            doc.apply(Command::AddWires(segs)).unwrap();
        };
        wire(&[
            vp[0],
            Pt {
                x: vp[0].x,
                y: rp[0].y,
            },
            rp[0],
        ]);
        wire(&[
            rp[1],
            Pt {
                x: cp[0].x,
                y: rp[1].y,
            },
            cp[0],
        ]);
        wire(&[
            cp[1],
            Pt {
                x: cp[1].x,
                y: gp[0].y,
            },
            gp[0],
        ]);
        wire(&[
            vp[1],
            Pt {
                x: vp[1].x,
                y: gp[0].y,
            },
            gp[0],
        ]);
        doc.apply(Command::AddLabel(omnia_doc::Label {
            at: vp[0],
            text: "IN".into(),
        }))
        .unwrap();
        doc.apply(Command::AddLabel(omnia_doc::Label {
            at: cp[0],
            text: "OUT".into(),
        }))
        .unwrap();
        doc
    }

    fn run_risc_rc(analysis: Analysis) -> SimResult {
        let doc = build_rc_doc();
        let symbols = SymbolLibrary::builtin();
        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let probes = vec![
            ProbeSpec::net_voltage("V(OUT)", "OUT"),
            ProbeSpec::net_voltage("V(IN)", "IN"),
        ];
        let (ir, _) = CircuitIr::lower(&doc, &bindings, &analysis, &probes).unwrap();
        let engine = RiscEngine::new();
        let handle = engine
            .start(Arc::new(ir), analysis, Vec::new(), Vec::new())
            .unwrap();
        handle.wait().unwrap()
    }

    #[test]
    fn s3_5_plot_and_measure_real_op_dc_ac_tran_results() {
        // OP
        let op_res = run_risc_rc(Analysis::Op);
        let op_plot = PlotModel::from_result(&op_res).unwrap();
        assert_eq!(op_plot.kind, PlotKind::OperatingPoint);
        assert_eq!(op_plot.trace_names(), vec!["V(IN)", "V(OUT)"]);
        let op_rows = compute_measurements(&op_res);
        assert_eq!(op_rows.len(), 2);
        assert_eq!(op_rows[0].signal, "V(IN)");

        // DC sweep on V1
        let doc = build_rc_doc();
        let v1 = doc.parts().find(|(_, p)| &*p.designator == "V1").unwrap().0;
        let dc_res = run_risc_rc(Analysis::Dc {
            source: v1,
            start: 0.0,
            stop: 5.0,
            step: 1.0,
        });
        let dc_plot = PlotModel::from_result(&dc_res).unwrap();
        assert_eq!(dc_plot.kind, PlotKind::Dc);
        assert_eq!(dc_plot.real_series.len(), 2);
        let dc_rows = compute_measurements(&dc_res);
        assert!(matches!(
            dc_rows[0].kind,
            MeasurementKind::Dc {
                min: Some(mn),
                max: Some(mx),
                span: Some(sp)
            } if (mn - 0.0).abs() < 1e-6 && (mx - 5.0).abs() < 1e-6 && (sp - 5.0).abs() < 1e-6
        ));

        // AC sweep (-3 dB at ~1591.5 Hz)
        let ac_res = run_risc_rc(Analysis::Ac {
            sweep: omnia_sim::AcSweep::Dec,
            points: 20,
            f_start_hz: 10.0,
            f_stop_hz: 100_000.0,
        });
        let ac_plot = PlotModel::from_result(&ac_res).unwrap();
        assert_eq!(ac_plot.kind, PlotKind::Ac);
        assert_eq!(ac_plot.ac_series.len(), 2);
        let ac_rows = compute_measurements(&ac_res);
        let out_ac = ac_rows.iter().find(|r| r.signal == "V(OUT)").unwrap();
        match out_ac.kind {
            MeasurementKind::Ac {
                bandwidth_3db_hz: Some(bw),
                ..
            } => {
                assert!((bw - 1591.55).abs() < 20.0, "unexpected -3dB BW {bw}");
            }
            ref other => panic!("expected AC measurement, got {other:?}"),
        }

        // TRAN
        let tran_res = run_risc_rc(Analysis::Tran {
            step_s: 1e-5,
            stop_s: 1e-3,
            start_s: 0.0,
            max_step_s: None,
            uic: false,
        });
        let tran_plot = PlotModel::from_result(&tran_res).unwrap();
        assert_eq!(tran_plot.kind, PlotKind::Transient);
        assert!(!tran_plot.real_series[0].samples.is_empty());
    }

    #[test]
    fn s3_5_csv_export_is_deterministic_across_insertion_order() {
        let ir = empty_ir();
        let samples_a: Vec<Sample> = (0..64)
            .map(|i| {
                let t = f64::from(i) * 1e-4;
                Sample {
                    t,
                    y: (TAU * 1000.0 * t).sin(),
                }
            })
            .collect();
        let samples_b: Vec<Sample> = (0..64)
            .map(|i| {
                let t = f64::from(i) * 1e-4;
                Sample {
                    t,
                    y: if i == 0 {
                        -0.0
                    } else {
                        2.0 * (TAU * 500.0 * t).cos()
                    },
                }
            })
            .collect();

        let mut forward = SimResult::new(&ir);
        forward
            .store_real("V(A,1)", TraceKind::Transient, &samples_a)
            .unwrap();
        forward
            .store_real("V(B)", TraceKind::Transient, &samples_b)
            .unwrap();

        let mut reverse = SimResult::new(&ir);
        reverse
            .store_real("V(B)", TraceKind::Transient, &samples_b)
            .unwrap();
        reverse
            .store_real("V(A,1)", TraceKind::Transient, &samples_a)
            .unwrap();

        let csv_fwd = export_csv(&forward);
        let csv_rev = export_csv(&reverse);
        assert_eq!(csv_fwd, csv_rev);
        assert!(csv_fwd.starts_with("time_s,\"V(A,1)\",V(B)\n"));
        // `-0.0` must normalize to `0` (never `-0`).
        assert!(!csv_fwd.contains(",-0\n"));

        // AC order invariance
        let ac_a = vec![AcSample {
            hz: 100.0,
            magnitude: 0.9,
            phase_deg: -10.0,
        }];
        let ac_b = vec![AcSample {
            hz: 100.0,
            magnitude: 1.0,
            phase_deg: 0.0,
        }];
        let mut ac_fwd = SimResult::new(&ir);
        ac_fwd.store_ac("IN", &ac_a).unwrap();
        ac_fwd.store_ac("OUT", &ac_b).unwrap();
        let mut ac_rev = SimResult::new(&ir);
        ac_rev.store_ac("OUT", &ac_b).unwrap();
        ac_rev.store_ac("IN", &ac_a).unwrap();
        assert_eq!(export_csv(&ac_fwd), export_csv(&ac_rev));
        assert_eq!(
            export_csv(&ac_fwd),
            "hz,IN_mag,IN_phase_deg,OUT_mag,OUT_phase_deg\n100,0.9,-10,1,0\n"
        );
    }

    #[gpui::test]
    fn s3_5_results_panel_tabs_diagnostics_jump_and_csv(cx: &mut TestAppContext) {
        let (panel, cx) = cx.add_window_view(|_, _| ResultsPanel::new());
        let events: Rc<RefCell<Vec<ResultsPanelEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let events_sub = events.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&panel, move |_, event: &ResultsPanelEvent, _| {
                events_sub.borrow_mut().push(event.clone());
            })
        });

        // Load OP, DC, AC, TRAN sequentially and render each one.
        let doc = build_rc_doc();
        let v1 = doc.parts().find(|(_, p)| &*p.designator == "V1").unwrap().0;
        for analysis in [
            Analysis::Op,
            Analysis::Dc {
                source: v1,
                start: 0.0,
                stop: 5.0,
                step: 1.0,
            },
            Analysis::Ac {
                sweep: omnia_sim::AcSweep::Dec,
                points: 10,
                f_start_hz: 10.0,
                f_stop_hz: 10_000.0,
            },
            Analysis::Tran {
                step_s: 1e-5,
                stop_s: 5e-4,
                start_s: 0.0,
                max_step_s: None,
                uic: false,
            },
        ] {
            let res = run_risc_rc(analysis);
            cx.update(|_, cx| {
                panel.update(cx, |p, cx| p.set_result(Some(&res), false, cx));
            });
            cx.run_until_parked();
        }

        // Verify tab clicks and Export CSV button.
        let op_tab = cx.debug_bounds("results-tab-op").unwrap().center();
        cx.simulate_click(op_tab, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(panel.read(cx).active_tab(), ResultsTab::OperatingPoint);
        });
        assert!(cx.debug_bounds("results-measurements-table").is_some());

        let diags = vec![
            ErcDiagnostic {
                code: ErcCode::Erc009,
                severity: ErcSeverity::Error,
                message: "no simulation model".into(),
                parts: vec![PartId(11), PartId(22)],
                pin: None,
                nets: Vec::new(),
                probe: None,
                requested_net: None,
                hint: Some("replace part".into()),
            },
            ErcDiagnostic {
                code: ErcCode::Erc006,
                severity: ErcSeverity::Warning,
                message: "floating pin".into(),
                parts: vec![PartId(33)],
                pin: Some(1),
                nets: Vec::new(),
                probe: None,
                requested_net: None,
                hint: None,
            },
        ];
        cx.update(|_, cx| {
            panel.update(cx, |p, cx| p.set_diagnostics(&diags, cx));
        });
        let diag_tab = cx.debug_bounds("results-tab-diagnostics").unwrap().center();
        cx.simulate_click(diag_tab, gpui::Modifiers::none());
        cx.run_until_parked();

        let row0 = cx.debug_bounds("results-diag-row-0").unwrap().center();
        cx.simulate_click(row0, gpui::Modifiers::none());
        cx.simulate_click(row0, gpui::Modifiers::none());
        let row1 = cx.debug_bounds("results-diag-row-1").unwrap().center();
        cx.simulate_click(row1, gpui::Modifiers::none());
        cx.run_until_parked();

        assert_eq!(
            *events.borrow(),
            vec![
                ResultsPanelEvent::JumpTo(PartId(11)),
                ResultsPanelEvent::JumpTo(PartId(22)),
                ResultsPanelEvent::JumpTo(PartId(33)),
            ]
        );

        let csv_btn = cx.debug_bounds("results-export-csv").unwrap().center();
        cx.simulate_click(csv_btn, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(cx.did_prompt_for_new_path());
        // Cancelling the Save dialog must emit no `ExportCsv` event or export status.
        cx.simulate_new_path_selection(|_| None);
        cx.run_until_parked();
        assert!(
            !events
                .borrow()
                .iter()
                .any(|e| matches!(e, ResultsPanelEvent::ExportCsv(_))),
            "cancelling Save dialog must not emit ExportCsv"
        );
        cx.update(|_, cx| {
            assert_eq!(panel.read(cx).export_status(), None);
        });

        // Confirming a dotted filename without `.csv` appends `.csv` without dropping `.sweep`,
        // writes the file, updates `export_status`, and emits `ExportCsv`.
        let dir = TempDir::new("export");
        let chosen = dir.path().join("rc.sweep");
        let expected_path = dir.path().join("rc.sweep.csv");
        cx.simulate_click(csv_btn, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(cx.did_prompt_for_new_path());
        cx.simulate_new_path_selection(move |_| Some(chosen.clone()));
        cx.run_until_parked();

        let written = std::fs::read_to_string(&expected_path).expect("rc.sweep.csv written");
        assert!(written.starts_with("time_s,"));
        cx.update(|_, cx| {
            let p = panel.read(cx);
            assert_eq!(p.export_status(), Some("Exported rc.sweep.csv"));
            assert_eq!(p.export_csv().as_deref(), Some(written.as_str()));
        });
        assert_eq!(
            events.borrow().last(),
            Some(&ResultsPanelEvent::ExportCsv(written))
        );

        // A write error sets `export_status` to `"Export failed: ..."` and emits no `ExportCsv`.
        let event_count_before_err = events.borrow().len();
        let bad_target = dir.path().join("missing-subdir").join("out.csv");
        cx.simulate_click(csv_btn, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(cx.did_prompt_for_new_path());
        cx.simulate_new_path_selection(move |_| Some(bad_target.clone()));
        cx.run_until_parked();
        assert_eq!(events.borrow().len(), event_count_before_err);
        cx.update(|_, cx| {
            assert!(
                panel
                    .read(cx)
                    .export_status()
                    .is_some_and(|s| s.starts_with("Export failed:"))
            );
        });
    }

    #[test]
    fn s3_5_csv_fallback_merge_handles_unsorted_real_and_ac_traces() {
        let ir = empty_ir();
        let mut real_res = SimResult::new(&ir);
        real_res
            .store_real(
                "V(A)",
                TraceKind::Transient,
                &[Sample { t: 2e-3, y: 2.0 }, Sample { t: 0.0, y: 0.0 }],
            )
            .unwrap();
        real_res
            .store_real(
                "V(B)",
                TraceKind::Transient,
                &[
                    Sample { t: 3e-3, y: 3.0 },
                    Sample { t: 1e-3, y: 1.0 },
                    Sample { t: 0.0, y: 0.5 },
                ],
            )
            .unwrap();
        let real_csv = export_csv(&real_res);
        assert_eq!(
            real_csv,
            "time_s,V(A),V(B)\n0,0,0.5\n0.001,,1\n0.002,2,\n0.003,,3\n"
        );

        let mut ac_res = SimResult::new(&ir);
        ac_res
            .store_ac(
                "V(A)",
                &[
                    AcSample {
                        hz: 1000.0,
                        magnitude: 0.1,
                        phase_deg: -80.0,
                    },
                    AcSample {
                        hz: 10.0,
                        magnitude: 1.0,
                        phase_deg: -5.0,
                    },
                ],
            )
            .unwrap();
        ac_res
            .store_ac(
                "V(B)",
                &[
                    AcSample {
                        hz: 100.0,
                        magnitude: 0.5,
                        phase_deg: -45.0,
                    },
                    AcSample {
                        hz: 10.0,
                        magnitude: 0.9,
                        phase_deg: -2.0,
                    },
                ],
            )
            .unwrap();
        let ac_csv = export_csv(&ac_res);
        assert_eq!(
            ac_csv,
            "hz,V(A)_mag,V(A)_phase_deg,V(B)_mag,V(B)_phase_deg\n\
             10,1,-5,0.9,-2\n\
             100,,,0.5,-45\n\
             1000,0.1,-80,,\n"
        );
    }

    #[test]
    fn s3_5_compute_measurements_ac_dc_gain_picks_lowest_positive_finite_hz() {
        let ir = empty_ir();
        let mut res = SimResult::new(&ir);
        res.store_ac(
            "V(OUT)",
            &[
                AcSample {
                    hz: f64::NAN,
                    magnitude: 10.0,
                    phase_deg: 0.0,
                },
                AcSample {
                    hz: 0.0,
                    magnitude: 5.0,
                    phase_deg: 0.0,
                },
                AcSample {
                    hz: -10.0,
                    magnitude: 4.0,
                    phase_deg: 0.0,
                },
                AcSample {
                    hz: 1000.0,
                    magnitude: 0.1,
                    phase_deg: -85.0,
                },
                AcSample {
                    hz: 10.0,
                    magnitude: 2.0,
                    phase_deg: -1.0,
                },
                AcSample {
                    hz: 100.0,
                    magnitude: 1.0,
                    phase_deg: -45.0,
                },
            ],
        )
        .unwrap();

        let rows = compute_measurements(&res);
        assert_eq!(rows.len(), 1);
        match rows[0].kind {
            MeasurementKind::Ac {
                dc_gain_db: Some(dc),
                ..
            } => {
                let expected = 20.0 * 2.0_f64.log10();
                assert!(
                    (dc - expected).abs() < 1e-12,
                    "expected dc_gain_db {expected}, got {dc}"
                );
            }
            ref other => panic!("expected AC measurement, got {other:?}"),
        }
    }
}
