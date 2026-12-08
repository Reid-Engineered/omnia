//! Floating Bode Plotter (`XBP1`) instrument view (`SD4`, `UK10`, `S3.4`).
//!
//! Renders a dual log-frequency magnitude (`dB`) + phase (`deg`) plot inside `U4.1`'s floating
//! frame (`InstrumentLayer::set_content`):
//! - Driven by [`AcSample`] slices (`AcResult`) or [`SimResult`], including 2-port `IN`/`OUT`
//!   transfer ratio extraction.
//! - Interactive (`UQ14`/`UG16`-clean) and programmatic cursors (`C1` and optional `C2` delta).
//! - Automatic `-3 dB` cutoff and phase-margin markers computed via [`omnia_sim::measure`].
//! - Uses `omnia-theme` tokens only (`UINV1`).

use crate::{
    theme::{self, ThemeObserver},
    widgets::{ButtonGroup, ButtonVariant, TextButton, button::no_pointer_focus},
};
use gpui::{
    App, Bounds, Context, FontWeight, Hsla, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, PathBuilder, Pixels, Render, Role, SharedString, TextAlign,
    TextRun, Window, canvas, div, fill, font, point, prelude::*, px, size,
};
use omnia_sim::{AcSample, SimError, SimResult, Trace, measure};
use omnia_theme::Theme;
use std::cell::Cell;
use std::rc::Rc;

/// Stored AC frequency-sweep result (`AcResult`, `SD4`).
pub type AcResult = Vec<AcSample>;

const MIN_DB_FLOOR: f64 = -120.0;
const EPS_LOG: f64 = 1e-12;

/// One precomputed magnitude/phase point for plotting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodePoint {
    pub hz: f64,
    pub mag_db: f64,
    pub phase_deg: f64,
}

/// Automatically detected `-3 dB` cutoff and phase-margin markers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BodeMarkers {
    pub cutoff_3db_hz: Option<f64>,
    pub cutoff_3db_mag_db: Option<f64>,
    pub cutoff_3db_phase_deg: Option<f64>,
    pub unity_gain_hz: Option<f64>,
    pub phase_margin_deg: Option<f64>,
    pub unity_phase_deg: Option<f64>,
}

/// Interpolated cursor readout at a frequency on the Bode plot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodeCursorReadout {
    pub hz: f64,
    pub mag_db: f64,
    pub phase_deg: f64,
}

#[derive(Clone, Copy, Debug, Default)]
struct PlotBounds {
    x: f32,
    width: f32,
    f_min: f64,
    f_max: f64,
}

impl PlotBounds {
    fn x_to_hz(self, pointer_x: f32) -> Option<f64> {
        if self.width <= 1.0 || self.f_min <= 0.0 || self.f_max <= self.f_min {
            return None;
        }
        let u = ((pointer_x - self.x) / self.width).clamp(0.0, 1.0) as f64;
        let ln_min = self.f_min.ln();
        let ln_max = self.f_max.ln();
        Some((ln_min + u * (ln_max - ln_min)).exp())
    }
}

/// Converts linear magnitude to decibels, clamping zero or tiny magnitudes to [`MIN_DB_FLOOR`].
pub fn mag_to_db(magnitude: f64) -> f64 {
    if magnitude > 0.0 && magnitude.is_finite() {
        (20.0 * magnitude.log10()).max(MIN_DB_FLOOR)
    } else {
        MIN_DB_FLOOR
    }
}

/// Formats a frequency in Hz with compact SI units (`10 Hz`, `1.59 kHz`, `1.00 MHz`).
pub fn format_freq_hz(hz: f64) -> String {
    if !hz.is_finite() || hz <= 0.0 {
        return "—".to_owned();
    }
    let (scale, suffix) = if hz >= 1e9 {
        (1e9, "GHz")
    } else if hz >= 1e6 {
        (1e6, "MHz")
    } else if hz >= 1e3 {
        (1e3, "kHz")
    } else if hz >= 1.0 {
        (1.0, "Hz")
    } else {
        (1e-3, "mHz")
    };
    let v = hz / scale;
    if v >= 100.0 {
        format!("{v:.1} {suffix}")
    } else if v >= 10.0 {
        format!("{v:.2} {suffix}")
    } else {
        format!("{v:.3} {suffix}")
    }
}

/// Formats a compact decade tick label (`10`, `100`, `1k`, `10k`, `100k`, `1M`).
fn format_decade_tick(hz: f64) -> String {
    if hz >= 1e9 {
        format!("{:.0}G", hz / 1e9)
    } else if hz >= 1e6 {
        format!("{:.0}M", hz / 1e6)
    } else if hz >= 1e3 {
        format!("{:.0}k", hz / 1e3)
    } else if hz >= 1.0 {
        format!("{hz:.0}")
    } else {
        format!("{:.0}m", hz * 1e3)
    }
}

pub fn format_db(db: f64) -> String {
    if !db.is_finite() {
        "— dB".to_owned()
    } else {
        let normalized = if db.abs() < 0.005 { 0.0 } else { db };
        format!("{normalized:.2} dB")
    }
}

pub fn format_deg(deg: f64) -> String {
    if !deg.is_finite() {
        "—°".to_owned()
    } else {
        let normalized = if deg.abs() < 0.05 { 0.0 } else { deg };
        format!("{normalized:.1}°")
    }
}

fn sanitize_samples(samples: &[AcSample]) -> Vec<AcSample> {
    let mut clean: Vec<AcSample> = samples
        .iter()
        .copied()
        .filter(|s| {
            s.hz.is_finite()
                && s.hz > 0.0
                && s.magnitude.is_finite()
                && s.magnitude >= 0.0
                && s.phase_deg.is_finite()
        })
        .collect();
    clean.sort_by(|a, b| a.hz.total_cmp(&b.hz));
    clean.dedup_by(|a, b| a.hz == b.hz);
    clean
}

enum SampleSpan {
    Exact(AcSample),
    Between { a: AcSample, b: AcSample, w: f64 },
}

fn find_sample_span(samples: &[AcSample], hz: f64) -> Option<SampleSpan> {
    let first = *samples.first()?;
    let last = *samples.last()?;
    if !hz.is_finite() || hz <= 0.0 {
        return None;
    }
    if samples.len() == 1 || hz <= first.hz {
        return Some(SampleSpan::Exact(first));
    }
    if hz >= last.hz {
        return Some(SampleSpan::Exact(last));
    }
    let idx = samples.partition_point(|s| s.hz < hz);
    let a = samples[idx.saturating_sub(1)];
    let b = samples[idx.min(samples.len() - 1)];
    if b.hz == hz {
        return Some(SampleSpan::Exact(b));
    }
    let d_ln = b.hz.ln() - a.hz.ln();
    if !d_ln.is_finite() || d_ln <= EPS_LOG {
        return Some(SampleSpan::Exact(a));
    }
    let w = ((hz.ln() - a.hz.ln()) / d_ln).clamp(0.0, 1.0);
    Some(SampleSpan::Between { a, b, w })
}

/// Log-frequency interpolation returning raw `(magnitude, phase_deg)` without `-120 dB` clamping.
fn interpolate_raw_ac(samples: &[AcSample], hz: f64) -> Option<(f64, f64)> {
    match find_sample_span(samples, hz)? {
        SampleSpan::Exact(s) => Some((s.magnitude, s.phase_deg)),
        SampleSpan::Between { a, b, w } => {
            let mag = if a.magnitude > 0.0 && b.magnitude > 0.0 {
                (a.magnitude.ln() * (1.0 - w) + b.magnitude.ln() * w).exp()
            } else {
                a.magnitude * (1.0 - w) + b.magnitude * w
            };
            let phase_deg = a.phase_deg * (1.0 - w) + b.phase_deg * w;
            Some((mag, phase_deg))
        }
    }
}

/// Log-frequency interpolation at `hz`, clamped to the sweep bounds.
pub fn interpolate_at(samples: &[AcSample], hz: f64) -> Option<BodeCursorReadout> {
    match find_sample_span(samples, hz)? {
        SampleSpan::Exact(s) => Some(BodeCursorReadout {
            hz: s.hz,
            mag_db: mag_to_db(s.magnitude),
            phase_deg: s.phase_deg,
        }),
        SampleSpan::Between { a, b, w } => {
            let mag_db = if a.magnitude > 0.0 && b.magnitude > 0.0 {
                mag_to_db(a.magnitude) * (1.0 - w) + mag_to_db(b.magnitude) * w
            } else {
                mag_to_db(a.magnitude * (1.0 - w) + b.magnitude * w)
            };
            let phase_deg = a.phase_deg * (1.0 - w) + b.phase_deg * w;
            Some(BodeCursorReadout {
                hz,
                mag_db,
                phase_deg,
            })
        }
    }
}

/// First descending unity-gain (`|H| == 1.0`, `0 dB`) crossing frequency and interpolated phase.
fn find_unity_gain_crossing(samples: &[AcSample]) -> Option<(f64, f64)> {
    for pair in samples.windows(2) {
        let [a, b] = [pair[0], pair[1]];
        if a.magnitude >= 1.0 && b.magnitude <= 1.0 && a.magnitude > b.magnitude {
            let weight = if b.magnitude > 0.0 && a.magnitude.ln() != b.magnitude.ln() {
                (0.0 - a.magnitude.ln()) / (b.magnitude.ln() - a.magnitude.ln())
            } else {
                (1.0 - a.magnitude) / (b.magnitude - a.magnitude)
            };
            let weight = weight.clamp(0.0, 1.0);
            let hz = (a.hz.ln() * (1.0 - weight) + b.hz.ln() * weight).exp();
            let phase = a.phase_deg * (1.0 - weight) + b.phase_deg * weight;
            if hz.is_finite() && phase.is_finite() {
                return Some((hz, phase));
            }
        }
    }
    None
}

fn compute_markers(samples: &[AcSample]) -> BodeMarkers {
    let cutoff_3db_hz = measure::bandwidth_3db(samples);
    let (cutoff_3db_mag_db, cutoff_3db_phase_deg) = cutoff_3db_hz
        .and_then(|hz| interpolate_at(samples, hz))
        .map_or((None, None), |r| (Some(r.mag_db), Some(r.phase_deg)));

    let phase_margin_deg = measure::phase_margin(samples);
    let (unity_gain_hz, unity_phase_deg) = if phase_margin_deg.is_some() {
        find_unity_gain_crossing(samples).map_or((None, None), |(hz, ph)| (Some(hz), Some(ph)))
    } else {
        (None, None)
    };

    BodeMarkers {
        cutoff_3db_hz,
        cutoff_3db_mag_db,
        cutoff_3db_phase_deg,
        unity_gain_hz,
        phase_margin_deg,
        unity_phase_deg,
    }
}

/// Computes a clean `(min, max, step)` range for magnitude dB axis.
fn nice_db_range(points: &[BodePoint]) -> (f64, f64, f64) {
    if points.is_empty() {
        return (-60.0, 10.0, 20.0);
    }
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for p in points {
        lo = lo.min(p.mag_db);
        hi = hi.max(p.mag_db);
    }
    if (hi - lo).abs() < 1.0 {
        lo -= 5.0;
        hi += 5.0;
    }
    let span = hi - lo;
    let step = if span <= 15.0 {
        3.0
    } else if span <= 35.0 {
        10.0
    } else if span <= 90.0 {
        20.0
    } else {
        30.0
    };
    let min_tick = (lo / step).floor() * step;
    let max_tick = ((hi / step).ceil() * step).max(min_tick + step);
    (min_tick, max_tick, step)
}

/// Computes a clean `(min, max, step)` range for phase axis in degrees.
fn nice_phase_range(points: &[BodePoint]) -> (f64, f64, f64) {
    if points.is_empty() {
        return (-180.0, 0.0, 45.0);
    }
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for p in points {
        lo = lo.min(p.phase_deg);
        hi = hi.max(p.phase_deg);
    }
    if (hi - lo).abs() < 5.0 {
        lo -= 15.0;
        hi += 15.0;
    }
    let span = hi - lo;
    let step = if span <= 100.0 {
        45.0
    } else if span <= 240.0 {
        90.0
    } else {
        180.0
    };
    let min_tick = (lo / step).floor() * step;
    let max_tick = ((hi / step).ceil() * step).max(min_tick + step);
    (min_tick, max_tick, step)
}

fn decade_ticks(f_min: f64, f_max: f64) -> Vec<f64> {
    if f_min <= 0.0 || f_max <= f_min {
        return Vec::new();
    }
    let start_exp = f_min.log10().ceil() as i32;
    let end_exp = f_max.log10().floor() as i32;
    let mut ticks = Vec::new();
    for exp in start_exp..=end_exp {
        let hz = 10_f64.powi(exp);
        if hz >= f_min * 0.999 && hz <= f_max * 1.001 {
            ticks.push(hz);
        }
    }
    ticks
}

struct BodePlotFrame {
    points: Rc<[BodePoint]>,
    markers: BodeMarkers,
    c1: Option<BodeCursorReadout>,
    c2: Option<BodeCursorReadout>,
    last_plot: Rc<Cell<Option<PlotBounds>>>,
}

/// Floating Bode Plotter view (`XBP1`) designed to mount inside `U4.1`'s `FloatingFrame`.
pub struct BodePlotterView {
    samples: Vec<AcSample>,
    points: Rc<[BodePoint]>,
    markers: BodeMarkers,
    cursor1_hz: Option<f64>,
    cursor2_hz: Option<f64>,
    active_cursor: usize,
    dragging_cursor: Option<usize>,
    last_plot: Rc<Cell<Option<PlotBounds>>>,
    theme_observer: ThemeObserver,
    renders: u64,
    paints: Rc<Cell<u64>>,
}

/// Extracts clean AC sweep samples for `signal` from a [`SimResult`].
pub fn compute_ac_samples_from_result(
    result: &SimResult,
    signal: &str,
) -> Result<Vec<AcSample>, SimError> {
    match result.trace(signal)? {
        Trace::Ac(samples) => Ok(sanitize_samples(samples)),
        Trace::Real(..) => Err(SimError::InvalidRequest(
            "Bode plotter requires an AC sweep trace",
        )),
    }
}

/// Computes a 2-port transfer response `H(f) = V(out_signal) / V(in_signal)` from a [`SimResult`].
pub fn compute_transfer_from_result(
    result: &SimResult,
    in_signal: &str,
    out_signal: &str,
) -> Result<Vec<AcSample>, SimError> {
    let Trace::Ac(in_samples) = result.trace(in_signal)? else {
        return Err(SimError::InvalidRequest(
            "Bode plotter IN signal requires an AC sweep trace",
        ));
    };
    let Trace::Ac(out_samples) = result.trace(out_signal)? else {
        return Err(SimError::InvalidRequest(
            "Bode plotter OUT signal requires an AC sweep trace",
        ));
    };
    let clean_in = sanitize_samples(in_samples);
    let clean_out = sanitize_samples(out_samples);
    Ok(clean_out
        .iter()
        .filter_map(|out_s| {
            let (in_mag, in_phase_deg) = interpolate_raw_ac(&clean_in, out_s.hz)?;
            if !in_mag.is_finite()
                || in_mag <= 0.0
                || !in_phase_deg.is_finite()
                || !out_s.hz.is_finite()
                || out_s.hz <= 0.0
                || !out_s.magnitude.is_finite()
                || out_s.magnitude < 0.0
                || !out_s.phase_deg.is_finite()
            {
                return None;
            }
            let magnitude = out_s.magnitude / in_mag;
            let phase_deg = out_s.phase_deg - in_phase_deg;
            if !magnitude.is_finite() || !phase_deg.is_finite() {
                return None;
            }
            Some(AcSample {
                hz: out_s.hz,
                magnitude,
                phase_deg,
            })
        })
        .collect())
}

impl Default for BodePlotterView {
    fn default() -> Self {
        Self::new()
    }
}

impl BodePlotterView {
    pub fn new() -> Self {
        Self {
            samples: Vec::new(),
            points: Rc::from([]),
            markers: BodeMarkers::default(),
            cursor1_hz: None,
            cursor2_hz: None,
            active_cursor: 0,
            dragging_cursor: None,
            last_plot: Rc::new(Cell::new(None)),
            theme_observer: ThemeObserver::default(),
            renders: 0,
            paints: Rc::new(Cell::new(0)),
        }
    }

    /// Replaces the displayed AC sweep samples (`AcResult`) and recomputes markers.
    pub fn set_ac_samples(&mut self, samples: &[AcSample], cx: &mut Context<Self>) {
        let clean = sanitize_samples(samples);
        if self.samples == clean {
            return;
        }
        self.points = clean
            .iter()
            .map(|s| BodePoint {
                hz: s.hz,
                mag_db: mag_to_db(s.magnitude),
                phase_deg: s.phase_deg,
            })
            .collect::<Vec<_>>()
            .into();
        self.markers = compute_markers(&clean);
        self.samples = clean;

        if let (Some(first), Some(last)) = (self.samples.first(), self.samples.last()) {
            let f_min = first.hz;
            let f_max = last.hz;
            self.cursor1_hz = match self.cursor1_hz {
                Some(hz) => Some(hz.clamp(f_min, f_max)),
                None => self
                    .markers
                    .cutoff_3db_hz
                    .or_else(|| Some((f_min * f_max).sqrt())),
            };
            if let Some(hz2) = self.cursor2_hz {
                self.cursor2_hz = Some(hz2.clamp(f_min, f_max));
            }
        } else {
            self.cursor1_hz = None;
            self.cursor2_hz = None;
        }
        cx.notify();
    }

    /// Loads an AC trace named `signal` from a [`SimResult`].
    pub fn set_from_result(
        &mut self,
        result: &SimResult,
        signal: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), SimError> {
        let samples = compute_ac_samples_from_result(result, signal)?;
        self.set_ac_samples(&samples, cx);
        Ok(())
    }

    /// Loads a 2-port transfer response `H(f) = V(out_signal) / V(in_signal)` from a [`SimResult`].
    pub fn set_transfer_from_result(
        &mut self,
        result: &SimResult,
        in_signal: &str,
        out_signal: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), SimError> {
        let transfer = compute_transfer_from_result(result, in_signal, out_signal)?;
        self.set_ac_samples(&transfer, cx);
        Ok(())
    }

    /// Clears all trace points, markers, and cursors.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.set_ac_samples(&[], cx);
    }

    pub fn samples(&self) -> &[AcSample] {
        &self.samples
    }

    pub fn points(&self) -> &[BodePoint] {
        &self.points
    }

    pub fn markers(&self) -> &BodeMarkers {
        &self.markers
    }

    pub fn active_cursor(&self) -> usize {
        self.active_cursor
    }

    pub fn set_active_cursor(&mut self, index: usize, cx: &mut Context<Self>) {
        let clamped = usize::from(index > 0);
        if clamped == 1 && self.cursor2_hz.is_none() && !self.samples.is_empty() {
            let f_min = self.samples.first().map_or(1.0, |s| s.hz);
            let f_max = self.samples.last().map_or(f_min, |s| s.hz);
            self.cursor2_hz = Some((f_min * f_max).sqrt());
        }
        if self.active_cursor != clamped {
            self.active_cursor = clamped;
            cx.notify();
        }
    }

    /// Programmatically moves Cursor 1 (`C1`) to `hz` (clamped to the active sweep bounds).
    pub fn set_cursor_hz(&mut self, hz: f64, cx: &mut Context<Self>) {
        self.set_cursor(0, Some(hz), cx);
    }

    /// Programmatically sets or clears Cursor 2 (`C2`).
    pub fn set_cursor2_hz(&mut self, hz: Option<f64>, cx: &mut Context<Self>) {
        self.set_cursor(1, hz, cx);
    }

    /// Programmatically sets cursor `index` (`0` = `C1`, `1` = `C2`).
    pub fn set_cursor(&mut self, index: usize, hz: Option<f64>, cx: &mut Context<Self>) {
        let clamped = hz.and_then(|val| {
            if !val.is_finite() || val <= 0.0 {
                return None;
            }
            if let (Some(first), Some(last)) = (self.samples.first(), self.samples.last()) {
                Some(val.clamp(first.hz, last.hz))
            } else {
                Some(val)
            }
        });
        if index == 0 {
            if self.cursor1_hz != clamped {
                self.cursor1_hz = clamped;
                cx.notify();
            }
        } else if self.cursor2_hz != clamped {
            self.cursor2_hz = clamped;
            if clamped.is_none() && self.active_cursor == 1 {
                self.active_cursor = 0;
            }
            cx.notify();
        }
    }

    /// Snaps the active cursor to the `-3 dB` cutoff frequency, if present.
    pub fn snap_cursor_to_3db(&mut self, cx: &mut Context<Self>) {
        if let Some(hz) = self.markers.cutoff_3db_hz {
            self.set_cursor(self.active_cursor, Some(hz), cx);
        }
    }

    /// Returns the interpolated `(hz, mag_db, phase_deg)` readout for cursor `index` (`0` or `1`).
    pub fn cursor_readout(&self, index: usize) -> Option<BodeCursorReadout> {
        let hz = if index == 0 {
            self.cursor1_hz?
        } else {
            self.cursor2_hz?
        };
        interpolate_at(&self.samples, hz)
    }

    pub fn render_count(&self) -> u64 {
        self.renders
    }

    pub fn paint_count(&self) -> u64 {
        self.paints.get()
    }

    fn pointer_to_cursor(&mut self, pointer_x: f32, index: usize, cx: &mut Context<Self>) {
        if let Some(plot) = self.last_plot.get()
            && let Some(hz) = plot.x_to_hz(pointer_x)
        {
            self.set_cursor(index, Some(hz), cx);
        }
    }

    fn paint_plot(
        bounds: Bounds<Pixels>,
        frame: &BodePlotFrame,
        active: &Theme,
        window: &mut Window,
        cx: &mut App,
    ) {
        let points = &frame.points;
        let markers = &frame.markers;
        let c1 = frame.c1;
        let c2 = frame.c2;
        let last_plot = &frame.last_plot;
        let w = f32::from(bounds.size.width);
        let h = f32::from(bounds.size.height);
        if w < 48.0 || h < 48.0 {
            last_plot.set(None);
            return;
        }

        let compact = w < 340.0 || h < 180.0;
        let left_pad = if compact { 32.0 } else { 42.0 };
        let right_pad = 8.0;
        let top_pad = 6.0;
        let bottom_axis_h = 14.0;
        let pane_gap = if compact { 10.0 } else { 12.0 };

        let plot_x = f32::from(bounds.origin.x) + left_pad;
        let plot_w = (w - left_pad - right_pad).max(16.0);
        let usable_h = (h - top_pad - bottom_axis_h - pane_gap).max(24.0);
        let mag_h = (usable_h * 0.54).max(12.0);
        let phase_h = (usable_h - mag_h).max(12.0);
        let mag_y0 = f32::from(bounds.origin.y) + top_pad;
        let phase_y0 = mag_y0 + mag_h + pane_gap;

        let f_min = points.first().map_or(10.0, |s| s.hz);
        let f_max = points
            .last()
            .map_or(1_000_000.0, |s| s.hz.max(f_min * 1.001));

        last_plot.set(Some(PlotBounds {
            x: plot_x,
            width: plot_w,
            f_min,
            f_max,
        }));

        let bg_screen = theme::color(active.instrument_screen);
        let grid_color = theme::color(active.rail_active);
        let label_color = theme::color(active.rail_icon);
        let mag_color = theme::color(active.probe_a);
        let phase_color = theme::color(active.probe_b);
        let marker_3db_color = theme::color(active.accent_mint);
        let marker_pm_color = theme::color(active.mark_conflict);
        let cursor1_color = theme::color(active.stage_tag_text);
        let cursor2_color = theme::color(active.stage_hover);

        window.paint_quad(fill(bounds, bg_screen));

        let ln_min = f_min.ln();
        let ln_span = (f_max.ln() - ln_min).max(EPS_LOG);
        let hz_to_x = |hz: f64| -> f32 {
            let u = ((hz.max(f_min).min(f_max).ln() - ln_min) / ln_span).clamp(0.0, 1.0);
            plot_x + plot_w * u as f32
        };

        let (db_min, db_max, db_step) = nice_db_range(points);
        let db_span = (db_max - db_min).max(1.0);
        let db_to_y = |db: f64| -> f32 {
            let v = ((db - db_min) / db_span).clamp(0.0, 1.0);
            mag_y0 + mag_h * (1.0 - v as f32)
        };

        let (ph_min, ph_max, ph_step) = nice_phase_range(points);
        let ph_span = (ph_max - ph_min).max(1.0);
        let ph_to_y = |deg: f64| -> f32 {
            let v = ((deg - ph_min) / ph_span).clamp(0.0, 1.0);
            phase_y0 + phase_h * (1.0 - v as f32)
        };

        let label_font = font("Source Code Pro");
        let label_px = px(if compact { 8.5 } else { 9.5 });
        let paint_label =
            |text: String, x: f32, y: f32, color: Hsla, window: &mut Window, cx: &mut App| {
                let text_shared: SharedString = text.into();
                let run = TextRun {
                    len: text_shared.len(),
                    font: label_font.clone(),
                    color,
                    ..Default::default()
                };
                let shaped = window
                    .text_system()
                    .shape_line(text_shared, label_px, &[run], None);
                let _ = shaped.paint(
                    point(px(x), px(y)),
                    label_px,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            };

        // Horizontal magnitude gridlines + left labels.
        let mut tick = db_min;
        while tick <= db_max + 0.01 {
            let y = db_to_y(tick);
            window.paint_quad(fill(
                Bounds {
                    origin: point(px(plot_x), px(y)),
                    size: size(px(plot_w), px(1.0)),
                },
                grid_color,
            ));
            let text = format!("{tick:.0}");
            paint_label(
                text,
                f32::from(bounds.origin.x) + 4.0,
                (y - 4.5).clamp(mag_y0 - 2.0, mag_y0 + mag_h - 8.0),
                label_color,
                window,
                cx,
            );
            tick += db_step;
        }

        // Horizontal phase gridlines + left labels.
        let mut ptick = ph_min;
        while ptick <= ph_max + 0.01 {
            let y = ph_to_y(ptick);
            window.paint_quad(fill(
                Bounds {
                    origin: point(px(plot_x), px(y)),
                    size: size(px(plot_w), px(1.0)),
                },
                grid_color,
            ));
            let text = format!("{ptick:.0}°");
            paint_label(
                text,
                f32::from(bounds.origin.x) + 4.0,
                (y - 4.5).clamp(phase_y0 - 2.0, phase_y0 + phase_h - 8.0),
                label_color,
                window,
                cx,
            );
            ptick += ph_step;
        }

        // Vertical log-decade gridlines + bottom frequency labels.
        let axis_y = phase_y0 + phase_h + 2.0;
        let ticks = decade_ticks(f_min, f_max);
        let mut last_label_right = f32::NEG_INFINITY;
        for hz in ticks {
            let x = hz_to_x(hz);
            window.paint_quad(fill(
                Bounds {
                    origin: point(px(x), px(mag_y0)),
                    size: size(px(1.0), px(mag_h)),
                },
                grid_color,
            ));
            window.paint_quad(fill(
                Bounds {
                    origin: point(px(x), px(phase_y0)),
                    size: size(px(1.0), px(phase_h)),
                },
                grid_color,
            ));
            let label = format_decade_tick(hz);
            let lx = (x - 8.0).max(plot_x).min(plot_x + plot_w - 20.0);
            if lx >= last_label_right + 4.0 {
                last_label_right = lx + label.len() as f32 * 5.5;
                paint_label(label, lx, axis_y, label_color, window, cx);
            }
        }

        if points.is_empty() {
            paint_label(
                "No AC sweep data".to_owned(),
                plot_x + 8.0,
                mag_y0 + mag_h * 0.45,
                label_color,
                window,
                cx,
            );
            return;
        }

        // -3 dB cutoff marker on magnitude pane (and vertical reference).
        if let (Some(f_3db), Some(mag_3db)) = (markers.cutoff_3db_hz, markers.cutoff_3db_mag_db) {
            let x = hz_to_x(f_3db);
            let y = db_to_y(mag_3db);
            window.paint_quad(fill(
                Bounds {
                    origin: point(px(plot_x), px(y)),
                    size: size(px(plot_w), px(1.0)),
                },
                marker_3db_color,
            ));
            window.paint_quad(fill(
                Bounds {
                    origin: point(px(x), px(mag_y0)),
                    size: size(px(1.0), px(mag_h)),
                },
                marker_3db_color,
            ));
            window.paint_quad(fill(
                Bounds {
                    origin: point(px(x - 3.0), px(y - 3.0)),
                    size: size(px(6.0), px(6.0)),
                },
                marker_3db_color,
            ));
        }

        // Phase margin marker on phase pane (at unity-gain crossover).
        if let (Some(f_ug), Some(ph_ug)) = (markers.unity_gain_hz, markers.unity_phase_deg) {
            let x = hz_to_x(f_ug);
            let y_ph = ph_to_y(ph_ug);
            let y_ref = ph_to_y(-180.0);
            let top = y_ph.min(y_ref);
            let span_h = (y_ph - y_ref).abs().max(2.0);
            window.paint_quad(fill(
                Bounds {
                    origin: point(px(x), px(top)),
                    size: size(px(2.0), px(span_h)),
                },
                marker_pm_color,
            ));
            window.paint_quad(fill(
                Bounds {
                    origin: point(px(x - 3.0), px(y_ph - 3.0)),
                    size: size(px(6.0), px(6.0)),
                },
                marker_pm_color,
            ));
        }

        // Magnitude and phase trace polylines.
        let mut mag_path = PathBuilder::stroke(px(1.75));
        let mut phase_path = PathBuilder::stroke(px(1.75));
        for (idx, pt) in points.iter().enumerate() {
            let x = hz_to_x(pt.hz);
            let ym = db_to_y(pt.mag_db);
            let yp = ph_to_y(pt.phase_deg);
            if idx == 0 {
                mag_path.move_to(point(px(x), px(ym)));
                phase_path.move_to(point(px(x), px(yp)));
            } else {
                mag_path.line_to(point(px(x), px(ym)));
                phase_path.line_to(point(px(x), px(yp)));
            }
        }
        if let Ok(path) = mag_path.build() {
            window.paint_path(path, mag_color);
        }
        if let Ok(path) = phase_path.build() {
            window.paint_path(path, phase_color);
        }

        // Cursors (C1 and optional C2).
        for (readout, color) in [(c1, cursor1_color), (c2, cursor2_color)] {
            let Some(readout) = readout else {
                continue;
            };
            let x = hz_to_x(readout.hz);
            let ym = db_to_y(readout.mag_db);
            let yp = ph_to_y(readout.phase_deg);
            window.paint_quad(fill(
                Bounds {
                    origin: point(px(x), px(mag_y0)),
                    size: size(px(1.0), px(mag_h)),
                },
                color,
            ));
            window.paint_quad(fill(
                Bounds {
                    origin: point(px(x), px(phase_y0)),
                    size: size(px(1.0), px(phase_h)),
                },
                color,
            ));
            window.paint_quad(fill(
                Bounds {
                    origin: point(px(x - 2.5), px(ym - 2.5)),
                    size: size(px(5.0), px(5.0)),
                },
                color,
            ));
            window.paint_quad(fill(
                Bounds {
                    origin: point(px(x - 2.5), px(yp - 2.5)),
                    size: size(px(5.0), px(5.0)),
                },
                color,
            ));
        }
    }
}

impl Render for BodePlotterView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        let c1 = self.cursor_readout(0);
        let c2 = self.cursor_readout(1);

        let freq_text = c1.map_or_else(|| "—".to_owned(), |r| format_freq_hz(r.hz));
        let mag_text = c1.map_or_else(|| "— dB".to_owned(), |r| format_db(r.mag_db));
        let phase_text = c1.map_or_else(|| "—°".to_owned(), |r| format_deg(r.phase_deg));
        let cutoff_text = self
            .markers
            .cutoff_3db_hz
            .map_or_else(|| "—".to_owned(), format_freq_hz);
        let pm_text = self
            .markers
            .phase_margin_deg
            .map_or_else(|| "—".to_owned(), format_deg);

        let delta_text = match (c1, c2) {
            (Some(a), Some(b)) => Some(format!(
                "Δ {} | {} | {}",
                format_freq_hz((b.hz - a.hz).abs()),
                format_db(b.mag_db - a.mag_db),
                format_deg(b.phase_deg - a.phase_deg)
            )),
            _ => None,
        };

        let owner_c1 = cx.weak_entity();
        let owner_c2 = cx.weak_entity();
        let owner_snap = cx.weak_entity();
        let has_3db = self.markers.cutoff_3db_hz.is_some();

        let controls = ButtonGroup::new("xbp1-cursor-controls")
            .height(px(22.0))
            .padding(px(1.5))
            .gap(px(2.0))
            .radius(px(5.0))
            .aria_label("Bode cursors")
            .child(
                TextButton::new("xbp1-cursor-1", "C1")
                    .variant(if self.active_cursor == 0 {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Plain
                    })
                    .active(self.active_cursor == 0)
                    .height(px(19.0))
                    .padding_x(px(6.0))
                    .radius(px(4.0))
                    .on_click(move |_, _, cx| {
                        owner_c1
                            .update(cx, |view, cx| view.set_active_cursor(0, cx))
                            .ok();
                    }),
            )
            .child(
                TextButton::new("xbp1-cursor-2", "C2")
                    .variant(if self.active_cursor == 1 {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Plain
                    })
                    .active(self.active_cursor == 1)
                    .height(px(19.0))
                    .padding_x(px(6.0))
                    .radius(px(4.0))
                    .on_click(move |_, _, cx| {
                        owner_c2
                            .update(cx, |view, cx| {
                                if view.active_cursor() == 1 {
                                    view.set_cursor2_hz(None, cx);
                                } else {
                                    view.set_active_cursor(1, cx);
                                }
                            })
                            .ok();
                    }),
            )
            .child(
                TextButton::new("xbp1-snap-3db", "-3dB")
                    .variant(ButtonVariant::Plain)
                    .disabled(!has_3db)
                    .height(px(19.0))
                    .padding_x(px(6.0))
                    .radius(px(4.0))
                    .on_click(move |_, _, cx| {
                        owner_snap
                            .update(cx, |view, cx| view.snap_cursor_to_3db(cx))
                            .ok();
                    }),
            );

        let frame = BodePlotFrame {
            points: Rc::clone(&self.points),
            markers: self.markers,
            c1,
            c2,
            last_plot: Rc::clone(&self.last_plot),
        };
        let paints = Rc::clone(&self.paints);
        let plot_canvas = no_pointer_focus(
            div()
                .id("xbp1-plot")
                .debug_selector(|| "xbp1-plot".to_owned())
                .role(Role::Group)
                .aria_label("Bode magnitude and phase plot")
                .flex_1()
                .min_h(px(60.0))
                .rounded(px(6.0))
                .overflow_hidden()
                .border_1()
                .border_color(theme::color(active.rule)),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                let idx = if event.modifiers.shift {
                    1
                } else {
                    this.active_cursor
                };
                this.dragging_cursor = Some(idx);
                this.pointer_to_cursor(f32::from(event.position.x), idx, cx);
            }),
        )
        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
            if let Some(idx) = this.dragging_cursor {
                if event.pressed_button == Some(MouseButton::Left) {
                    this.pointer_to_cursor(f32::from(event.position.x), idx, cx);
                } else {
                    this.dragging_cursor = None;
                }
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, _, _| {
                this.dragging_cursor = None;
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|this, _, _, _| {
                this.dragging_cursor = None;
            }),
        )
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    paints.set(paints.get() + 1);
                    let active = theme::theme(cx);
                    Self::paint_plot(bounds, &frame, active, window, cx);
                },
            )
            .size_full(),
        );

        let cursor_summary = format!("{freq_text}  {mag_text}  {phase_text}");
        let marker_summary = if let Some(delta) = delta_text {
            format!("-3dB {cutoff_text}  PM {pm_text}  {delta}")
        } else {
            format!("-3dB {cutoff_text}  PM {pm_text}")
        };

        div()
            .id("xbp1-bode")
            .debug_selector(|| "xbp1-bode".to_owned())
            .role(Role::Region)
            .aria_label("Bode plotter")
            .size_full()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .p(px(8.0))
            .bg(theme::color(active.bg_panel))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("xbp1-cursor-readout")
                            .debug_selector(|| "xbp1-cursor-readout".to_owned())
                            .aria_label(SharedString::from(cursor_summary.clone()))
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .font_family("Source Code Pro")
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(9.5))
                            .text_color(theme::color(active.text_primary))
                            .child(cursor_summary),
                    )
                    .child(controls),
            )
            .child(
                div()
                    .id("xbp1-markers-readout")
                    .debug_selector(|| "xbp1-markers-readout".to_owned())
                    .aria_label(SharedString::from(marker_summary.clone()))
                    .flex_none()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .font_family("Source Code Pro")
                    .text_size(px(9.0))
                    .text_color(theme::color(active.text_secondary))
                    .child(marker_summary),
            )
            .child(plot_canvas)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        actions::{InstrumentKind, SetTheme},
        shell::test_support::{bounds, open as open_shell},
        theme::ThemeChoice,
    };
    use gpui::{AnyView, Modifiers, TestAppContext};
    use omnia_circuit::Circuit;
    use omnia_doc::{
        Command, Doc, ItemId, Label, Orient, PIN_LATTICE_NM, ParamValue, PartId, Pt, parse_value,
    };
    use omnia_parts::Catalog;
    use omnia_sim::{AcSweep, Analysis, CircuitIr, ProbeSpec, SolverOptions};
    use omnia_sim_risc::RiscEngine;
    use omnia_symbols::SymbolLibrary;
    use std::f64::consts::PI;
    use std::sync::Arc;

    const GROUND: &str = "com";

    struct AcFixture {
        doc: Doc,
        catalog: Catalog,
        symbols: Arc<SymbolLibrary>,
        next_slot: i32,
    }

    impl AcFixture {
        fn new() -> Self {
            let mut fx = Self {
                doc: Doc::new(),
                catalog: Catalog::builtin(),
                symbols: SymbolLibrary::builtin(),
                next_slot: 0,
            };
            let gnd = fx.place("omnia:ground", "", None);
            fx.connect(gnd, 0, GROUND);
            fx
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
                .unwrap();
            let change = self.doc.apply(cmd).unwrap();
            match change.added.as_slice() {
                [ItemId::Part(id)] => *id,
                other => panic!("expected one part, got {other:?}"),
            }
        }

        fn part(
            &mut self,
            source_id: &str,
            designator: &str,
            value: Option<&str>,
            nets: &[&str],
        ) -> PartId {
            let part = self.place(source_id, designator, value);
            for (idx, net) in nets.iter().enumerate() {
                self.connect(part, idx, net);
            }
            part
        }

        fn connect(&mut self, part: PartId, idx: usize, net: &str) {
            let at = self.doc.pins(part).unwrap()[idx];
            self.doc
                .apply(Command::AddLabel(Label {
                    at,
                    text: net.into(),
                }))
                .unwrap();
        }

        fn set_real(&mut self, part: PartId, name: &str, raw: &str, unit: Option<&str>) {
            let value = parse_value(raw, unit).unwrap();
            self.doc
                .apply(Command::SetParam {
                    part,
                    name: name.into(),
                    value: Some(ParamValue::Real {
                        raw: raw.into(),
                        value,
                    }),
                })
                .unwrap();
        }

        fn run_ac(&self, analysis: Analysis, probes: &[ProbeSpec]) -> SimResult {
            let circuit = Circuit::build(&self.doc, &self.symbols);
            let bindings = circuit.bindings(&self.doc).unwrap();
            let (ir, map) = CircuitIr::lower(&self.doc, &bindings, &analysis, probes).unwrap();
            let engine = RiscEngine::with_options(SolverOptions::DIFFERENTIAL).unwrap();
            engine
                .start_with_source_map(
                    Arc::new(ir),
                    Arc::new(map),
                    analysis,
                    Vec::new(),
                    Vec::new(),
                )
                .unwrap()
                .wait()
                .unwrap()
        }
    }

    fn build_stc_ac_01() -> (AcFixture, Analysis) {
        let mut fx = AcFixture::new();
        let v1 = fx.part("omnia:vsource-ac", "V1", None, &["vin", GROUND]);
        fx.set_real(v1, "ac_mag", "1", Some("V"));
        fx.part("omnia:resistor", "R1", Some("10k"), &["vin", "vrc"]);
        fx.part("omnia:capacitor", "C1", Some("10n"), &["vrc", GROUND]);

        let v2 = fx.part("omnia:vsource-ac", "V2", None, &["vin2", GROUND]);
        fx.set_real(v2, "ac_mag", "1", Some("V"));
        fx.part("omnia:inductor", "L1", Some("10m"), &["vin2", "vl"]);
        fx.part("omnia:capacitor", "C2", Some("100n"), &["vl", "vr"]);
        fx.part("omnia:resistor", "R2", Some("100"), &["vr", GROUND]);

        let ac = Analysis::Ac {
            sweep: AcSweep::Dec,
            points: 50,
            f_start_hz: 10.0,
            f_stop_hz: 1e6,
        };
        (fx, ac)
    }

    #[test]
    fn stc_ac_01_rc_lowpass_cutoff_and_rlc_bandpass_markers() {
        let (fx, ac) = build_stc_ac_01();
        let res = fx.run_ac(
            ac,
            &[
                ProbeSpec::net_voltage("vin", "vin"),
                ProbeSpec::net_voltage("vrc", "vrc"),
                ProbeSpec::net_voltage("vr", "vr"),
            ],
        );
        let Trace::Ac(rc_samples) = res.trace("vrc").unwrap() else {
            panic!("expected AC trace");
        };
        let markers = compute_markers(rc_samples);
        let expected_fc = 1.0 / (2.0 * PI * 10e3 * 10e-9);
        let fc = markers.cutoff_3db_hz.expect("-3 dB cutoff present");
        assert!(
            (fc - expected_fc).abs() < 0.1,
            "RC -3 dB cutoff {fc} Hz vs expected {expected_fc} Hz"
        );
        assert!(
            (markers.cutoff_3db_mag_db.unwrap() + 3.0103).abs() < 0.02,
            "magnitude at f_c: {:?}",
            markers.cutoff_3db_mag_db
        );
        assert!(
            (markers.cutoff_3db_phase_deg.unwrap() + 45.0).abs() < 0.1,
            "phase at f_c: {:?}",
            markers.cutoff_3db_phase_deg
        );

        let Trace::Ac(rlc_samples) = res.trace("vr").unwrap() else {
            panic!("expected AC trace");
        };
        let f0 = 1.0 / (2.0 * PI * (10e-3_f64 * 100e-9).sqrt());
        let at_f0 = interpolate_at(rlc_samples, f0).unwrap();
        assert!(
            at_f0.mag_db.abs() < 0.05,
            "RLC resonance dB: {}",
            at_f0.mag_db
        );
        assert!(
            at_f0.phase_deg.abs() < 0.5,
            "RLC resonance phase: {}",
            at_f0.phase_deg
        );
    }

    #[test]
    fn phase_margin_marker_detects_unity_gain_crossover() {
        let samples: Vec<AcSample> = (0..=400)
            .map(|i| {
                let hz = 10_f64.powf(1.0 + f64::from(i) / 100.0);
                // Gain = 10 / (1 + j * hz / 100): crosses 0 dB near 995 Hz with phase ≈ -84.3°, PM ≈ 95.7°.
                let w = hz / 100.0;
                AcSample {
                    hz,
                    magnitude: 10.0 / 1.0_f64.hypot(w),
                    phase_deg: -w.atan().to_degrees(),
                }
            })
            .collect();
        let markers = compute_markers(&samples);
        let ug = markers.unity_gain_hz.expect("unity-gain crossing");
        let pm = markers.phase_margin_deg.expect("phase margin");
        let expected_ug = 100.0 * 99.0_f64.sqrt();
        let expected_pm = 180.0 - (expected_ug / 100.0).atan().to_degrees();
        assert!((ug - expected_ug).abs() < 0.5, "f_ug {ug} vs {expected_ug}");
        assert!((pm - expected_pm).abs() < 0.1, "PM {pm} vs {expected_pm}");
    }

    #[gpui::test]
    fn gpui_bode_cursors_markers_and_ub3_zero_sheet_paints(cx: &mut TestAppContext) {
        let (h, cx) = open_shell(cx);
        let (fx, ac) = build_stc_ac_01();
        let res = fx.run_ac(
            ac,
            &[
                ProbeSpec::net_voltage("vin", "vin"),
                ProbeSpec::net_voltage("vrc", "vrc"),
            ],
        );

        let (layer, overlay) = cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            (
                ws.instrument_layer().unwrap().clone(),
                h.canvas.read(cx).overlay().unwrap(),
            )
        });

        let bode = cx.new(|_| BodePlotterView::new());
        cx.update(|window, cx| {
            layer.update(cx, |layer, cx| {
                layer.open(InstrumentKind::BodePlotter, window, cx);
                let view: AnyView = bode.clone().into();
                layer.set_content(InstrumentKind::BodePlotter, view, cx);
            });
        });
        cx.run_until_parked();

        let initial_sheet_paints = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        let initial_overlay_paints = cx.update(|_, cx| overlay.read(cx).overlay_paint_count());

        cx.update(|_, cx| {
            bode.update(cx, |view, cx| {
                view.set_transfer_from_result(&res, "vin", "vrc", cx)
                    .unwrap();
            });
        });
        cx.run_until_parked();

        let expected_fc = 1.0 / (2.0 * PI * 10e3 * 10e-9);
        cx.update(|_, cx| {
            let view = bode.read(cx);
            let fc = view.markers().cutoff_3db_hz.unwrap();
            assert!((fc - expected_fc).abs() < 0.1);
            let c1 = view.cursor_readout(0).unwrap();
            assert!((c1.hz - fc).abs() < 0.1);
            assert!((c1.mag_db + 3.0103).abs() < 0.05);
            assert!((c1.phase_deg + 45.0).abs() < 0.2);
        });

        // Programmatic cursor move to 10 kHz and C2 activation.
        cx.update(|_, cx| {
            bode.update(cx, |view, cx| {
                view.set_cursor_hz(10_000.0, cx);
                view.set_cursor2_hz(Some(100_000.0), cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let view = bode.read(cx);
            let c1 = view.cursor_readout(0).unwrap();
            let c2 = view.cursor_readout(1).unwrap();
            assert!((c1.hz - 10_000.0).abs() < 1e-6);
            assert!((c2.hz - 100_000.0).abs() < 1e-6);
            assert!(c2.mag_db < c1.mag_db - 18.0);
        });

        // Interactive pointer click on plot moves C1 away from f_c, then clicking -3dB snaps back.
        let plot_bounds = bounds(cx, "xbp1-plot");
        let left_quarter = point(
            plot_bounds.origin.x + plot_bounds.size.width * 0.25,
            plot_bounds.center().y,
        );
        cx.simulate_mouse_down(left_quarter, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(left_quarter, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let hz = bode.read(cx).cursor_readout(0).unwrap().hz;
            assert!(
                hz < expected_fc,
                "clicked left quarter moved cursor to {hz} Hz"
            );
        });

        let snap_center = bounds(cx, "xbp1-snap-3db").center();
        cx.simulate_mouse_down(snap_center, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(snap_center, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let view = bode.read(cx);
            let c1 = view.cursor_readout(0).unwrap();
            assert!((c1.hz - expected_fc).abs() < 0.1);
            assert_eq!(
                overlay.read(cx).sheet_paint_count(cx),
                initial_sheet_paints,
                "UB3: XBP1 updates and cursor interactions must trigger 0 SheetView paints"
            );
            assert_eq!(
                overlay.read(cx).overlay_paint_count(),
                initial_overlay_paints,
                "UB3: XBP1 updates and cursor interactions must trigger 0 OverlayView paints"
            );
        });

        // Interactive drag on plot + Shift-click for C2 keep SheetView at 0 paints.
        let drag_start = point(
            plot_bounds.origin.x + plot_bounds.size.width * 0.4,
            plot_bounds.center().y,
        );
        let drag_end = point(
            plot_bounds.origin.x + plot_bounds.size.width * 0.7,
            plot_bounds.center().y,
        );
        cx.simulate_mouse_down(drag_start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(drag_end, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(drag_end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        let dragged_hz = cx.update(|_, cx| bode.read(cx).cursor_readout(0).unwrap().hz);
        assert!(dragged_hz > expected_fc);

        let shift_pt = point(
            plot_bounds.origin.x + plot_bounds.size.width * 0.3,
            plot_bounds.center().y,
        );
        cx.simulate_mouse_down(shift_pt, MouseButton::Left, Modifiers::shift());
        cx.simulate_mouse_up(shift_pt, MouseButton::Left, Modifiers::shift());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let view = bode.read(cx);
            assert!(view.cursor_readout(1).is_some());
            assert_eq!(
                overlay.read(cx).sheet_paint_count(cx),
                initial_sheet_paints,
                "UB3: XBP1 drag and Shift+click C2 must trigger 0 SheetView paints"
            );
        });

        // Theme switch re-renders BodePlotterView and clear() resets cursors/markers.
        let paints_before = cx.update(|_, cx| bode.read(cx).paint_count());
        cx.dispatch_action(SetTheme {
            choice: ThemeChoice::Gray,
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(bode.read(cx).paint_count() > paints_before);
            bode.update(cx, |view, cx| view.clear(cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let view = bode.read(cx);
            assert!(view.points().is_empty());
            assert!(view.cursor_readout(0).is_none());
            assert!(view.markers().cutoff_3db_hz.is_none());
        });
    }

    #[test]
    fn bode_handles_zero_magnitude_and_single_point_without_non_finite_db() {
        assert_eq!(mag_to_db(0.0), MIN_DB_FLOOR);
        assert_eq!(mag_to_db(f64::NAN), MIN_DB_FLOOR);
        let single = [AcSample {
            hz: 1000.0,
            magnitude: 0.0,
            phase_deg: -90.0,
        }];
        let readout = interpolate_at(&single, 500.0).unwrap();
        assert_eq!(readout.hz, 1000.0);
        assert_eq!(readout.mag_db, MIN_DB_FLOOR);
        assert_eq!(readout.phase_deg, -90.0);

        let sub_floor = [
            AcSample {
                hz: 10.0,
                magnitude: 1e-8,
                phase_deg: -10.0,
            },
            AcSample {
                hz: 1000.0,
                magnitude: 1e-10,
                phase_deg: -50.0,
            },
        ];
        let (mag_mid, phase_mid) = interpolate_raw_ac(&sub_floor, 100.0).unwrap();
        assert!((mag_mid - 1e-9).abs() < 1e-18);
        assert!((phase_mid + 30.0).abs() < 1e-9);
        assert_eq!(interpolate_raw_ac(&single, 1000.0), Some((0.0, -90.0)));
    }

    fn make_ac_sim_result(in_samples: &[AcSample], out_samples: &[AcSample]) -> SimResult {
        let mut fx = AcFixture::new();
        fx.part("omnia:vsource-ac", "V1", None, &["vin", GROUND]);
        fx.part("omnia:resistor", "R1", Some("1k"), &["vin", GROUND]);
        let circuit = Circuit::build(&fx.doc, &fx.symbols);
        let bindings = circuit.bindings(&fx.doc).unwrap();
        let (ir, _) = CircuitIr::lower(&fx.doc, &bindings, &Analysis::Op, &[]).unwrap();
        let mut res = SimResult::new(&ir);
        res.store_ac("vin", in_samples).unwrap();
        res.store_ac("vout", out_samples).unwrap();
        res
    }

    #[gpui::test]
    fn set_transfer_from_result_skips_zero_input_and_handles_unsorted_inputs(
        cx: &mut TestAppContext,
    ) {
        let bode = cx.new(|_| BodePlotterView::new());

        // Zero-magnitude input samples must be skipped rather than clamped to -120 dB (+120 dB spike),
        // and sub--120 dB positive magnitudes must preserve their exact ratio.
        let res_zero = make_ac_sim_result(
            &[
                AcSample {
                    hz: 10.0,
                    magnitude: 0.0,
                    phase_deg: 0.0,
                },
                AcSample {
                    hz: 100.0,
                    magnitude: 0.0,
                    phase_deg: 0.0,
                },
                AcSample {
                    hz: 1000.0,
                    magnitude: 2.0,
                    phase_deg: 10.0,
                },
                AcSample {
                    hz: 10_000.0,
                    magnitude: 1e-8,
                    phase_deg: -5.0,
                },
            ],
            &[
                AcSample {
                    hz: 10.0,
                    magnitude: 1.0,
                    phase_deg: 0.0,
                },
                AcSample {
                    hz: 100.0,
                    magnitude: 0.5,
                    phase_deg: -20.0,
                },
                AcSample {
                    hz: 1000.0,
                    magnitude: 1.0,
                    phase_deg: -35.0,
                },
                AcSample {
                    hz: 10_000.0,
                    magnitude: 1e-8,
                    phase_deg: -50.0,
                },
            ],
        );
        cx.update(|cx| {
            bode.update(cx, |view, cx| {
                view.set_transfer_from_result(&res_zero, "vin", "vout", cx)
                    .unwrap();
                let samples = view.samples();
                assert_eq!(samples.len(), 2, "zero-magnitude inputs must be skipped");
                assert_eq!(samples[0].hz, 1000.0);
                assert!((samples[0].magnitude - 0.5).abs() < 1e-12);
                assert!((samples[0].phase_deg + 45.0).abs() < 1e-12);
                assert_eq!(samples[1].hz, 10_000.0);
                assert!((samples[1].magnitude - 1.0).abs() < 1e-12);
                assert!((samples[1].phase_deg + 45.0).abs() < 1e-12);
            });
        });

        // Unsorted and invalid samples in `in_samples` and `out_samples` must be sanitized/sorted
        // before binary search interpolation.
        let res_unsorted = make_ac_sim_result(
            &[
                AcSample {
                    hz: 10_000.0,
                    magnitude: 4.0,
                    phase_deg: 20.0,
                },
                AcSample {
                    hz: f64::NAN,
                    magnitude: 1.0,
                    phase_deg: 0.0,
                },
                AcSample {
                    hz: 10.0,
                    magnitude: 1.0,
                    phase_deg: 0.0,
                },
                AcSample {
                    hz: 100.0,
                    magnitude: 2.0,
                    phase_deg: 10.0,
                },
            ],
            &[
                AcSample {
                    hz: 1000.0,
                    magnitude: 2.0_f64.sqrt(),
                    phase_deg: -30.0,
                },
                AcSample {
                    hz: 10.0,
                    magnitude: 1.0,
                    phase_deg: 0.0,
                },
                AcSample {
                    hz: -5.0,
                    magnitude: 1.0,
                    phase_deg: 0.0,
                },
            ],
        );
        cx.update(|cx| {
            bode.update(cx, |view, cx| {
                view.set_transfer_from_result(&res_unsorted, "vin", "vout", cx)
                    .unwrap();
                let samples = view.samples();
                assert_eq!(samples.len(), 2);
                assert_eq!(samples[0].hz, 10.0);
                assert!((samples[0].magnitude - 1.0).abs() < 1e-12);
                assert!((samples[0].phase_deg - 0.0).abs() < 1e-12);
                assert_eq!(samples[1].hz, 1000.0);
                // At 1000 Hz (log midpoint of 100 Hz @ mag 2 / 10° and 10 kHz @ mag 4 / 20°),
                // interpolated in_mag = sqrt(8) and in_phase = 15°.
                assert!((samples[1].magnitude - 0.5).abs() < 1e-12);
                assert!((samples[1].phase_deg + 45.0).abs() < 1e-12);
            });
        });
    }
}
