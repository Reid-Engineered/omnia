//! Floating 2-channel Oscilloscope (`XSC1`, `S3.3`; `SD4`, `SD11`, `SB5`, `SK6`, `SK8`, `SINV9`).
//!
//! Renders inside `U4.1`'s `576×468` floating frame (`UK10`). Drains live probe samples
//! from [`omnia_sim::SampleRingConsumer`]s at `SK8` (`60 Hz` cadence locked by `S0.4`) into
//! pre-allocated channel history rings, triggers deterministically, computes live `Vpp` /
//! frequency via [`omnia_sim::measure`], and paints waveforms and readouts via custom GPUI
//! [`Element`]s with zero warm Omnia heap allocations (`SINV9`) and zero `SheetView` repaints.

use crate::{
    readout::FixedText,
    theme::{self, ThemeObserver},
    widgets::button::no_pointer_focus,
};
use core::fmt::Write as _;
use gpui::{
    App, Bounds, Context, Element, ElementId, GlobalElementId, Hsla, InspectorElementId,
    IntoElement, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point, Render, Role, ShapedLine, SharedString, Style, TextRun, WeakEntity, Window, div, fill,
    font, point, prelude::*, px, relative, size,
};
use omnia_canvas::{
    InstrumentPaintScope, InstrumentRate, frame_stride,
    snap_px::{device_rect, round_device, stroke_device_px, to_device},
};
use omnia_sim::{Sample, SampleRingConsumer, measure, ring::SAMPLE_RING_CAPACITY};
use omnia_theme::{Rgba, Theme};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// Floating frame default logical dimensions (`UK10`).
pub const SCOPE_WIDTH: f32 = 576.0;
pub const SCOPE_HEIGHT: f32 = 468.0;

/// Oscilloscope graticule division counts (matching `design/build-omnia.mjs:245`).
pub const GRID_DIVS_X: usize = 10;
pub const GRID_DIVS_Y: usize = 8;

/// Pre-allocated horizontal display resolution in pixel columns (`S0.4`, `DEFAULT_TRACE_COLUMNS`).
pub const TRACE_COLUMNS: usize = 512;

/// Pre-allocated sample history depth per channel (`SK6`).
pub const HISTORY_CAPACITY: usize = SAMPLE_RING_CAPACITY;

/// Pre-allocated contiguous scratch length for `omnia_sim::measure::{vpp, freq}`.
const MEASURE_WINDOW_CAP: usize = 4096;

const TRACE_STROKE_PX: f64 = 1.5;
const SCREEN_PADDING_PX: f64 = 6.0;
const GRATICULE_MINOR_ALPHA: f32 = 0.08;
const GRATICULE_AXIS_ALPHA: f32 = 0.22;
const TRIGGER_LINE_ALPHA: f32 = 0.35;
const CURSOR_LINE_ALPHA: f32 = 0.80;

const READOUT_FONT_SIZE: f32 = 10.5;
const SCREEN_LABEL_FONT_SIZE: f32 = 10.0;

/// Standard 1-2-5 oscilloscope timebase steps `(seconds_per_div, static_label)`.
pub const TIMEBASE_STEPS: &[(f64, &str)] = &[
    (1e-6, "1 µs/Div"),
    (2e-6, "2 µs/Div"),
    (5e-6, "5 µs/Div"),
    (10e-6, "10 µs/Div"),
    (20e-6, "20 µs/Div"),
    (50e-6, "50 µs/Div"),
    (100e-6, "100 µs/Div"),
    (200e-6, "200 µs/Div"),
    (500e-6, "500 µs/Div"),
    (1e-3, "1 ms/Div"),
    (2e-3, "2 ms/Div"),
    (5e-3, "5 ms/Div"),
    (10e-3, "10 ms/Div"),
    (20e-3, "20 ms/Div"),
    (50e-3, "50 ms/Div"),
    (100e-3, "100 ms/Div"),
];
pub const DEFAULT_TIMEBASE_IDX: usize = 10; // 2 ms/Div

/// Standard 1-2-5 vertical scale steps `(volts_per_div, static_label)`.
pub const VOLT_DIV_STEPS: &[(f64, &str)] = &[
    (0.05, "50 mV/Div"),
    (0.1, "100 mV/Div"),
    (0.2, "200 mV/Div"),
    (0.5, "500 mV/Div"),
    (1.0, "1 V/Div"),
    (2.0, "2 V/Div"),
    (5.0, "5 V/Div"),
    (10.0, "10 V/Div"),
    (20.0, "20 V/Div"),
];
pub const DEFAULT_VOLT_DIV_IDX: usize = 4; // 1 V/Div

const X_POS_MIN_DIVS: f64 = -5.0;
const X_POS_MAX_DIVS: f64 = 5.0;
const Y_POS_MIN_DIVS: f64 = -4.0;
const Y_POS_MAX_DIVS: f64 = 4.0;
const POS_STEP_DIVS: f64 = 0.5;

/// Input channel identifier (`A` or `B`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScopeChannel {
    #[default]
    A,
    B,
}

/// Vertical input coupling (`AC`, `GND`, `DC`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Coupling {
    Ac,
    Gnd,
    #[default]
    Dc,
}

/// Trigger edge polarity (`Rising` or `Falling`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TriggerSlope {
    #[default]
    Rising,
    Falling,
}

/// Trigger sweep mode (`Auto`, `Normal`, `Single`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TriggerMode {
    #[default]
    Auto,
    Normal,
    Single,
}

/// Active measurement cursor being dragged or inspected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorId {
    T1,
    T2,
}

/// Per-channel vertical scale, offset, coupling, and enable state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChannelSettings {
    pub enabled: bool,
    pub volt_div_idx: usize,
    pub offset_divs: f64,
    pub coupling: Coupling,
}

impl Default for ChannelSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            volt_div_idx: DEFAULT_VOLT_DIV_IDX,
            offset_divs: 0.0,
            coupling: Coupling::Dc,
        }
    }
}

impl ChannelSettings {
    pub fn volts_per_div(self) -> f64 {
        VOLT_DIV_STEPS[self.volt_div_idx.min(VOLT_DIV_STEPS.len() - 1)].0
    }

    pub fn scale_label(self) -> &'static str {
        VOLT_DIV_STEPS[self.volt_div_idx.min(VOLT_DIV_STEPS.len() - 1)].1
    }
}

/// Horizontal timebase settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimebaseSettings {
    pub step_idx: usize,
    pub x_pos_divs: f64,
}

impl Default for TimebaseSettings {
    fn default() -> Self {
        Self {
            step_idx: DEFAULT_TIMEBASE_IDX,
            x_pos_divs: 0.0,
        }
    }
}

impl TimebaseSettings {
    pub fn seconds_per_div(self) -> f64 {
        TIMEBASE_STEPS[self.step_idx.min(TIMEBASE_STEPS.len() - 1)].0
    }

    pub fn scale_label(self) -> &'static str {
        TIMEBASE_STEPS[self.step_idx.min(TIMEBASE_STEPS.len() - 1)].1
    }

    pub fn window_span_s(self) -> f64 {
        self.seconds_per_div() * GRID_DIVS_X as f64
    }

    /// Post-trigger time visible to the right of the trigger point.
    pub fn post_trigger_s(self) -> f64 {
        let center_div = GRID_DIVS_X as f64 * 0.5 + self.x_pos_divs;
        (GRID_DIVS_X as f64 - center_div).clamp(0.0, GRID_DIVS_X as f64) * self.seconds_per_div()
    }
}

/// Edge trigger configuration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TriggerSettings {
    pub channel: ScopeChannel,
    pub slope: TriggerSlope,
    pub level_v: f64,
    pub mode: TriggerMode,
    pub single_armed: bool,
}

impl Default for TriggerSettings {
    fn default() -> Self {
        Self {
            channel: ScopeChannel::A,
            slope: TriggerSlope::Rising,
            level_v: 0.0,
            mode: TriggerMode::Auto,
            single_armed: true,
        }
    }
}

/// Vertical measurement cursor positions in `[0.0, GRID_DIVS_X]` divisions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CursorPositions {
    pub t1_div: f64,
    pub t2_div: f64,
}

impl Default for CursorPositions {
    fn default() -> Self {
        Self {
            t1_div: 2.0,
            t2_div: 7.5,
        }
    }
}

/// Live `Vpp` and frequency readout for one channel.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChannelReadout {
    pub vpp: Option<f64>,
    pub freq_hz: Option<f64>,
}

/// Live cursor positions and channel voltages at `T1`, `T2`, and `T2 - T1`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CursorReadout {
    pub t1_s: Option<f64>,
    pub t2_s: Option<f64>,
    pub dt_s: Option<f64>,
    pub va1: Option<f64>,
    pub va2: Option<f64>,
    pub dva: Option<f64>,
    pub vb1: Option<f64>,
    pub vb2: Option<f64>,
    pub dvb: Option<f64>,
}

/// Snapshot of computed oscilloscope measurements for the active frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScopeMeasurements {
    pub ch_a: ChannelReadout,
    pub ch_b: ChannelReadout,
    pub cursors: CursorReadout,
    pub triggered: bool,
    pub trigger_time_s: Option<f64>,
}

/// Fixed-capacity pre-allocated ring buffer for one probe channel's sample history (`SK6`).
/// Performs zero heap allocations after construction.
pub struct ChannelHistory {
    buf: Box<[Sample]>,
    head: usize,
    len: usize,
    total_consumed: u64,
    dropped: u64,
}

impl ChannelHistory {
    pub fn new() -> Self {
        Self {
            buf: vec![Sample::default(); HISTORY_CAPACITY].into_boxed_slice(),
            head: 0,
            len: 0,
            total_consumed: 0,
            dropped: 0,
        }
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn total_consumed(&self) -> u64 {
        self.total_consumed
    }

    pub fn dropped_count(&self) -> u64 {
        self.dropped
    }

    #[inline]
    pub fn get(&self, logical_idx: usize) -> Sample {
        debug_assert!(logical_idx < self.len);
        self.buf[(self.head + logical_idx) % HISTORY_CAPACITY]
    }

    pub fn first(&self) -> Option<Sample> {
        (self.len > 0).then(|| self.get(0))
    }

    pub fn last(&self) -> Option<Sample> {
        (self.len > 0).then(|| self.get(self.len - 1))
    }

    pub fn push(&mut self, sample: Sample) {
        if !sample.t.is_finite() || !sample.y.is_finite() {
            return;
        }
        // Reset history if a new simulation run restarts time backwards.
        if let Some(prev) = self.last()
            && sample.t < prev.t
        {
            self.clear();
        }
        if self.len < HISTORY_CAPACITY {
            let slot = (self.head + self.len) % HISTORY_CAPACITY;
            self.buf[slot] = sample;
            self.len += 1;
        } else {
            self.buf[self.head] = sample;
            self.head = (self.head + 1) % HISTORY_CAPACITY;
        }
        self.total_consumed = self.total_consumed.saturating_add(1);
    }

    /// Drains all currently queued samples from `consumer` without allocating.
    pub fn drain(&mut self, consumer: &mut SampleRingConsumer) -> u64 {
        let mut count = 0u64;
        while let Some(sample) = consumer.pop() {
            self.push(sample);
            count += 1;
        }
        self.dropped = consumer.dropped_count();
        count
    }

    /// Drains all currently queued samples from `consumer` without allocating, freezing writes
    /// into `self` once history reaches `freeze_right` while continuing to drain `consumer` into
    /// `scratch` so the upstream ring never backpressures.
    pub fn drain_with_freeze(
        &mut self,
        consumer: &mut SampleRingConsumer,
        scratch: &mut [Sample],
        freeze_right: Option<f64>,
    ) -> u64 {
        let Some(right) = freeze_right else {
            return self.drain(consumer);
        };
        let mut count = 0u64;
        let mut scratch_idx = 0usize;
        let mut frozen = self.last().is_some_and(|s| s.t >= right);
        while let Some(sample) = consumer.pop() {
            if !frozen {
                self.push(sample);
                if sample.t.is_finite() && sample.y.is_finite() && sample.t >= right {
                    frozen = true;
                }
            } else {
                if !scratch.is_empty() {
                    scratch[scratch_idx] = sample;
                    scratch_idx = (scratch_idx + 1) % scratch.len();
                }
                self.total_consumed = self.total_consumed.saturating_add(1);
            }
            count += 1;
        }
        self.dropped = consumer.dropped_count();
        count
    }

    /// Binary searches for the smallest index `i` such that `get(i).t >= t`.
    pub fn lower_bound_t(&self, t: f64) -> usize {
        let mut lo = 0usize;
        let mut hi = self.len;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.get(mid).t < t {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// Linearly interpolates `y(t)` if `t` lies inside `[first.t, last.t]`.
    pub fn interpolate_at(&self, t: f64) -> Option<f64> {
        if self.len == 0 || !t.is_finite() {
            return None;
        }
        let first = self.get(0);
        let last = self.get(self.len - 1);
        if t < first.t || t > last.t {
            return None;
        }
        let idx = self.lower_bound_t(t);
        if idx == 0 {
            return Some(first.y);
        }
        if idx >= self.len {
            return Some(last.y);
        }
        let b = self.get(idx);
        if b.t == t {
            return Some(b.y);
        }
        let a = self.get(idx - 1);
        let dt = b.t - a.t;
        if dt <= 0.0 {
            return Some(b.y);
        }
        let frac = ((t - a.t) / dt).clamp(0.0, 1.0);
        Some(a.y + frac * (b.y - a.y))
    }
}

impl Default for ChannelHistory {
    fn default() -> Self {
        Self::new()
    }
}

/// Finds the latest edge trigger crossing `level_v` in `history` (after subtracting
/// `dc_offset_v` when AC-coupled). Prefers crossings that leave at least `post_trigger_s`
/// of subsequent data so the right side of the screen stays filled, falling back to the
/// newest crossing in the buffer when the capture is still filling.
pub fn find_edge_trigger(
    history: &ChannelHistory,
    slope: TriggerSlope,
    level_v: f64,
    dc_offset_v: f64,
    post_trigger_s: f64,
) -> Option<f64> {
    if history.len() < 2 || !level_v.is_finite() || !dc_offset_v.is_finite() {
        return None;
    }
    let last_t = history.last()?.t;
    let latest_full_t = last_t - post_trigger_s.max(0.0);
    let mut fallback: Option<f64> = None;

    for i in (1..history.len()).rev() {
        let a = history.get(i - 1);
        let b = history.get(i);
        let ya = a.y - dc_offset_v;
        let yb = b.y - dc_offset_v;
        let crossed = match slope {
            TriggerSlope::Rising => ya < level_v && yb >= level_v,
            TriggerSlope::Falling => ya > level_v && yb <= level_v,
        };
        if !crossed {
            continue;
        }
        let dy = yb - ya;
        let frac = if dy != 0.0 {
            ((level_v - ya) / dy).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let t_cross = a.t + frac * (b.t - a.t);
        if !t_cross.is_finite() {
            continue;
        }
        if t_cross <= latest_full_t {
            return Some(t_cross);
        }
        if fallback.is_none() {
            fallback = Some(t_cross);
        }
    }
    fallback
}

/// Computes the mean `y` of samples inside `[t_left, t_right]` for AC coupling without allocating.
fn window_dc_mean(history: &ChannelHistory, t_left: f64, t_right: f64) -> f64 {
    if history.is_empty() {
        return 0.0;
    }
    let start = history.lower_bound_t(t_left);
    let end = history.lower_bound_t(t_right).min(history.len());
    if end <= start {
        return 0.0;
    }
    let count = end - start;
    if count == 1 {
        return history.get(start).y;
    }
    let span = history.get(end - 1).t - history.get(start).t;
    if span <= 0.0 {
        let mut sum = 0.0;
        for i in start..end {
            sum += history.get(i).y;
        }
        return sum / count as f64;
    }
    let mut weighted = 0.0;
    let mut prev = history.get(start);
    for i in (start + 1)..end {
        let cur = history.get(i);
        let dt = cur.t - prev.t;
        if dt > 0.0 {
            weighted += dt * prev.y.midpoint(cur.y);
        }
        prev = cur;
    }
    weighted / span
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct ColumnBucket {
    has_data: bool,
    min_y: f64,
    max_y: f64,
    first_y: f64,
    last_y: f64,
}

impl ColumnBucket {
    fn reset(&mut self) {
        self.has_data = false;
    }

    #[inline]
    fn record(&mut self, y: f64) {
        if !y.is_finite() {
            return;
        }
        if !self.has_data {
            self.has_data = true;
            self.min_y = y;
            self.max_y = y;
            self.first_y = y;
            self.last_y = y;
        } else {
            self.min_y = self.min_y.min(y);
            self.max_y = self.max_y.max(y);
            self.last_y = y;
        }
    }
}

/// Copies up to `MEASURE_WINDOW_CAP` samples from `history` in `[t_left, t_right]` (or the
/// newest `MEASURE_WINDOW_CAP` samples when `use_full_tail` is true) into `scratch`, applying
/// `coupling` and `dc_mean`, and computes `(vpp, freq_hz)` using `omnia_sim::measure`.
fn compute_channel_readout(
    history: &ChannelHistory,
    t_left: f64,
    t_right: f64,
    coupling: Coupling,
    dc_mean: f64,
    scratch: &mut [Sample],
) -> ChannelReadout {
    if coupling == Coupling::Gnd {
        return ChannelReadout {
            vpp: Some(0.0),
            freq_hz: None,
        };
    }
    if history.is_empty() {
        return ChannelReadout::default();
    }
    let offset = match coupling {
        Coupling::Ac => dc_mean,
        Coupling::Dc => 0.0,
        Coupling::Gnd => 0.0,
    };

    let len = fill_scratch(history, t_left, t_right, offset, scratch);
    let slice = &scratch[..len];
    let vpp = measure::vpp(slice);
    let mut freq_hz = measure::freq(slice);
    if freq_hz.is_none()
        && let (Some(first), Some(last)) = (history.first(), history.last())
    {
        let tail_len = fill_scratch(history, first.t, last.t, offset, scratch);
        freq_hz = measure::freq(&scratch[..tail_len]);
    }
    ChannelReadout { vpp, freq_hz }
}

fn fill_scratch(
    history: &ChannelHistory,
    t_left: f64,
    t_right: f64,
    y_offset: f64,
    scratch: &mut [Sample],
) -> usize {
    let start = history.lower_bound_t(t_left);
    let end = history.lower_bound_t(t_right).min(history.len());
    if end <= start || scratch.is_empty() {
        return 0;
    }
    let available = end - start;
    let stride = available.div_ceil(scratch.len()).max(1);
    let mut out = 0usize;
    let mut i = start;
    while i < end && out < scratch.len() {
        let s = history.get(i);
        scratch[out] = Sample {
            t: s.t,
            y: s.y - y_offset,
        };
        out += 1;
        i += stride;
    }
    // Include the final sample in range so edge endpoints stay accurate under striding.
    if out < scratch.len() && end - 1 > start && !(end - 1 - start).is_multiple_of(stride) {
        let s = history.get(end - 1);
        scratch[out] = Sample {
            t: s.t,
            y: s.y - y_offset,
        };
        out += 1;
    }
    out
}

/// Fills `columns` across `[t_left, t_right]` with per-column voltage envelopes (`min`, `max`,
/// `first`, `last`), bridging sparse adaptive SPICE timesteps so traces never leave horizontal gaps.
fn populate_columns(
    history: &ChannelHistory,
    t_left: f64,
    t_right: f64,
    coupling: Coupling,
    dc_mean: f64,
    columns: &mut [ColumnBucket],
) {
    for bucket in columns.iter_mut() {
        bucket.reset();
    }
    if history.is_empty() || t_right <= t_left || columns.is_empty() {
        return;
    }
    let ncols = columns.len();
    let span = t_right - t_left;

    if coupling == Coupling::Gnd {
        for bucket in columns.iter_mut() {
            bucket.record(0.0);
        }
        return;
    }
    let y_off = if coupling == Coupling::Ac {
        dc_mean
    } else {
        0.0
    };

    let start = history.lower_bound_t(t_left).saturating_sub(1);
    let mut end = history.lower_bound_t(t_right);
    if end < history.len() {
        end += 1;
    }
    if end <= start {
        return;
    }

    let time_to_col = |t: f64| -> isize { ((t - t_left) / span * ncols as f64).floor() as isize };

    let mut prev_s = history.get(start);
    let mut prev_y = prev_s.y - y_off;
    let mut prev_col = time_to_col(prev_s.t);
    if (0..ncols as isize).contains(&prev_col) {
        columns[prev_col as usize].record(prev_y);
    }

    for i in (start + 1)..end {
        let cur_s = history.get(i);
        let cur_y = cur_s.y - y_off;
        let cur_col = time_to_col(cur_s.t);

        if cur_col > prev_col + 1 {
            // Interpolate across empty columns when sample spacing exceeds column width.
            let lo_col = (prev_col + 1).max(0);
            let hi_col = cur_col.min(ncols as isize - 1);
            let dt = cur_s.t - prev_s.t;
            if dt > 0.0 && lo_col <= hi_col {
                for c in lo_col..=hi_col {
                    let t_mid = t_left + ((c as f64 + 0.5) / ncols as f64) * span;
                    let frac = ((t_mid - prev_s.t) / dt).clamp(0.0, 1.0);
                    let y_interp = prev_y + frac * (cur_y - prev_y);
                    columns[c as usize].record(y_interp);
                }
            }
        } else if cur_col == prev_col && (0..ncols as isize).contains(&cur_col) {
            columns[cur_col as usize].record(cur_y);
        }

        if (0..ncols as isize).contains(&cur_col) {
            columns[cur_col as usize].record(cur_y);
        }

        prev_s = cur_s;
        prev_y = cur_y;
        prev_col = cur_col;
    }
}

/// Core pre-allocated oscilloscope DSP + display state, decoupled from GPUI view widgets.
struct ScopeState {
    consumer_a: Option<SampleRingConsumer>,
    consumer_b: Option<SampleRingConsumer>,
    history_a: ChannelHistory,
    history_b: ChannelHistory,
    columns_a: Box<[ColumnBucket]>,
    columns_b: Box<[ColumnBucket]>,
    scratch_a: Box<[Sample]>,
    scratch_b: Box<[Sample]>,

    timebase: TimebaseSettings,
    ch_a: ChannelSettings,
    ch_b: ChannelSettings,
    trigger: TriggerSettings,
    cursors: CursorPositions,

    /// Locked `[t_left, t_right]` window when `Normal`/`Single` holds a frame.
    held_window: Option<(f64, f64)>,
    /// Trigger timestamp for `held_window`, preserved across held-window recomputes.
    held_trigger_time_s: Option<f64>,
    window_t_left: f64,
    window_t_right: f64,
    measurements: ScopeMeasurements,

    streaming: bool,
    stale: bool,
    subtitle: SharedString,
    /// Last painted screen plot bounds in logical pixels, used for cursor pointer dragging.
    plot_bounds: Cell<Option<Bounds<Pixels>>>,
}

impl ScopeState {
    fn new() -> Self {
        Self {
            consumer_a: None,
            consumer_b: None,
            history_a: ChannelHistory::new(),
            history_b: ChannelHistory::new(),
            columns_a: vec![ColumnBucket::default(); TRACE_COLUMNS].into_boxed_slice(),
            columns_b: vec![ColumnBucket::default(); TRACE_COLUMNS].into_boxed_slice(),
            scratch_a: vec![Sample::default(); MEASURE_WINDOW_CAP].into_boxed_slice(),
            scratch_b: vec![Sample::default(); MEASURE_WINDOW_CAP].into_boxed_slice(),
            timebase: TimebaseSettings::default(),
            ch_a: ChannelSettings::default(),
            ch_b: ChannelSettings::default(),
            trigger: TriggerSettings::default(),
            cursors: CursorPositions::default(),
            held_window: None,
            held_trigger_time_s: None,
            window_t_left: 0.0,
            window_t_right: TimebaseSettings::default().window_span_s(),
            measurements: ScopeMeasurements::default(),
            streaming: false,
            stale: false,
            subtitle: SharedString::new_static("Ready"),
            plot_bounds: Cell::new(None),
        }
    }

    fn drain_rings(&mut self) -> u64 {
        let freeze_right = (self.trigger.mode == TriggerMode::Single && !self.trigger.single_armed)
            .then_some(self.held_window)
            .flatten()
            .map(|(_left, right)| right);
        let mut drained = 0u64;
        if let Some(rx) = &mut self.consumer_a {
            drained += self
                .history_a
                .drain_with_freeze(rx, &mut self.scratch_a, freeze_right);
        }
        if let Some(rx) = &mut self.consumer_b {
            drained += self
                .history_b
                .drain_with_freeze(rx, &mut self.scratch_b, freeze_right);
        }
        drained
    }

    fn recompute_display(&mut self) {
        let span = self.timebase.window_span_s();
        let post_trigger = self.timebase.post_trigger_s();
        let (trig_hist, trig_ch) = match self.trigger.channel {
            ScopeChannel::A => (&self.history_a, self.ch_a),
            ScopeChannel::B => (&self.history_b, self.ch_b),
        };

        let dc_est = if trig_ch.coupling == Coupling::Ac
            && let Some(last) = trig_hist.last()
        {
            window_dc_mean(trig_hist, (last.t - span).max(0.0), last.t)
        } else {
            0.0
        };

        let found_trig = if trig_ch.coupling == Coupling::Gnd {
            None
        } else {
            find_edge_trigger(
                trig_hist,
                self.trigger.slope,
                self.trigger.level_v,
                dc_est,
                post_trigger,
            )
        };

        let mut triggered = false;
        let mut trigger_time_s = None;

        let (t_left, t_right) = match self.trigger.mode {
            TriggerMode::Auto => {
                if let Some(t_trig) = found_trig {
                    triggered = true;
                    trigger_time_s = Some(t_trig);
                    let right = t_trig + post_trigger;
                    (right - span, right)
                } else {
                    let latest = self
                        .history_a
                        .last()
                        .map(|s| s.t)
                        .into_iter()
                        .chain(self.history_b.last().map(|s| s.t))
                        .fold(f64::NEG_INFINITY, f64::max);
                    if latest.is_finite() {
                        let right = latest.max(span);
                        (right - span, right)
                    } else {
                        (0.0, span)
                    }
                }
            }
            TriggerMode::Normal => {
                if let Some(t_trig) = found_trig {
                    triggered = true;
                    trigger_time_s = Some(t_trig);
                    let right = t_trig + post_trigger;
                    let win = (right - span, right);
                    self.held_window = Some(win);
                    self.held_trigger_time_s = Some(t_trig);
                    win
                } else if let Some(win) = self.held_window {
                    trigger_time_s = self.held_trigger_time_s;
                    win
                } else {
                    (0.0, span)
                }
            }
            TriggerMode::Single => {
                if self.trigger.single_armed {
                    if let Some(t_trig) = found_trig {
                        triggered = true;
                        trigger_time_s = Some(t_trig);
                        let right = t_trig + post_trigger;
                        let win = (right - span, right);
                        self.held_window = Some(win);
                        self.held_trigger_time_s = Some(t_trig);
                        self.trigger.single_armed = false;
                        win
                    } else if let Some(win) = self.held_window {
                        trigger_time_s = self.held_trigger_time_s;
                        win
                    } else {
                        (0.0, span)
                    }
                } else if let Some(win) = self.held_window {
                    triggered = true;
                    trigger_time_s = self.held_trigger_time_s;
                    win
                } else {
                    (0.0, span)
                }
            }
        };

        self.window_t_left = t_left;
        self.window_t_right = t_right;

        let mean_a = if self.ch_a.coupling == Coupling::Ac {
            window_dc_mean(&self.history_a, t_left, t_right)
        } else {
            0.0
        };
        let mean_b = if self.ch_b.coupling == Coupling::Ac {
            window_dc_mean(&self.history_b, t_left, t_right)
        } else {
            0.0
        };

        if self.ch_a.enabled {
            populate_columns(
                &self.history_a,
                t_left,
                t_right,
                self.ch_a.coupling,
                mean_a,
                &mut self.columns_a,
            );
        } else {
            for b in self.columns_a.iter_mut() {
                b.reset();
            }
        }
        if self.ch_b.enabled {
            populate_columns(
                &self.history_b,
                t_left,
                t_right,
                self.ch_b.coupling,
                mean_b,
                &mut self.columns_b,
            );
        } else {
            for b in self.columns_b.iter_mut() {
                b.reset();
            }
        }

        let ch_a_readout = if self.ch_a.enabled {
            compute_channel_readout(
                &self.history_a,
                t_left,
                t_right,
                self.ch_a.coupling,
                mean_a,
                &mut self.scratch_a,
            )
        } else {
            ChannelReadout::default()
        };
        let ch_b_readout = if self.ch_b.enabled {
            compute_channel_readout(
                &self.history_b,
                t_left,
                t_right,
                self.ch_b.coupling,
                mean_b,
                &mut self.scratch_b,
            )
        } else {
            ChannelReadout::default()
        };

        let cursors =
            self.compute_cursor_readout(t_left, span, (self.ch_a, mean_a), (self.ch_b, mean_b));
        self.measurements = ScopeMeasurements {
            ch_a: ch_a_readout,
            ch_b: ch_b_readout,
            cursors,
            triggered,
            trigger_time_s,
        };
    }

    fn compute_cursor_readout(
        &self,
        t_left: f64,
        span: f64,
        a: (ChannelSettings, f64),
        b: (ChannelSettings, f64),
    ) -> CursorReadout {
        let frac1 = (self.cursors.t1_div / GRID_DIVS_X as f64).clamp(0.0, 1.0);
        let frac2 = (self.cursors.t2_div / GRID_DIVS_X as f64).clamp(0.0, 1.0);
        let t1_s = t_left + frac1 * span;
        let t2_s = t_left + frac2 * span;
        let sample_ch = |history: &ChannelHistory, ch: ChannelSettings, mean: f64, t: f64| {
            if !ch.enabled {
                return None;
            }
            match ch.coupling {
                Coupling::Gnd => Some(0.0),
                Coupling::Ac => history.interpolate_at(t).map(|v| v - mean),
                Coupling::Dc => history.interpolate_at(t),
            }
        };
        let va1 = sample_ch(&self.history_a, a.0, a.1, t1_s);
        let va2 = sample_ch(&self.history_a, a.0, a.1, t2_s);
        let vb1 = sample_ch(&self.history_b, b.0, b.1, t1_s);
        let vb2 = sample_ch(&self.history_b, b.0, b.1, t2_s);
        CursorReadout {
            t1_s: Some(t1_s),
            t2_s: Some(t2_s),
            dt_s: Some(t2_s - t1_s),
            va1,
            va2,
            dva: va1.zip(va2).map(|(v1, v2)| v2 - v1),
            vb1,
            vb2,
            dvb: vb1.zip(vb2).map(|(v1, v2)| v2 - v1),
        }
    }
}

// ---- Test allocation scope (shares global allocator with widgets::text_field) ---------------

fn run_scope_omnia<R>(scope: Option<&dyn InstrumentPaintScope>, f: impl FnOnce() -> R) -> R {
    match scope {
        Some(s) => {
            let mut out = None;
            let mut f = Some(f);
            s.omnia(&mut || {
                if let Some(f) = f.take() {
                    out = Some(f());
                }
            });
            out.expect("InstrumentPaintScope::omnia must execute its closure")
        }
        None => f(),
    }
}

fn run_scope_gpui<R>(scope: Option<&dyn InstrumentPaintScope>, f: impl FnOnce() -> R) -> R {
    match scope {
        Some(s) => {
            let mut out = None;
            let mut f = Some(f);
            s.gpui(&mut || {
                if let Some(f) = f.take() {
                    out = Some(f());
                }
            });
            out.expect("InstrumentPaintScope::gpui must execute its closure")
        }
        None => f(),
    }
}

#[inline]
fn paint_quad_scoped(
    scope: Option<&dyn InstrumentPaintScope>,
    window: &mut Window,
    quad: gpui::PaintQuad,
) {
    run_scope_gpui(scope, || window.paint_quad(quad));
}

fn scope_paint<T>(
    phase: usize,
    scope: Option<&dyn InstrumentPaintScope>,
    body: impl FnOnce() -> T,
) -> T {
    run_scope_omnia(scope, || {
        #[cfg(test)]
        {
            let before = crate::widgets::text_field::tests::alloc_count();
            let out = crate::widgets::text_field::tests::with_paint_scope(body);
            phase_stats::record(
                phase,
                crate::widgets::text_field::tests::alloc_count() - before,
            );
            out
        }
        #[cfg(not(test))]
        {
            let _ = phase;
            body()
        }
    })
}

#[cfg(test)]
mod phase_stats {
    use std::cell::Cell;

    thread_local! {
        static PHASE_ALLOCS: [Cell<usize>; 4] =
            const { [Cell::new(0), Cell::new(0), Cell::new(0), Cell::new(0)] };
    }

    pub fn record(phase: usize, delta: usize) {
        PHASE_ALLOCS.with(|p| p[phase].set(p[phase].get() + delta));
    }

    pub fn get() -> [usize; 4] {
        PHASE_ALLOCS.with(|p| [p[0].get(), p[1].get(), p[2].get(), p[3].get()])
    }

    pub fn reset() {
        PHASE_ALLOCS.with(|p| {
            for c in p.iter() {
                c.set(0);
            }
        });
    }
}

// ---- Cached Source Code Pro glyph lines for zero-allocation readout & table painting ------

const EXTRA_CHARS: &[char] = &['—', '·', 'µ', 'Δ', '−', 'Ω', '↑', '↓'];

struct ScopeGlyphCache {
    ascii: Vec<ShapedLine>,
    extra: Vec<ShapedLine>,
    advance: Pixels,
    ascent: Pixels,
    descent: Pixels,
    font_size: Pixels,
}

impl ScopeGlyphCache {
    fn new(font_size: Pixels, window: &Window) -> Self {
        let scp = font("Source Code Pro");
        let text_system = window.text_system();
        let dummy_color = Hsla::default();
        let shape_char = |ch: char| {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            let text: SharedString = s.to_owned().into();
            let run = TextRun {
                len: text.len(),
                font: scp.clone(),
                color: dummy_color,
                ..Default::default()
            };
            text_system.shape_line(text, font_size, &[run], None)
        };
        let mut ascii = Vec::with_capacity(95);
        for code in 0x20u8..=0x7Eu8 {
            ascii.push(shape_char(code as char));
        }
        let mut extra = Vec::with_capacity(EXTRA_CHARS.len());
        for &ch in EXTRA_CHARS {
            extra.push(shape_char(ch));
        }
        let zero = &ascii[(b'0' - 0x20) as usize];
        Self {
            advance: zero.width(),
            ascent: zero.ascent,
            descent: zero.descent,
            font_size,
            ascii,
            extra,
        }
    }

    #[inline]
    fn line_for(&self, ch: char) -> Option<&ShapedLine> {
        if ch.is_ascii() {
            let b = ch as u8;
            if (0x20..=0x7E).contains(&b) {
                return self.ascii.get((b - 0x20) as usize);
            }
        }
        EXTRA_CHARS
            .iter()
            .position(|&c| c == ch)
            .and_then(|idx| self.extra.get(idx))
    }

    #[inline]
    fn paint_str(
        &self,
        origin: Point<Pixels>,
        text: &str,
        color: Hsla,
        scope: Option<&dyn InstrumentPaintScope>,
        window: &mut Window,
    ) {
        let mut x = origin.x;
        let y = origin.y;
        for ch in text.chars() {
            if let Some(line) = self.line_for(ch) {
                for run in &line.runs {
                    for glyph in &run.glyphs {
                        run_scope_gpui(scope, || {
                            let _ = window.paint_glyph(
                                point(x, y) + glyph.position,
                                run.font_id,
                                glyph.id,
                                self.font_size,
                                color,
                            );
                        });
                    }
                }
            }
            x += self.advance;
        }
    }
}

// ---- Stack-only formatting helpers (zero heap allocations) --------------------------------

fn format_si_time<const N: usize>(buf: &mut FixedText<N>, seconds: Option<f64>) {
    let Some(s) = seconds.filter(|v| v.is_finite()) else {
        let _ = buf.write_str("—");
        return;
    };
    let clean = if s.abs() < 1e-15 { 0.0 } else { s };
    let abs = clean.abs();
    if abs >= 1.0 || abs == 0.0 {
        let _ = write!(buf, "{clean:.3} s");
    } else if abs >= 1e-3 {
        let _ = write!(buf, "{:.3} ms", clean * 1e3);
    } else if abs >= 1e-6 {
        let _ = write!(buf, "{:.2} µs", clean * 1e6);
    } else {
        let _ = write!(buf, "{:.1} ns", clean * 1e9);
    }
}

fn format_si_freq<const N: usize>(buf: &mut FixedText<N>, hz: Option<f64>) {
    let Some(f) = hz.filter(|v| v.is_finite() && *v > 0.0) else {
        let _ = buf.write_str("—");
        return;
    };
    if f >= 1e6 {
        let _ = write!(buf, "{:.3} MHz", f * 1e-6);
    } else if f >= 1e3 {
        let _ = write!(buf, "{:.2} kHz", f * 1e-3);
    } else {
        let _ = write!(buf, "{f:.2} Hz");
    }
}

fn format_voltage<const N: usize>(buf: &mut FixedText<N>, volts: Option<f64>) {
    let Some(v) = volts.filter(|v| v.is_finite()) else {
        let _ = buf.write_str("—");
        return;
    };
    let clean = if v.abs() < 1e-12 { 0.0 } else { v };
    let abs = clean.abs();
    if abs >= 1.0 || abs == 0.0 {
        let _ = write!(buf, "{clean:.3} V");
    } else if abs >= 1e-3 {
        let _ = write!(buf, "{:.1} mV", clean * 1e3);
    } else {
        let _ = write!(buf, "{:.1} µV", clean * 1e6);
    }
}

fn format_vpp<const N: usize>(buf: &mut FixedText<N>, volts: Option<f64>) {
    let Some(v) = volts.filter(|v| v.is_finite()) else {
        let _ = buf.write_str("—");
        return;
    };
    let clean = if v < 1e-12 { 0.0 } else { v };
    if clean >= 1.0 || clean == 0.0 {
        let _ = write!(buf, "{clean:.3} Vpp");
    } else if clean >= 1e-3 {
        let _ = write!(buf, "{:.1} mVpp", clean * 1e3);
    } else {
        let _ = write!(buf, "{:.1} µVpp", clean * 1e6);
    }
}

fn format_trigger_level(level_v: f64) -> SharedString {
    let clean = if level_v.abs() < 1e-12 { 0.0 } else { level_v };
    if clean.abs() >= 1.0 || clean == 0.0 {
        format!("{clean:.2} V").into()
    } else {
        format!("{:.0} mV", clean * 1e3).into()
    }
}

fn format_div_offset(divs: f64) -> SharedString {
    let clean = if divs.abs() < 1e-9 { 0.0 } else { divs };
    if clean == 0.0 {
        SharedString::new_static("0 div")
    } else {
        format!("{clean:+.1} div").into()
    }
}

fn color_alpha(rgba: Rgba, alpha_scale: f32) -> Hsla {
    let mut c = rgba;
    c.a = (c.a * alpha_scale).clamp(0.0, 1.0);
    theme::color(c)
}

// ---- Custom Element: Top Readout & Status Strip --------------------------------------------

struct ScopeHeaderStripElement {
    state: Rc<RefCell<ScopeState>>,
    theme: &'static Theme,
    cache: Rc<ScopeGlyphCache>,
    paint_scope: Option<Rc<dyn InstrumentPaintScope>>,
}

impl Element for ScopeHeaderStripElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let scope = self.paint_scope.as_deref();
        scope_paint(1, scope, || {
            let mut style = Style::default();
            style.size.width = relative(1.0).into();
            style.size.height = px(20.0).into();
            (
                run_scope_gpui(scope, || window.request_layout(style, [], cx)),
                (),
            )
        })
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        scope_paint(2, self.paint_scope.as_deref(), || {})
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        let scope = self.paint_scope.as_deref();
        window.paint_layer(|window| {
            scope_paint(3, scope, || {
                let st = self.state.borrow();
                let m = &st.measurements;
                let baseline_y = bounds.origin.y
                    + (bounds.size.height - self.cache.ascent - self.cache.descent) * 0.5
                    + self.cache.ascent;
                let dot_y = bounds.origin.y + (bounds.size.height - px(7.0)) * 0.5;
                let mut x = bounds.origin.x + px(2.0);

                // Channel A indicator dot + Vpp / freq
                paint_quad_scoped(
                    scope,
                    window,
                    fill(
                        Bounds::new(point(x, dot_y), size(px(7.0), px(7.0))),
                        theme::color(self.theme.probe_a),
                    ),
                );
                x += px(11.0);
                let mut buf = FixedText::<48>::new();
                let _ = write!(buf, "A ");
                format_vpp(&mut buf, m.ch_a.vpp);
                let _ = write!(buf, " · ");
                format_si_freq(&mut buf, m.ch_a.freq_hz);
                self.cache.paint_str(
                    point(x, baseline_y),
                    buf.as_str(),
                    theme::color(self.theme.text_primary),
                    scope,
                    window,
                );
                x += self.cache.advance * buf.as_str().chars().count() as f32 + px(14.0);

                // Channel B indicator dot + Vpp / freq
                paint_quad_scoped(
                    scope,
                    window,
                    fill(
                        Bounds::new(point(x, dot_y), size(px(7.0), px(7.0))),
                        theme::color(self.theme.probe_b),
                    ),
                );
                x += px(11.0);
                let mut buf_b = FixedText::<48>::new();
                let _ = write!(buf_b, "B ");
                format_vpp(&mut buf_b, m.ch_b.vpp);
                let _ = write!(buf_b, " · ");
                format_si_freq(&mut buf_b, m.ch_b.freq_hz);
                self.cache.paint_str(
                    point(x, baseline_y),
                    buf_b.as_str(),
                    theme::color(self.theme.text_primary),
                    scope,
                    window,
                );

                // Right-aligned live/trigger/stale status badge
                let (status_text, dot_color) = if st.stale {
                    (
                        "Stale — schematic changed",
                        theme::color(self.theme.mark_conflict),
                    )
                } else if st.streaming {
                    if m.triggered {
                        ("TRIG", theme::color(self.theme.accent_mint))
                    } else {
                        match st.trigger.mode {
                            TriggerMode::Auto => ("AUTO", theme::color(self.theme.probe_a)),
                            TriggerMode::Normal => ("WAIT", theme::color(self.theme.mark_conflict)),
                            TriggerMode::Single => {
                                if st.trigger.single_armed {
                                    ("ARMED", theme::color(self.theme.mark_conflict))
                                } else {
                                    ("HOLD", theme::color(self.theme.text_secondary))
                                }
                            }
                        }
                    }
                } else if m.triggered {
                    ("HOLD", theme::color(self.theme.text_secondary))
                } else {
                    ("IDLE", theme::color(self.theme.text_secondary))
                };

                let text_w = self.cache.advance * status_text.chars().count() as f32;
                let text_x = bounds.right() - text_w - px(2.0);
                paint_quad_scoped(
                    scope,
                    window,
                    fill(
                        Bounds::new(
                            point(text_x - px(10.0), dot_y + px(0.5)),
                            size(px(6.0), px(6.0)),
                        ),
                        dot_color,
                    ),
                );
                self.cache.paint_str(
                    point(text_x, baseline_y),
                    status_text,
                    theme::color(self.theme.text_primary),
                    scope,
                    window,
                );
            });
        });
    }
}

// ---- Custom Element: Waveform Screen -------------------------------------------------------

struct ScopeScreenElement {
    state: Rc<RefCell<ScopeState>>,
    theme: &'static Theme,
    label_cache: Rc<ScopeGlyphCache>,
    paints: Rc<Cell<u64>>,
    paint_scope: Option<Rc<dyn InstrumentPaintScope>>,
}

impl Element for ScopeScreenElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let scope = self.paint_scope.as_deref();
        scope_paint(1, scope, || {
            let mut style = Style::default();
            style.size.width = relative(1.0).into();
            style.size.height = relative(1.0).into();
            (
                run_scope_gpui(scope, || window.request_layout(style, [], cx)),
                (),
            )
        })
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        scope_paint(2, self.paint_scope.as_deref(), || {})
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        self.paints.set(self.paints.get() + 1);
        let sf = window.scale_factor();
        let state = self.state.borrow();
        let plot_logical = Bounds {
            origin: bounds.origin
                + point(px(SCREEN_PADDING_PX as f32), px(SCREEN_PADDING_PX as f32)),
            size: size(
                (bounds.size.width - px((SCREEN_PADDING_PX * 2.0) as f32)).max(px(0.0)),
                (bounds.size.height - px((SCREEN_PADDING_PX * 2.0) as f32)).max(px(0.0)),
            ),
        };
        state.plot_bounds.set(Some(plot_logical));

        let theme = self.theme;
        let label_cache = &self.label_cache;
        let scope = self.paint_scope.as_deref();
        window.paint_layer(|window| {
            scope_paint(3, scope, || {
                paint_scope_screen(bounds, sf, theme, &state, label_cache, scope, window);
            });
        });
    }
}

fn paint_scope_screen(
    bounds: Bounds<Pixels>,
    scale_factor: f32,
    theme: &'static Theme,
    state: &ScopeState,
    label_cache: &ScopeGlyphCache,
    paint_scope: Option<&dyn InstrumentPaintScope>,
    window: &mut Window,
) {
    if !scale_factor.is_finite() || scale_factor <= 0.0 {
        return;
    }
    let left_dev = round_device(to_device(f64::from(bounds.origin.x), scale_factor));
    let top_dev = round_device(to_device(f64::from(bounds.origin.y), scale_factor));
    let right_dev = round_device(to_device(f64::from(bounds.right()), scale_factor));
    let bottom_dev = round_device(to_device(f64::from(bounds.bottom()), scale_factor));
    if right_dev <= left_dev || bottom_dev <= top_dev {
        return;
    }
    let width_dev = (right_dev - left_dev) as u32;
    let height_dev = (bottom_dev - top_dev) as u32;

    paint_quad_scoped(
        paint_scope,
        window,
        fill(
            device_rect(left_dev, top_dev, width_dev, height_dev, scale_factor),
            theme::color(theme.instrument_screen),
        ),
    );

    let inset_dev = round_device(to_device(SCREEN_PADDING_PX, scale_factor)).max(0.0);
    let plot_left = left_dev + inset_dev;
    let plot_top = top_dev + inset_dev;
    let plot_right = (right_dev - inset_dev).max(plot_left);
    let plot_bottom = (bottom_dev - inset_dev).max(plot_top);
    let plot_w = plot_right - plot_left;
    let plot_h = plot_bottom - plot_top;
    if plot_w < 1.0 || plot_h < 1.0 {
        return;
    }
    let plot_w_u32 = plot_w as u32;
    let plot_h_u32 = plot_h as u32;

    let line_dev = stroke_device_px(1.0, scale_factor);
    let minor_color = color_alpha(theme.stage_tag_text, GRATICULE_MINOR_ALPHA);
    let axis_color = color_alpha(theme.stage_tag_text, GRATICULE_AXIS_ALPHA);

    for d in 1..GRID_DIVS_X {
        let x = round_device(plot_left + plot_w * (d as f64 / GRID_DIVS_X as f64));
        let col = if d == GRID_DIVS_X / 2 {
            axis_color
        } else {
            minor_color
        };
        paint_quad_scoped(
            paint_scope,
            window,
            fill(
                device_rect(x, plot_top, line_dev, plot_h_u32, scale_factor),
                col,
            ),
        );
    }
    for d in 1..GRID_DIVS_Y {
        let y = round_device(plot_top + plot_h * (d as f64 / GRID_DIVS_Y as f64));
        let col = if d == GRID_DIVS_Y / 2 {
            axis_color
        } else {
            minor_color
        };
        paint_quad_scoped(
            paint_scope,
            window,
            fill(
                device_rect(plot_left, y, plot_w_u32, line_dev, scale_factor),
                col,
            ),
        );
    }

    // Center axis sub-division ticks (5 ticks per division).
    let tick_len_dev = stroke_device_px(4.0, scale_factor);
    let mid_y_tick = round_device(plot_top + plot_h * 0.5 - f64::from(tick_len_dev) * 0.5);
    for t in 0..=(GRID_DIVS_X * 5) {
        let x = round_device(plot_left + plot_w * (t as f64 / (GRID_DIVS_X * 5) as f64));
        paint_quad_scoped(
            paint_scope,
            window,
            fill(
                device_rect(x, mid_y_tick, line_dev, tick_len_dev, scale_factor),
                axis_color,
            ),
        );
    }
    let mid_x_tick = round_device(plot_left + plot_w * 0.5 - f64::from(tick_len_dev) * 0.5);
    for t in 0..=(GRID_DIVS_Y * 5) {
        let y = round_device(plot_top + plot_h * (t as f64 / (GRID_DIVS_Y * 5) as f64));
        paint_quad_scoped(
            paint_scope,
            window,
            fill(
                device_rect(mid_x_tick, y, tick_len_dev, line_dev, scale_factor),
                axis_color,
            ),
        );
    }

    // Trigger level indicator line + left-edge tick
    let (trig_ch, trig_rgba) = match state.trigger.channel {
        ScopeChannel::A => (state.ch_a, theme.probe_a),
        ScopeChannel::B => (state.ch_b, theme.probe_b),
    };
    let trig_y_div = state.trigger.level_v / trig_ch.volts_per_div() + trig_ch.offset_divs;
    let trig_y_norm = 0.5 - trig_y_div / GRID_DIVS_Y as f64;
    if (0.0..=1.0).contains(&trig_y_norm) {
        let ty = round_device(plot_top + trig_y_norm * plot_h);
        paint_quad_scoped(
            paint_scope,
            window,
            fill(
                device_rect(
                    plot_left,
                    ty,
                    stroke_device_px(8.0, scale_factor),
                    stroke_device_px(2.0, scale_factor),
                    scale_factor,
                ),
                theme::color(trig_rgba),
            ),
        );
        paint_quad_scoped(
            paint_scope,
            window,
            fill(
                device_rect(plot_left, ty, plot_w_u32, line_dev, scale_factor),
                color_alpha(trig_rgba, TRIGGER_LINE_ALPHA),
            ),
        );
    }

    // Channel A & Channel B waveform traces
    let stroke_dev = stroke_device_px(TRACE_STROKE_PX, scale_factor);
    let paint_channel =
        |columns: &[ColumnBucket], ch: ChannelSettings, color: Hsla, window: &mut Window| {
            if !ch.enabled || columns.is_empty() {
                return;
            }
            let v_per_div = ch.volts_per_div();
            let max_y_dev = (plot_bottom - f64::from(stroke_dev)).max(plot_top);
            let y_of = |volts: f64| -> f64 {
                let divs = volts / v_per_div + ch.offset_divs;
                let norm = 0.5 - divs / GRID_DIVS_Y as f64;
                round_device(plot_top + norm * plot_h).clamp(plot_top, max_y_dev)
            };
            let col_step = plot_w / columns.len() as f64;
            let mut prev_last_y: Option<f64> = None;
            for (idx, bucket) in columns.iter().enumerate() {
                if !bucket.has_data {
                    prev_last_y = None;
                    continue;
                }
                let x0 = round_device(plot_left + col_step * idx as f64);
                let x1 = round_device(plot_left + col_step * (idx + 1) as f64);
                let col_w = ((x1 - x0) as u32).max(1);
                let mut y_min = y_of(bucket.max_y);
                let mut y_max = y_of(bucket.min_y);
                if let Some(prev_y) = prev_last_y {
                    let first_y = y_of(bucket.first_y);
                    y_min = y_min.min(prev_y).min(first_y);
                    y_max = y_max.max(prev_y).max(first_y);
                }
                let span = ((y_max - y_min) as u32)
                    .saturating_add(stroke_dev)
                    .max(stroke_dev);
                paint_quad_scoped(
                    paint_scope,
                    window,
                    fill(device_rect(x0, y_min, col_w, span, scale_factor), color),
                );
                prev_last_y = Some(y_of(bucket.last_y));
            }
        };

    paint_channel(
        &state.columns_b,
        state.ch_b,
        theme::color(theme.probe_b),
        window,
    );
    paint_channel(
        &state.columns_a,
        state.ch_a,
        theme::color(theme.probe_a),
        window,
    );

    // Measurement cursors T1 & T2
    let mut paint_cursor = |div_pos: f64, label: &str, rgba: Rgba| {
        let frac = (div_pos / GRID_DIVS_X as f64).clamp(0.0, 1.0);
        let cx_dev = round_device(plot_left + frac * plot_w);
        let dash_h = stroke_device_px(4.0, scale_factor);
        let gap_h = stroke_device_px(3.0, scale_factor);
        let step_h = f64::from(dash_h + gap_h);
        let line_col = color_alpha(rgba, CURSOR_LINE_ALPHA);
        let mut y = plot_top;
        while y < plot_bottom {
            let h = ((plot_bottom - y) as u32).min(dash_h).max(1);
            paint_quad_scoped(
                paint_scope,
                window,
                fill(device_rect(cx_dev, y, line_dev, h, scale_factor), line_col),
            );
            y += step_h;
        }
        // Top flag badge
        let flag_w = stroke_device_px(10.0, scale_factor);
        let flag_h = stroke_device_px(7.0, scale_factor);
        let flag_x =
            (cx_dev - f64::from(flag_w) * 0.5).clamp(plot_left, plot_right - f64::from(flag_w));
        paint_quad_scoped(
            paint_scope,
            window,
            fill(
                device_rect(flag_x, plot_top, flag_w, flag_h, scale_factor),
                theme::color(rgba),
            ),
        );
        let label_x = bounds.origin.x
            + px(((cx_dev - left_dev) / f64::from(scale_factor)) as f32 + 5.0)
                .min(bounds.size.width - px(16.0));
        let label_y = bounds.origin.y + px(SCREEN_PADDING_PX as f32 + 12.0);
        label_cache.paint_str(
            point(label_x, label_y),
            label,
            theme::color(rgba),
            paint_scope,
            window,
        );
    };

    paint_cursor(state.cursors.t1_div, "1", theme.mark_conflict);
    paint_cursor(state.cursors.t2_div, "2", theme.stage_select_halo);

    // Channel badges on left edge
    if state.ch_a.enabled {
        label_cache.paint_str(
            point(
                bounds.origin.x + px(SCREEN_PADDING_PX as f32 + 4.0),
                bounds.origin.y + px(SCREEN_PADDING_PX as f32 + 14.0),
            ),
            "A",
            theme::color(theme.probe_a),
            paint_scope,
            window,
        );
    }
    if state.ch_b.enabled {
        label_cache.paint_str(
            point(
                bounds.origin.x + px(SCREEN_PADDING_PX as f32 + 4.0),
                bounds.bottom() - px(SCREEN_PADDING_PX as f32 + 6.0),
            ),
            "B",
            theme::color(theme.probe_b),
            paint_scope,
            window,
        );
    }
}

// ---- Custom Element: Cursor Measurement Table ----------------------------------------------

struct ScopeCursorTableElement {
    state: Rc<RefCell<ScopeState>>,
    theme: &'static Theme,
    cache: Rc<ScopeGlyphCache>,
    paint_scope: Option<Rc<dyn InstrumentPaintScope>>,
}

impl Element for ScopeCursorTableElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let scope = self.paint_scope.as_deref();
        scope_paint(1, scope, || {
            let mut style = Style::default();
            style.size.width = relative(1.0).into();
            style.size.height = relative(1.0).into();
            (
                run_scope_gpui(scope, || window.request_layout(style, [], cx)),
                (),
            )
        })
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        scope_paint(2, self.paint_scope.as_deref(), || {})
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        let scope = self.paint_scope.as_deref();
        window.paint_layer(|window| {
            scope_paint(3, scope, || {
                let st = self.state.borrow();
                let c = &st.measurements.cursors;
                let primary = theme::color(self.theme.text_primary);
                let ch_a_col = theme::color(self.theme.probe_a);
                let ch_b_col = theme::color(self.theme.probe_b);

                let cols = [
                    bounds.origin.x + px(10.0),
                    bounds.origin.x + px(72.0),
                    bounds.origin.x + px(180.0),
                    bounds.origin.x + px(288.0),
                ];
                let row_h = px(15.0);
                let top_y = bounds.origin.y + px(5.0) + self.cache.ascent;

                let swatch_size = px(6.0);
                let swatch_y = top_y - self.cache.ascent
                    + (self.cache.ascent + self.cache.descent - swatch_size) * 0.5;
                let swatch_offset = px(10.0);

                // Header row (note: `text/primary` on `bg/inset` satisfies 4.5:1 in both themes).
                self.cache
                    .paint_str(point(cols[1], top_y), "Time", primary, scope, window);
                paint_quad_scoped(
                    scope,
                    window,
                    fill(
                        Bounds::new(point(cols[2], swatch_y), size(swatch_size, swatch_size)),
                        ch_a_col,
                    ),
                );
                self.cache.paint_str(
                    point(cols[2] + swatch_offset, top_y),
                    "Channel A",
                    primary,
                    scope,
                    window,
                );
                paint_quad_scoped(
                    scope,
                    window,
                    fill(
                        Bounds::new(point(cols[3], swatch_y), size(swatch_size, swatch_size)),
                        ch_b_col,
                    ),
                );
                self.cache.paint_str(
                    point(cols[3] + swatch_offset, top_y),
                    "Channel B",
                    primary,
                    scope,
                    window,
                );

                let paint_row = |row_idx: usize,
                                 label: &str,
                                 t_val: Option<f64>,
                                 va: Option<f64>,
                                 vb: Option<f64>,
                                 window: &mut Window| {
                    let y = top_y + row_h * row_idx as f32;
                    self.cache
                        .paint_str(point(cols[0], y), label, primary, scope, window);

                    let mut tb = FixedText::<32>::new();
                    format_si_time(&mut tb, t_val);
                    self.cache
                        .paint_str(point(cols[1], y), tb.as_str(), primary, scope, window);

                    let mut ab = FixedText::<32>::new();
                    format_voltage(&mut ab, va);
                    self.cache
                        .paint_str(point(cols[2], y), ab.as_str(), primary, scope, window);

                    let mut bb = FixedText::<32>::new();
                    format_voltage(&mut bb, vb);
                    self.cache
                        .paint_str(point(cols[3], y), bb.as_str(), primary, scope, window);
                };

                paint_row(1, "T1", c.t1_s, c.va1, c.vb1, window);
                paint_row(2, "T2", c.t2_s, c.va2, c.vb2, window);
                paint_row(3, "T2−T1", c.dt_s, c.dva, c.dvb, window);
            });
        });
    }
}

// ---- OscilloscopeView ----------------------------------------------------------------------

/// Floating 2-channel Oscilloscope (`XSC1`, `576×468`, `S3.3`).
pub struct OscilloscopeView {
    state: Rc<RefCell<ScopeState>>,
    theme: &'static Theme,
    theme_observer: ThemeObserver,
    rate: InstrumentRate,
    glyph_cache: Option<Rc<ScopeGlyphCache>>,
    screen_label_cache: Option<Rc<ScopeGlyphCache>>,
    dragging_cursor: Option<CursorId>,

    //Cached UI strings so steady-state 60 Hz renders never allocate `String`s.
    x_pos_label: SharedString,
    ch_a_offset_label: SharedString,
    ch_b_offset_label: SharedString,
    trig_level_label: SharedString,

    // Frame scheduler state (`SK8`, `B8`, `SINV9`).
    tick: u64,
    pending_tick: bool,
    schedule_gen: u64,
    scheduled: Rc<Cell<bool>>,
    renders: u64,
    paints: Rc<Cell<u64>>,
    paint_scope: Option<Rc<dyn InstrumentPaintScope>>,
}

impl OscilloscopeView {
    /// Creates an idle oscilloscope view themed with `theme`.
    pub fn new(theme: &'static Theme) -> Self {
        let state = ScopeState::new();
        let x_pos_label = format_div_offset(state.timebase.x_pos_divs);
        let ch_a_offset_label = format_div_offset(state.ch_a.offset_divs);
        let ch_b_offset_label = format_div_offset(state.ch_b.offset_divs);
        let trig_level_label = format_trigger_level(state.trigger.level_v);
        Self {
            state: Rc::new(RefCell::new(state)),
            theme,
            theme_observer: ThemeObserver::default(),
            rate: InstrumentRate::Hz60,
            glyph_cache: None,
            screen_label_cache: None,
            dragging_cursor: None,
            x_pos_label,
            ch_a_offset_label,
            ch_b_offset_label,
            trig_level_label,
            tick: 0,
            pending_tick: false,
            schedule_gen: 0,
            scheduled: Rc::new(Cell::new(false)),
            renders: 0,
            paints: Rc::new(Cell::new(0)),
            paint_scope: None,
        }
    }

    /// Creates an oscilloscope view wired to live channel `SampleRingConsumer`s and
    /// ready to stream at `SK8` (`60 Hz`).
    pub fn with_channels(
        theme: &'static Theme,
        ch_a: Option<SampleRingConsumer>,
        ch_b: Option<SampleRingConsumer>,
    ) -> Self {
        let view = Self::new(theme);
        {
            let mut st = view.state.borrow_mut();
            st.streaming = ch_a.is_some() || ch_b.is_some();
            st.consumer_a = ch_a;
            st.consumer_b = ch_b;
        }
        view
    }

    /// Attaches new live simulation ring consumers, resets trace history, and starts `SK8`
    /// (`60 Hz`) streaming if either channel is `Some`.
    pub fn attach_channels(
        &mut self,
        ch_a: Option<SampleRingConsumer>,
        ch_b: Option<SampleRingConsumer>,
        cx: &mut Context<Self>,
    ) {
        let active = ch_a.is_some() || ch_b.is_some();
        {
            let mut st = self.state.borrow_mut();
            st.history_a.clear();
            st.history_b.clear();
            st.held_window = None;
            st.held_trigger_time_s = None;
            st.consumer_a = ch_a;
            st.consumer_b = ch_b;
            st.stale = false;
            st.streaming = active;
            st.recompute_display();
        }
        self.reset_scheduler();
        cx.notify();
    }

    /// Detaches and returns live ring consumers, stopping the `SK8` frame loop (`SB8`).
    /// Returning the consumers lets [`Workspace`] restore an interrupted live stream if the
    /// floating frame is reopened mid-run (`S3.6`).
    pub fn take_channels(
        &mut self,
        cx: &mut Context<Self>,
    ) -> (Option<SampleRingConsumer>, Option<SampleRingConsumer>) {
        let (ch_a, ch_b) = {
            let mut st = self.state.borrow_mut();
            st.streaming = false;
            (st.consumer_a.take(), st.consumer_b.take())
        };
        self.reset_scheduler();
        cx.notify();
        (ch_a, ch_b)
    }

    /// Detaches live ring consumers and stops the `SK8` frame loop (`SB8`).
    pub fn detach_channels(&mut self, cx: &mut Context<Self>) {
        let _ = self.take_channels(cx);
    }

    /// Starts or stops `SK8` (`60 Hz`) frame polling (`SB8` idle zero cost when false).
    pub fn set_streaming(&mut self, streaming: bool, cx: &mut Context<Self>) {
        let changed = {
            let mut st = self.state.borrow_mut();
            if st.streaming == streaming {
                false
            } else {
                st.streaming = streaming;
                true
            }
        };
        if changed {
            self.reset_scheduler();
            cx.notify();
        }
    }

    /// Marks displayed waveforms stale when the schematic changed (`SQ7`, `SD11`).
    pub fn set_stale(&mut self, stale: bool, cx: &mut Context<Self>) {
        let changed = {
            let mut st = self.state.borrow_mut();
            if st.stale == stale {
                false
            } else {
                st.stale = stale;
                true
            }
        };
        if changed {
            cx.notify();
        }
    }

    pub fn is_stale(&self) -> bool {
        self.state.borrow().stale
    }

    pub fn set_subtitle(&mut self, subtitle: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.state.borrow_mut().subtitle = subtitle.into();
        cx.notify();
    }

    pub fn set_theme(&mut self, theme: &'static Theme, cx: &mut Context<Self>) {
        if !std::ptr::eq(self.theme, theme) {
            self.theme = theme;
            cx.notify();
        }
    }

    pub fn theme(&self) -> &'static Theme {
        self.theme
    }

    pub fn set_rate(&mut self, rate: InstrumentRate, cx: &mut Context<Self>) {
        if self.rate != rate {
            self.rate = rate;
            self.reset_scheduler();
            cx.notify();
        }
    }

    pub fn set_paint_scope(&mut self, scope: Option<Rc<dyn InstrumentPaintScope>>) {
        self.paint_scope = scope;
    }

    pub fn rate(&self) -> InstrumentRate {
        self.rate
    }

    /// Loads static pre-recorded traces into the display buffers (e.g. completed `TRAN`
    /// results or golden fixtures) without scheduling background ticks.
    pub fn load_static_traces(&mut self, ch_a: &[Sample], ch_b: &[Sample], cx: &mut Context<Self>) {
        {
            let mut st = self.state.borrow_mut();
            st.history_a.clear();
            st.history_b.clear();
            st.held_window = None;
            st.held_trigger_time_s = None;
            st.consumer_a = None;
            st.consumer_b = None;
            st.streaming = false;
            for &s in ch_a {
                st.history_a.push(s);
            }
            for &s in ch_b {
                st.history_b.push(s);
            }
            st.recompute_display();
        }
        self.reset_scheduler();
        cx.notify();
    }

    /// Clears captured waveform history and measurements.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        {
            let mut st = self.state.borrow_mut();
            st.history_a.clear();
            st.history_b.clear();
            st.held_window = None;
            st.held_trigger_time_s = None;
            st.recompute_display();
        }
        cx.notify();
    }

    /// Drains any pending samples from attached rings and updates the display frame in place.
    /// Zero heap allocations (`SINV9`).
    pub fn drain_now(&mut self) -> u64 {
        let mut st = self.state.borrow_mut();
        let drained = st.drain_rings();
        if drained > 0 {
            st.recompute_display();
        }
        drained
    }

    pub fn measurements(&self) -> ScopeMeasurements {
        self.state.borrow().measurements
    }

    pub fn timebase(&self) -> TimebaseSettings {
        self.state.borrow().timebase
    }

    pub fn channel_settings(&self, ch: ScopeChannel) -> ChannelSettings {
        let st = self.state.borrow();
        match ch {
            ScopeChannel::A => st.ch_a,
            ScopeChannel::B => st.ch_b,
        }
    }

    pub fn trigger(&self) -> TriggerSettings {
        self.state.borrow().trigger
    }

    pub fn cursors(&self) -> CursorPositions {
        self.state.borrow().cursors
    }

    pub fn render_count(&self) -> u64 {
        self.renders
    }

    pub fn paint_count(&self) -> u64 {
        self.paints.get()
    }

    pub fn tick_count(&self) -> u64 {
        self.tick
    }

    pub fn consumed_counts(&self) -> (u64, u64) {
        let st = self.state.borrow();
        (st.history_a.total_consumed(), st.history_b.total_consumed())
    }

    pub fn dropped_counts(&self) -> (u64, u64) {
        let st = self.state.borrow();
        (st.history_a.dropped_count(), st.history_b.dropped_count())
    }

    // ---- Control mutators ----

    pub fn set_timebase_index(&mut self, idx: usize, cx: &mut Context<Self>) {
        let idx = idx.min(TIMEBASE_STEPS.len() - 1);
        let mut st = self.state.borrow_mut();
        if st.timebase.step_idx != idx {
            st.timebase.step_idx = idx;
            st.recompute_display();
            drop(st);
            cx.notify();
        }
    }

    pub fn step_timebase(&mut self, delta: isize, cx: &mut Context<Self>) {
        let cur = self.state.borrow().timebase.step_idx as isize;
        let next = (cur + delta).clamp(0, (TIMEBASE_STEPS.len() - 1) as isize) as usize;
        self.set_timebase_index(next, cx);
    }

    pub fn set_x_pos_divs(&mut self, divs: f64, cx: &mut Context<Self>) {
        let clamped = divs.clamp(X_POS_MIN_DIVS, X_POS_MAX_DIVS);
        let mut st = self.state.borrow_mut();
        if (st.timebase.x_pos_divs - clamped).abs() > 1e-9 {
            st.timebase.x_pos_divs = clamped;
            st.recompute_display();
            drop(st);
            self.x_pos_label = format_div_offset(clamped);
            cx.notify();
        }
    }

    pub fn step_x_pos(&mut self, delta_steps: i32, cx: &mut Context<Self>) {
        let cur = self.state.borrow().timebase.x_pos_divs;
        self.set_x_pos_divs(cur + f64::from(delta_steps) * POS_STEP_DIVS, cx);
    }

    pub fn set_channel_scale_index(
        &mut self,
        ch: ScopeChannel,
        idx: usize,
        cx: &mut Context<Self>,
    ) {
        let idx = idx.min(VOLT_DIV_STEPS.len() - 1);
        let mut st = self.state.borrow_mut();
        let target = match ch {
            ScopeChannel::A => &mut st.ch_a,
            ScopeChannel::B => &mut st.ch_b,
        };
        if target.volt_div_idx != idx {
            target.volt_div_idx = idx;
            st.recompute_display();
            drop(st);
            cx.notify();
        }
    }

    pub fn step_channel_scale(&mut self, ch: ScopeChannel, delta: isize, cx: &mut Context<Self>) {
        let cur = self.channel_settings(ch).volt_div_idx as isize;
        let next = (cur + delta).clamp(0, (VOLT_DIV_STEPS.len() - 1) as isize) as usize;
        self.set_channel_scale_index(ch, next, cx);
    }

    pub fn set_channel_offset_divs(&mut self, ch: ScopeChannel, divs: f64, cx: &mut Context<Self>) {
        let clamped = divs.clamp(Y_POS_MIN_DIVS, Y_POS_MAX_DIVS);
        let mut st = self.state.borrow_mut();
        let target = match ch {
            ScopeChannel::A => &mut st.ch_a,
            ScopeChannel::B => &mut st.ch_b,
        };
        if (target.offset_divs - clamped).abs() > 1e-9 {
            target.offset_divs = clamped;
            drop(st);
            let label = format_div_offset(clamped);
            match ch {
                ScopeChannel::A => self.ch_a_offset_label = label,
                ScopeChannel::B => self.ch_b_offset_label = label,
            }
            cx.notify();
        }
    }

    pub fn step_channel_offset(
        &mut self,
        ch: ScopeChannel,
        delta_steps: i32,
        cx: &mut Context<Self>,
    ) {
        let cur = self.channel_settings(ch).offset_divs;
        self.set_channel_offset_divs(ch, cur + f64::from(delta_steps) * POS_STEP_DIVS, cx);
    }

    pub fn set_channel_coupling(
        &mut self,
        ch: ScopeChannel,
        coupling: Coupling,
        cx: &mut Context<Self>,
    ) {
        let mut st = self.state.borrow_mut();
        let target = match ch {
            ScopeChannel::A => &mut st.ch_a,
            ScopeChannel::B => &mut st.ch_b,
        };
        if target.coupling != coupling {
            target.coupling = coupling;
            st.recompute_display();
            drop(st);
            cx.notify();
        }
    }

    pub fn set_channel_enabled(&mut self, ch: ScopeChannel, enabled: bool, cx: &mut Context<Self>) {
        let mut st = self.state.borrow_mut();
        let target = match ch {
            ScopeChannel::A => &mut st.ch_a,
            ScopeChannel::B => &mut st.ch_b,
        };
        if target.enabled != enabled {
            target.enabled = enabled;
            st.recompute_display();
            drop(st);
            cx.notify();
        }
    }

    pub fn set_trigger_channel(&mut self, ch: ScopeChannel, cx: &mut Context<Self>) {
        let mut st = self.state.borrow_mut();
        if st.trigger.channel != ch {
            st.trigger.channel = ch;
            st.recompute_display();
            drop(st);
            cx.notify();
        }
    }

    pub fn set_trigger_slope(&mut self, slope: TriggerSlope, cx: &mut Context<Self>) {
        let mut st = self.state.borrow_mut();
        if st.trigger.slope != slope {
            st.trigger.slope = slope;
            st.recompute_display();
            drop(st);
            cx.notify();
        }
    }

    pub fn set_trigger_level(&mut self, level_v: f64, cx: &mut Context<Self>) {
        if !level_v.is_finite() {
            return;
        }
        let clamped = level_v.clamp(-100.0, 100.0);
        let mut st = self.state.borrow_mut();
        if (st.trigger.level_v - clamped).abs() > 1e-12 {
            st.trigger.level_v = clamped;
            st.recompute_display();
            drop(st);
            self.trig_level_label = format_trigger_level(clamped);
            cx.notify();
        }
    }

    pub fn step_trigger_level(&mut self, delta_steps: i32, cx: &mut Context<Self>) {
        let (cur, v_per_div) = {
            let st = self.state.borrow();
            let ch = match st.trigger.channel {
                ScopeChannel::A => st.ch_a,
                ScopeChannel::B => st.ch_b,
            };
            (st.trigger.level_v, ch.volts_per_div())
        };
        let step = (v_per_div * 0.25).max(0.01);
        self.set_trigger_level(cur + f64::from(delta_steps) * step, cx);
    }

    pub fn set_trigger_mode(&mut self, mode: TriggerMode, cx: &mut Context<Self>) {
        let mut st = self.state.borrow_mut();
        if st.trigger.mode != mode {
            st.trigger.mode = mode;
            if mode == TriggerMode::Single {
                st.trigger.single_armed = true;
            }
            st.held_window = None;
            st.held_trigger_time_s = None;
            st.recompute_display();
            drop(st);
            cx.notify();
        }
    }

    pub fn rearm_single_trigger(&mut self, cx: &mut Context<Self>) {
        let mut st = self.state.borrow_mut();
        st.trigger.mode = TriggerMode::Single;
        st.trigger.single_armed = true;
        st.held_window = None;
        st.held_trigger_time_s = None;
        st.recompute_display();
        drop(st);
        cx.notify();
    }

    pub fn set_cursors(&mut self, t1_div: f64, t2_div: f64, cx: &mut Context<Self>) {
        let t1 = t1_div.clamp(0.0, GRID_DIVS_X as f64);
        let t2 = t2_div.clamp(0.0, GRID_DIVS_X as f64);
        let mut st = self.state.borrow_mut();
        if (st.cursors.t1_div - t1).abs() > 1e-9 || (st.cursors.t2_div - t2).abs() > 1e-9 {
            st.cursors.t1_div = t1;
            st.cursors.t2_div = t2;
            st.recompute_display();
            drop(st);
            cx.notify();
        }
    }

    pub fn reset_cursors(&mut self, cx: &mut Context<Self>) {
        let def = CursorPositions::default();
        self.set_cursors(def.t1_div, def.t2_div, cx);
    }

    fn reset_scheduler(&mut self) {
        self.pending_tick = false;
        self.schedule_gen = self.schedule_gen.wrapping_add(1);
        self.scheduled.set(false);
    }

    fn ensure_glyph_caches(&mut self, window: &Window) {
        if self.glyph_cache.is_none() {
            self.glyph_cache = Some(Rc::new(ScopeGlyphCache::new(px(READOUT_FONT_SIZE), window)));
        }
        if self.screen_label_cache.is_none() {
            self.screen_label_cache = Some(Rc::new(ScopeGlyphCache::new(
                px(SCREEN_LABEL_FONT_SIZE),
                window,
            )));
        }
    }

    fn screen_x_to_div(&self, x: Pixels) -> Option<f64> {
        let plot = self.state.borrow().plot_bounds.get()?;
        if plot.size.width <= px(0.0) {
            return None;
        }
        let rel = f64::from(x - plot.origin.x) / f64::from(plot.size.width);
        Some((rel * GRID_DIVS_X as f64).clamp(0.0, GRID_DIVS_X as f64))
    }

    fn begin_cursor_drag(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(div_x) = self.screen_x_to_div(x) else {
            return;
        };
        let (t1, t2) = {
            let st = self.state.borrow();
            (st.cursors.t1_div, st.cursors.t2_div)
        };
        let cursor = if (div_x - t1).abs() <= (div_x - t2).abs() {
            CursorId::T1
        } else {
            CursorId::T2
        };
        self.dragging_cursor = Some(cursor);
        match cursor {
            CursorId::T1 => self.set_cursors(div_x, t2, cx),
            CursorId::T2 => self.set_cursors(t1, div_x, cx),
        }
    }

    fn move_cursor_drag(&mut self, x: Pixels, pressed: bool, cx: &mut Context<Self>) {
        if !pressed {
            self.dragging_cursor = None;
            return;
        }
        let Some(cursor) = self.dragging_cursor else {
            return;
        };
        let Some(div_x) = self.screen_x_to_div(x) else {
            return;
        };
        let (t1, t2) = {
            let st = self.state.borrow();
            (st.cursors.t1_div, st.cursors.t2_div)
        };
        match cursor {
            CursorId::T1 => self.set_cursors(div_x, t2, cx),
            CursorId::T2 => self.set_cursors(t1, div_x, cx),
        }
    }
}

fn schedule_countdown(
    window: &Window,
    entity: WeakEntity<OscilloscopeView>,
    scheduled: Rc<Cell<bool>>,
    generation: u64,
    remaining: u32,
) {
    if remaining <= 1 {
        window.on_next_frame(move |_, cx| {
            let _ = entity.update(cx, |scope, cx| {
                if scope.schedule_gen != generation {
                    return;
                }
                scope.scheduled.set(false);
                if !scope.state.borrow().streaming {
                    return;
                }
                scope.pending_tick = true;
                cx.notify();
            });
        });
    } else {
        window.on_next_frame(move |window, cx| {
            let keep_going = entity
                .read_with(cx, |scope, _| {
                    scope.state.borrow().streaming && scope.schedule_gen == generation
                })
                .unwrap_or(false);
            if keep_going {
                schedule_countdown(window, entity, scheduled, generation, remaining - 1);
            } else if let Some(strong) = entity.upgrade()
                && strong.read(cx).schedule_gen == generation
            {
                scheduled.set(false);
            }
        });
    }
}

// ---- Compact zero-focus control primitives -------------------------------------------------

fn mini_stepper_btn(
    id: &'static str,
    label: &'static str,
    theme: &'static Theme,
    on_press: impl Fn(&mut OscilloscopeView, &mut Window, &mut Context<OscilloscopeView>) + 'static,
    cx: &mut Context<OscilloscopeView>,
) -> impl IntoElement {
    no_pointer_focus(div().id(id))
        .debug_selector(move || id.to_owned())
        .role(Role::Button)
        .aria_label(label)
        .w(px(18.0))
        .h(px(20.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .bg(theme::color(theme.bg_inset))
        .border_1()
        .border_color(theme::color(theme.rule))
        .text_color(theme::color(theme.text_primary))
        .font_family("Source Code Pro")
        .text_size(px(10.0))
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                on_press(this, window, cx);
                cx.stop_propagation();
            }),
        )
        .child(label)
}

fn mini_seg_btn(
    id: &'static str,
    label: &'static str,
    active: bool,
    theme: &'static Theme,
    on_press: impl Fn(&mut OscilloscopeView, &mut Window, &mut Context<OscilloscopeView>) + 'static,
    cx: &mut Context<OscilloscopeView>,
) -> impl IntoElement {
    let bg = if active {
        theme::color(theme.bg_raised)
    } else {
        theme::color(theme.bg_inset)
    };
    no_pointer_focus(div().id(id))
        .debug_selector(move || id.to_owned())
        .role(Role::Button)
        .aria_label(label)
        .flex_1()
        .h(px(18.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .bg(bg)
        .text_color(theme::color(theme.text_primary))
        .font_family("Source Code Pro")
        .text_size(px(9.5))
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                on_press(this, window, cx);
                cx.stop_propagation();
            }),
        )
        .child(label)
}

fn action_pill_btn(
    id: &'static str,
    label: &'static str,
    theme: &'static Theme,
    on_press: impl Fn(&mut OscilloscopeView, &mut Window, &mut Context<OscilloscopeView>) + 'static,
    cx: &mut Context<OscilloscopeView>,
) -> impl IntoElement {
    no_pointer_focus(div().id(id))
        .debug_selector(move || id.to_owned())
        .role(Role::Button)
        .aria_label(label)
        .h(px(28.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .bg(theme::color(theme.bg_raised))
        .border_1()
        .border_color(theme::color(theme.rule))
        .text_color(theme::color(theme.text_primary))
        .font_family("Inter")
        .text_size(px(11.0))
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                on_press(this, window, cx);
                cx.stop_propagation();
            }),
        )
        .child(label)
}

fn stepper_row(
    ids: [&'static str; 3],
    value_label: SharedString,
    theme: &'static Theme,
    on_dec: impl Fn(&mut OscilloscopeView, &mut Window, &mut Context<OscilloscopeView>) + 'static,
    on_inc: impl Fn(&mut OscilloscopeView, &mut Window, &mut Context<OscilloscopeView>) + 'static,
    cx: &mut Context<OscilloscopeView>,
) -> impl IntoElement {
    let [id_prefix, dec_id, inc_id] = ids;
    div()
        .id(id_prefix)
        .w_full()
        .h(px(22.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .child(mini_stepper_btn(dec_id, "-", theme, on_dec, cx))
        .child(
            div()
                .flex_1()
                .h(px(20.0))
                .px(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .bg(theme::color(theme.bg_inset))
                .border_1()
                .border_color(theme::color(theme.rule))
                .font_family("Source Code Pro")
                .text_size(px(10.0))
                .text_color(theme::color(theme.text_primary))
                .overflow_hidden()
                .child(value_label),
        )
        .child(mini_stepper_btn(inc_id, "+", theme, on_inc, cx))
}

impl Render for OscilloscopeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        // Adopt active theme automatically when mounted inside the shell (`U3.2`), while
        // honoring explicit `set_theme` when no `ActiveTheme` global is installed.
        if cx.has_global::<crate::theme::ActiveTheme>() {
            self.theme = self.theme_observer.theme(cx);
        }
        self.ensure_glyph_caches(window);

        let paint_scope = self.paint_scope.as_deref();
        scope_paint(0, paint_scope, || {
            if self.pending_tick {
                self.pending_tick = false;
                self.tick = self.tick.wrapping_add(1);
                let mut st = self.state.borrow_mut();
                let drained = st.drain_rings();
                if drained > 0 {
                    st.recompute_display();
                }
            }
        });

        let streaming = self.state.borrow().streaming;
        if streaming && !self.scheduled.get() {
            let stride = frame_stride(window.refresh_interval(cx), self.rate);
            self.scheduled.set(true);
            schedule_countdown(
                window,
                cx.entity().downgrade(),
                self.scheduled.clone(),
                self.schedule_gen,
                stride,
            );
        }

        let theme = self.theme;
        let glyph_cache = self
            .glyph_cache
            .as_ref()
            .expect("glyph cache built")
            .clone();
        let screen_label_cache = self
            .screen_label_cache
            .as_ref()
            .expect("screen label cache built")
            .clone();

        let (tb_label, ch_a, ch_b, trig) = {
            let st = self.state.borrow();
            (
                SharedString::new_static(st.timebase.scale_label()),
                st.ch_a,
                st.ch_b,
                st.trigger,
            )
        };
        let ch_a_scale = SharedString::new_static(ch_a.scale_label());
        let ch_b_scale = SharedString::new_static(ch_b.scale_label());

        let header_strip = ScopeHeaderStripElement {
            state: self.state.clone(),
            theme,
            cache: glyph_cache.clone(),
            paint_scope: self.paint_scope.clone(),
        };

        let screen = no_pointer_focus(div().id("scope-screen"))
            .debug_selector(|| "scope-screen".to_owned())
            .flex_1()
            .min_h(px(140.0))
            .w_full()
            .rounded(px(8.0))
            .overflow_hidden()
            .cursor_crosshair()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.begin_cursor_drag(event.position.x, cx);
                    cx.stop_propagation();
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.move_cursor_drag(
                    event.position.x,
                    event.pressed_button == Some(MouseButton::Left),
                    cx,
                );
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| {
                    this.dragging_cursor = None;
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| {
                    this.dragging_cursor = None;
                }),
            )
            .child(ScopeScreenElement {
                state: self.state.clone(),
                theme,
                label_cache: screen_label_cache,
                paints: self.paints.clone(),
                paint_scope: self.paint_scope.clone(),
            });

        let cursor_row = div()
            .w_full()
            .h(px(68.0))
            .flex_none()
            .flex()
            .flex_row()
            .gap(px(6.0))
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .rounded(px(6.0))
                    .bg(theme::color(theme.bg_inset))
                    .border_1()
                    .border_color(theme::color(theme.rule))
                    .child(ScopeCursorTableElement {
                        state: self.state.clone(),
                        theme,
                        cache: glyph_cache,
                        paint_scope: self.paint_scope.clone(),
                    }),
            )
            .child(
                div()
                    .w(px(124.0))
                    .h_full()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .gap(px(6.0))
                            .child(div().flex_1().child(action_pill_btn(
                                "scope-cursors-reset",
                                "T1/T2",
                                theme,
                                |this, _, cx| this.reset_cursors(cx),
                                cx,
                            )))
                            .child(div().flex_1().child(action_pill_btn(
                                "scope-clear",
                                "Clear",
                                theme,
                                |this, _, cx| this.clear(cx),
                                cx,
                            ))),
                    )
                    .child(action_pill_btn(
                        "scope-arm-single",
                        if trig.mode == TriggerMode::Single && trig.single_armed {
                            "Armed"
                        } else {
                            "Single"
                        },
                        theme,
                        |this, _, cx| this.rearm_single_trigger(cx),
                        cx,
                    )),
            );

        let timebase_group = div()
            .id("scope-group-timebase")
            .flex_1()
            .h_full()
            .p(px(6.0))
            .flex()
            .flex_col()
            .justify_between()
            .rounded(px(8.0))
            .bg(theme::color(theme.bg_card))
            .border_1()
            .border_color(theme::color(theme.rule))
            .child(
                div()
                    .font_family("Inter")
                    .text_size(px(11.0))
                    .text_color(theme::color(theme.text_primary))
                    .child(SharedString::new_static("Timebase")),
            )
            .child(stepper_row(
                ["scope-tb-scale", "scope-tb-dec", "scope-tb-inc"],
                tb_label,
                theme,
                |this, _, cx| this.step_timebase(-1, cx),
                |this, _, cx| this.step_timebase(1, cx),
                cx,
            ))
            .child(stepper_row(
                ["scope-tb-xpos", "scope-xpos-dec", "scope-xpos-inc"],
                self.x_pos_label.clone(),
                theme,
                |this, _, cx| this.step_x_pos(-1, cx),
                |this, _, cx| this.step_x_pos(1, cx),
                cx,
            ));

        let ch_a_group = div()
            .id("scope-group-cha")
            .flex_1()
            .h_full()
            .p(px(6.0))
            .flex()
            .flex_col()
            .justify_between()
            .rounded(px(8.0))
            .bg(theme::color(theme.bg_card))
            .border_1()
            .border_color(theme::color(theme.rule))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .size(px(7.0))
                            .rounded_full()
                            .bg(theme::color(theme.probe_a)),
                    )
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(11.0))
                            .text_color(theme::color(theme.text_primary))
                            .child(SharedString::new_static("Channel A")),
                    ),
            )
            .child(stepper_row(
                ["scope-cha-scale", "scope-cha-dec", "scope-cha-inc"],
                ch_a_scale,
                theme,
                |this, _, cx| this.step_channel_scale(ScopeChannel::A, -1, cx),
                |this, _, cx| this.step_channel_scale(ScopeChannel::A, 1, cx),
                cx,
            ))
            .child(stepper_row(
                ["scope-cha-ypos", "scope-cha-ypos-dec", "scope-cha-ypos-inc"],
                self.ch_a_offset_label.clone(),
                theme,
                |this, _, cx| this.step_channel_offset(ScopeChannel::A, -1, cx),
                |this, _, cx| this.step_channel_offset(ScopeChannel::A, 1, cx),
                cx,
            ))
            .child(
                div()
                    .w_full()
                    .h(px(22.0))
                    .p(px(2.0))
                    .flex()
                    .flex_row()
                    .gap(px(2.0))
                    .rounded(px(6.0))
                    .bg(theme::color(theme.bg_inset))
                    .child(mini_seg_btn(
                        "scope-cha-ac",
                        "AC",
                        ch_a.coupling == Coupling::Ac,
                        theme,
                        |this, _, cx| this.set_channel_coupling(ScopeChannel::A, Coupling::Ac, cx),
                        cx,
                    ))
                    .child(mini_seg_btn(
                        "scope-cha-gnd",
                        "GND",
                        ch_a.coupling == Coupling::Gnd,
                        theme,
                        |this, _, cx| this.set_channel_coupling(ScopeChannel::A, Coupling::Gnd, cx),
                        cx,
                    ))
                    .child(mini_seg_btn(
                        "scope-cha-dc",
                        "DC",
                        ch_a.coupling == Coupling::Dc,
                        theme,
                        |this, _, cx| this.set_channel_coupling(ScopeChannel::A, Coupling::Dc, cx),
                        cx,
                    )),
            );

        let ch_b_group = div()
            .id("scope-group-chb")
            .flex_1()
            .h_full()
            .p(px(6.0))
            .flex()
            .flex_col()
            .justify_between()
            .rounded(px(8.0))
            .bg(theme::color(theme.bg_card))
            .border_1()
            .border_color(theme::color(theme.rule))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .size(px(7.0))
                            .rounded_full()
                            .bg(theme::color(theme.probe_b)),
                    )
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(11.0))
                            .text_color(theme::color(theme.text_primary))
                            .child(SharedString::new_static("Channel B")),
                    ),
            )
            .child(stepper_row(
                ["scope-chb-scale", "scope-chb-dec", "scope-chb-inc"],
                ch_b_scale,
                theme,
                |this, _, cx| this.step_channel_scale(ScopeChannel::B, -1, cx),
                |this, _, cx| this.step_channel_scale(ScopeChannel::B, 1, cx),
                cx,
            ))
            .child(stepper_row(
                ["scope-chb-ypos", "scope-chb-ypos-dec", "scope-chb-ypos-inc"],
                self.ch_b_offset_label.clone(),
                theme,
                |this, _, cx| this.step_channel_offset(ScopeChannel::B, -1, cx),
                |this, _, cx| this.step_channel_offset(ScopeChannel::B, 1, cx),
                cx,
            ))
            .child(
                div()
                    .w_full()
                    .h(px(22.0))
                    .p(px(2.0))
                    .flex()
                    .flex_row()
                    .gap(px(2.0))
                    .rounded(px(6.0))
                    .bg(theme::color(theme.bg_inset))
                    .child(mini_seg_btn(
                        "scope-chb-ac",
                        "AC",
                        ch_b.coupling == Coupling::Ac,
                        theme,
                        |this, _, cx| this.set_channel_coupling(ScopeChannel::B, Coupling::Ac, cx),
                        cx,
                    ))
                    .child(mini_seg_btn(
                        "scope-chb-gnd",
                        "GND",
                        ch_b.coupling == Coupling::Gnd,
                        theme,
                        |this, _, cx| this.set_channel_coupling(ScopeChannel::B, Coupling::Gnd, cx),
                        cx,
                    ))
                    .child(mini_seg_btn(
                        "scope-chb-dc",
                        "DC",
                        ch_b.coupling == Coupling::Dc,
                        theme,
                        |this, _, cx| this.set_channel_coupling(ScopeChannel::B, Coupling::Dc, cx),
                        cx,
                    )),
            );

        let trigger_group = div()
            .id("scope-group-trigger")
            .flex_1()
            .h_full()
            .p(px(6.0))
            .flex()
            .flex_col()
            .justify_between()
            .rounded(px(8.0))
            .bg(theme::color(theme.bg_card))
            .border_1()
            .border_color(theme::color(theme.rule))
            .child(
                div()
                    .font_family("Inter")
                    .text_size(px(11.0))
                    .text_color(theme::color(theme.text_primary))
                    .child(SharedString::new_static("Trigger")),
            )
            .child(
                div()
                    .w_full()
                    .h(px(22.0))
                    .p(px(2.0))
                    .flex()
                    .flex_row()
                    .gap(px(2.0))
                    .rounded(px(6.0))
                    .bg(theme::color(theme.bg_inset))
                    .child(mini_seg_btn(
                        "scope-trig-rising",
                        "↑",
                        trig.slope == TriggerSlope::Rising,
                        theme,
                        |this, _, cx| this.set_trigger_slope(TriggerSlope::Rising, cx),
                        cx,
                    ))
                    .child(mini_seg_btn(
                        "scope-trig-falling",
                        "↓",
                        trig.slope == TriggerSlope::Falling,
                        theme,
                        |this, _, cx| this.set_trigger_slope(TriggerSlope::Falling, cx),
                        cx,
                    ))
                    .child(mini_seg_btn(
                        "scope-trig-a",
                        "A",
                        trig.channel == ScopeChannel::A,
                        theme,
                        |this, _, cx| this.set_trigger_channel(ScopeChannel::A, cx),
                        cx,
                    ))
                    .child(mini_seg_btn(
                        "scope-trig-b",
                        "B",
                        trig.channel == ScopeChannel::B,
                        theme,
                        |this, _, cx| this.set_trigger_channel(ScopeChannel::B, cx),
                        cx,
                    )),
            )
            .child(stepper_row(
                ["scope-trig-level", "scope-trig-dec", "scope-trig-inc"],
                self.trig_level_label.clone(),
                theme,
                |this, _, cx| this.step_trigger_level(-1, cx),
                |this, _, cx| this.step_trigger_level(1, cx),
                cx,
            ))
            .child(
                div()
                    .w_full()
                    .h(px(22.0))
                    .p(px(2.0))
                    .flex()
                    .flex_row()
                    .gap(px(2.0))
                    .rounded(px(6.0))
                    .bg(theme::color(theme.bg_inset))
                    .child(mini_seg_btn(
                        "scope-trig-auto",
                        "Auto",
                        trig.mode == TriggerMode::Auto,
                        theme,
                        |this, _, cx| this.set_trigger_mode(TriggerMode::Auto, cx),
                        cx,
                    ))
                    .child(mini_seg_btn(
                        "scope-trig-norm",
                        "Norm",
                        trig.mode == TriggerMode::Normal,
                        theme,
                        |this, _, cx| this.set_trigger_mode(TriggerMode::Normal, cx),
                        cx,
                    ))
                    .child(mini_seg_btn(
                        "scope-trig-sing",
                        "Sing",
                        trig.mode == TriggerMode::Single,
                        theme,
                        |this, _, cx| this.set_trigger_mode(TriggerMode::Single, cx),
                        cx,
                    )),
            );

        let controls_row = div()
            .w_full()
            .h(px(104.0))
            .flex_none()
            .flex()
            .flex_row()
            .gap(px(6.0))
            .child(timebase_group)
            .child(ch_a_group)
            .child(ch_b_group)
            .child(trigger_group);

        div()
            .id("oscilloscope-view")
            .debug_selector(|| "oscilloscope-view".to_owned())
            .size_full()
            .p(px(6.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .bg(theme::color(theme.bg_panel))
            .child(header_strip)
            .child(screen)
            .child(cursor_row)
            .child(controls_row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        actions::InstrumentKind,
        instruments::{InstrumentLayer, InstrumentStrip},
        key_target::KeyTargetRouter,
        shell::test_support::open as open_shell,
        theme::{ThemeChoice, set_choice},
    };
    use gpui::{
        Entity, FocusHandle, Render, StyleRefinement, TestAppContext, VisualTestContext, Window,
        div, px, size,
    };
    use omnia_canvas::{Camera, OverlayView};
    use omnia_doc::{Doc, GRID_NM, Label, Orient, Part, Pt, Wire};
    use omnia_sim::SampleRing;
    use omnia_symbols::SymbolLibrary;
    use omnia_theme::{GRAPHITE, GRAY};
    use std::f64::consts::TAU;

    fn sine_samples(
        freq_hz: f64,
        amp_v: f64,
        offset_v: f64,
        sample_rate: f64,
        count: usize,
    ) -> Vec<Sample> {
        (0..count)
            .map(|i| {
                let t = i as f64 / sample_rate;
                Sample {
                    t,
                    y: offset_v + amp_v * (TAU * freq_hz * t).sin(),
                }
            })
            .collect()
    }

    fn sample_doc() -> Doc {
        let lib = SymbolLibrary::builtin();
        let res = lib.by_name("Resistor-IEEE-Standard").unwrap();
        let cap = lib.by_name("Capacitor-IEEE-NonPolarized").unwrap();
        let res_def = lib.get(res);
        let cap_def = lib.get(cap);
        let g = GRID_NM;

        Doc::from_items(
            [
                (
                    Part {
                        symbol: res,
                        at: Pt { x: -8 * g, y: 0 },
                        orient: Orient::IDENTITY,
                        designator: "R1".into(),
                        value: "10k".into(),
                    },
                    res_def.pins.iter().map(|p| p.at).collect(),
                    res_def.bounds,
                ),
                (
                    Part {
                        symbol: cap,
                        at: Pt { x: 8 * g, y: 0 },
                        orient: Orient::IDENTITY,
                        designator: "C1".into(),
                        value: "100n".into(),
                    },
                    cap_def.pins.iter().map(|p| p.at).collect(),
                    cap_def.bounds,
                ),
            ],
            [Wire {
                a: Pt { x: -6 * g, y: 0 },
                b: Pt { x: 6 * g, y: 0 },
            }],
            [Label {
                at: Pt { x: 0, y: 2 * g },
                text: "SIG".into(),
            }],
        )
        .unwrap()
    }

    #[test]
    fn edge_trigger_finds_rising_and_falling_crossings() {
        let mut hist = ChannelHistory::new();
        for s in sine_samples(500.0, 2.0, 0.0, 100_000.0, 1000) {
            hist.push(s);
        }
        // Period = 2 ms (200 samples). Rising through +1.0 V happens at phase pi/6 => t = k*2ms + 1/6 ms.
        let t_rise = find_edge_trigger(&hist, TriggerSlope::Rising, 1.0, 0.0, 2e-3)
            .expect("rising crossing found");
        assert!(t_rise <= 0.00999 - 2e-3 + 1e-9);
        let val_rise = hist.interpolate_at(t_rise).unwrap();
        assert!((val_rise - 1.0).abs() < 1e-3, "got {val_rise}");

        // Falling through -1.0 V.
        let t_fall = find_edge_trigger(&hist, TriggerSlope::Falling, -1.0, 0.0, 2e-3)
            .expect("falling crossing found");
        let val_fall = hist.interpolate_at(t_fall).unwrap();
        assert!((val_fall - (-1.0)).abs() < 1e-3, "got {val_fall}");

        // DC offset removal (AC coupling): signal centered at +5.0 V triggers at level 0.0 V.
        let mut ac_hist = ChannelHistory::new();
        for s in sine_samples(500.0, 2.0, 5.0, 100_000.0, 1000) {
            ac_hist.push(s);
        }
        let t_ac = find_edge_trigger(&ac_hist, TriggerSlope::Rising, 0.0, 5.0, 2e-3)
            .expect("AC crossing found");
        let val_ac = ac_hist.interpolate_at(t_ac).unwrap() - 5.0;
        assert!(val_ac.abs() < 1e-3, "got {val_ac}");

        // Unreachable level yields None.
        assert_eq!(
            find_edge_trigger(&hist, TriggerSlope::Rising, 3.0, 0.0, 2e-3),
            None
        );
    }

    #[test]
    fn cursor_deltas_and_live_vpp_freq_match_analytical_values() {
        let mut state = ScopeState::new();
        let (mut tx_a, rx_a) = SampleRing::split();
        let (mut tx_b, rx_b) = SampleRing::split();
        state.consumer_a = Some(rx_a);
        state.consumer_b = Some(rx_b);

        // Feed 40 ms of 723.4 Hz Wien-style signals at 100 kS/s (4000 samples).
        let a = sine_samples(723.4, 1.5, 0.0, 100_000.0, 4000);
        let b = sine_samples(723.4, 0.5, 1.0, 100_000.0, 4000);
        for s in a {
            assert!(tx_a.push(s));
        }
        for s in b {
            assert!(tx_b.push(s));
        }

        assert_eq!(state.drain_rings(), 8000);
        state.cursors = CursorPositions {
            t1_div: 2.0,
            t2_div: 7.5,
        };
        state.recompute_display();

        let m = state.measurements;
        assert!(m.triggered);
        let vpp_a = m.ch_a.vpp.expect("Ch A Vpp");
        let freq_a = m.ch_a.freq_hz.expect("Ch A freq");
        let vpp_b = m.ch_b.vpp.expect("Ch B Vpp");
        let freq_b = m.ch_b.freq_hz.expect("Ch B freq");

        assert!((vpp_a - 3.0).abs() < 1e-3, "Ch A Vpp {vpp_a}");
        assert!((freq_a - 723.4).abs() < 0.5, "Ch A freq {freq_a}");
        assert!((vpp_b - 1.0).abs() < 1e-3, "Ch B Vpp {vpp_b}");
        assert!((freq_b - 723.4).abs() < 0.5, "Ch B freq {freq_b}");

        let c = m.cursors;
        let t1 = c.t1_s.unwrap();
        let t2 = c.t2_s.unwrap();
        let dt = c.dt_s.unwrap();
        // 5.5 divisions at 2 ms/Div = 11.0 ms.
        assert!((dt - 0.011).abs() < 1e-9, "dt {dt}");
        assert!(((t2 - t1) - dt).abs() < 1e-12);
        let expected_va1 = 1.5 * (TAU * 723.4 * t1).sin();
        let expected_va2 = 1.5 * (TAU * 723.4 * t2).sin();
        assert!((c.va1.unwrap() - expected_va1).abs() < 1e-3);
        assert!((c.va2.unwrap() - expected_va2).abs() < 1e-3);
        assert!((c.dva.unwrap() - (expected_va2 - expected_va1)).abs() < 1e-3);

        // GND coupling zeroes channel B Vpp and cursor readings.
        state.ch_b.coupling = Coupling::Gnd;
        state.recompute_display();
        assert_eq!(state.measurements.ch_b.vpp, Some(0.0));
        assert_eq!(state.measurements.ch_b.freq_hz, None);
        assert_eq!(state.measurements.cursors.vb1, Some(0.0));
        assert_eq!(state.measurements.cursors.dvb, Some(0.0));

        // AC coupling removes the +1.0 V DC offset from Channel B cursors.
        state.ch_b.coupling = Coupling::Ac;
        state.recompute_display();
        let vb1_ac = state.measurements.cursors.vb1.unwrap();
        let expected_vb1_ac = 0.5 * (TAU * 723.4 * t1).sin();
        assert!((vb1_ac - expected_vb1_ac).abs() < 0.02, "vb1_ac={vb1_ac}");
    }

    #[test]
    fn channel_history_wrap_and_drop_accounting_and_single_normal_modes() {
        let (mut tx, mut rx) = SampleRing::split();
        for i in 0..(HISTORY_CAPACITY + 17) {
            let _ = tx.push(Sample {
                t: i as f64 * 1e-5,
                y: (i % 10) as f64,
            });
        }
        assert_eq!(tx.dropped_count(), 17);

        let mut hist = ChannelHistory::new();
        let popped = hist.drain(&mut rx);
        assert_eq!(popped as usize, HISTORY_CAPACITY);
        assert_eq!(hist.len(), HISTORY_CAPACITY);
        assert_eq!(hist.dropped_count(), 17);

        // Pushing one more sample overwrites the oldest entry cleanly.
        hist.push(Sample {
            t: HISTORY_CAPACITY as f64 * 1e-5,
            y: 42.0,
        });
        assert_eq!(hist.len(), HISTORY_CAPACITY);
        assert_eq!(hist.last().unwrap().y, 42.0);
        assert!((hist.first().unwrap().t - 1e-5).abs() < 1e-12);

        // Single trigger mode captures once and disarms until re-armed.
        let mut state = ScopeState::new();
        state.trigger.mode = TriggerMode::Single;
        state.trigger.single_armed = true;
        for s in sine_samples(500.0, 2.0, 0.0, 100_000.0, 2000) {
            state.history_a.push(s);
        }
        state.recompute_display();
        assert!(state.measurements.triggered);
        assert!(!state.trigger.single_armed);
        let frozen_win = state.held_window;

        // Feeding flat data does not move the held Single capture.
        for i in 2000..2500 {
            state.history_a.push(Sample {
                t: i as f64 * 1e-5,
                y: -5.0,
            });
        }
        state.recompute_display();
        assert_eq!(state.held_window, frozen_win);
        assert!(state.measurements.trigger_time_s.is_some());
        assert_eq!(state.measurements.trigger_time_s, state.held_trigger_time_s);
    }

    #[test]
    fn single_trigger_freezes_history_past_65k_post_trigger_samples_without_backpressure() {
        let mut state = ScopeState::new();
        let (mut tx_a, rx_a) = SampleRing::split();
        let (mut tx_b, rx_b) = SampleRing::split();
        state.consumer_a = Some(rx_a);
        state.consumer_b = Some(rx_b);
        state.trigger.mode = TriggerMode::Single;
        state.trigger.single_armed = true;

        // Initial capture: 40 ms of 723.4 Hz waveforms at 100 kS/s (4,000 samples).
        let init_a = sine_samples(723.4, 1.5, 0.0, 100_000.0, 4_000);
        let init_b = sine_samples(723.4, 0.5, 0.0, 100_000.0, 4_000);
        for (&sa, &sb) in init_a.iter().zip(init_b.iter()) {
            assert!(tx_a.push(sa));
            assert!(tx_b.push(sb));
        }
        assert_eq!(state.drain_rings(), 8_000);
        state.recompute_display();

        assert!(state.measurements.triggered);
        assert!(!state.trigger.single_armed);
        let captured_window = state.held_window.expect("Single held window");
        let captured_trig_time = state
            .measurements
            .trigger_time_s
            .expect("Single trigger_time_s");
        assert_eq!(state.held_trigger_time_s, Some(captured_trig_time));
        let captured_measurements = state.measurements;
        let captured_vpp_a = captured_measurements.ch_a.vpp.expect("Ch A Vpp");
        let captured_freq_a = captured_measurements.ch_a.freq_hz.expect("Ch A freq");
        assert!(
            (captured_vpp_a - 3.0).abs() < 1e-3,
            "vpp_a={captured_vpp_a}"
        );
        assert!(
            (captured_freq_a - 723.4).abs() < 0.5,
            "freq_a={captured_freq_a}"
        );
        let captured_cols_a = state.columns_a.to_vec();
        let captured_cols_b = state.columns_b.to_vec();
        let captured_hist_a_len = state.history_a.len();
        let captured_hist_b_len = state.history_b.len();
        let captured_hist_a_last = state.history_a.last();

        // Stream > 65,536 post-trigger samples (70,000/ch) with a completely different amplitude
        // and frequency. Upstream rings must drain cleanly (0 drops) while the held trace stays
        // intact.
        const POST_SAMPLES: usize = 70_000;
        const BATCH: usize = 2_000;
        let mut idx = 4_000usize;
        for _ in 0..(POST_SAMPLES / BATCH) {
            for _ in 0..BATCH {
                let t = idx as f64 / 100_000.0;
                assert!(tx_a.push(Sample {
                    t,
                    y: 5.0 * (TAU * 100.0 * t).sin(),
                }));
                assert!(tx_b.push(Sample { t, y: -4.0 }));
                idx += 1;
            }
            assert_eq!(state.drain_rings(), (BATCH * 2) as u64);
            state.recompute_display();
        }

        assert_eq!(tx_a.dropped_count(), 0);
        assert_eq!(tx_b.dropped_count(), 0);
        assert_eq!(state.history_a.dropped_count(), 0);
        assert_eq!(state.history_b.dropped_count(), 0);
        assert_eq!(state.history_a.len(), captured_hist_a_len);
        assert_eq!(state.history_b.len(), captured_hist_b_len);
        assert_eq!(state.history_a.last(), captured_hist_a_last);
        assert_eq!(state.held_window, Some(captured_window));
        assert_eq!(state.held_trigger_time_s, Some(captured_trig_time));
        assert_eq!(state.measurements, captured_measurements);
        assert_eq!(&state.columns_a[..], &captured_cols_a[..]);
        assert_eq!(&state.columns_b[..], &captured_cols_b[..]);

        // Normal mode also preserves trigger_time_s across held-window recomputes without a trigger.
        let mut normal = ScopeState::new();
        normal.trigger.mode = TriggerMode::Normal;
        for s in sine_samples(500.0, 2.0, 0.0, 100_000.0, 2_000) {
            normal.history_a.push(s);
        }
        normal.recompute_display();
        let normal_trig = normal
            .measurements
            .trigger_time_s
            .expect("Normal trigger_time_s");
        assert_eq!(normal.held_trigger_time_s, Some(normal_trig));
        normal.history_a.clear();
        for i in 2_000..2_500 {
            normal.history_a.push(Sample {
                t: i as f64 * 1e-5,
                y: -3.0,
            });
        }
        normal.recompute_display();
        assert!(!normal.measurements.triggered);
        assert_eq!(normal.measurements.trigger_time_s, Some(normal_trig));
    }

    struct OverlayScopeHost {
        focus: FocusHandle,
        router: Entity<KeyTargetRouter>,
        overlay: Entity<OverlayView>,
        strip: Entity<InstrumentStrip>,
        layer: Entity<InstrumentLayer>,
    }

    impl Render for OverlayScopeHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            KeyTargetRouter::attach(
                &self.router,
                div()
                    .relative()
                    .size_full()
                    .key_context("Shell")
                    .track_focus(&self.focus)
                    .child(
                        self.overlay
                            .clone()
                            .cached(StyleRefinement::default().size_full()),
                    )
                    .child(
                        self.layer
                            .clone()
                            .cached(StyleRefinement::default().size_full()),
                    )
                    .child(
                        self.strip
                            .clone()
                            .cached(StyleRefinement::default().size(px(0.0))),
                    ),
            )
        }
    }

    #[gpui::test]
    fn sinv9_warm_drain_and_paint_do_not_allocate(cx: &mut TestAppContext) {
        use crate::widgets::text_field::tests::{
            alloc_count, reset_alloc_count, visit_count, with_paint_scope,
        };

        let (mut tx_a, rx_a) = SampleRing::split();
        let (mut tx_b, rx_b) = SampleRing::split();

        let (scope, cx) = cx.add_window_view(|_, _| {
            OscilloscopeView::with_channels(&GRAPHITE, Some(rx_a), Some(rx_b))
        });
        cx.simulate_resize(size(px(SCOPE_WIDTH), px(SCOPE_HEIGHT)));
        cx.run_until_parked();

        // Warm up glyph caches, GPUI layout/paint buffers, and display buffers over 3 frames.
        let mut sample_idx = 0usize;
        let mut push_batch = |count: usize| {
            for _ in 0..count {
                let t = sample_idx as f64 / 100_000.0;
                let phase = TAU * 723.4 * t;
                assert!(tx_a.push(Sample {
                    t,
                    y: 1.5 * phase.sin()
                }));
                assert!(tx_b.push(Sample {
                    t,
                    y: 0.5 * phase.cos()
                }));
                sample_idx += 1;
            }
        };

        for _ in 0..3 {
            push_batch(1_667);
            let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
            assert_eq!(ran, 1);
            cx.run_until_parked();
        }

        // Verify the counting allocator itself records real allocations so zero is meaningful.
        reset_alloc_count();
        with_paint_scope(|| {
            let _ = std::hint::black_box(Box::new(1u64));
        });
        assert_eq!(alloc_count(), 1, "counting allocator must record");

        // Measure a steady-state SK8 (60 Hz) frame draining 1,667 samples per channel and
        // painting the screen, header readouts, and cursor table.
        push_batch(1_667);
        reset_alloc_count();
        phase_stats::reset();
        let visits_before = visit_count();
        let paints_before = cx.update(|_, cx| scope.read(cx).paint_count());

        let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
        assert_eq!(ran, 1);
        cx.run_until_parked();

        let paints_after = cx.update(|_, cx| scope.read(cx).paint_count());
        assert_eq!(paints_after, paints_before + 1);
        assert!(
            visit_count() >= visits_before + 10,
            "paint scope executed across drain, header, screen, and cursor table"
        );
        assert_eq!(
            phase_stats::get(),
            [0, 0, 0, 0],
            "SINV9: per-phase [render/drain, layout, prepaint, paint] allocations must be 0"
        );
        assert_eq!(
            alloc_count(),
            0,
            "SINV9: warm sample drain and scope paint must allocate 0 bytes"
        );
        assert_eq!(
            cx.update(|_, cx| scope.read(cx).consumed_counts()),
            (4 * 1_667, 4 * 1_667)
        );
    }

    #[gpui::test]
    fn sinv9_live_60hz_streaming_in_u4_1_frame_never_repaints_sheet(cx: &mut TestAppContext) {
        let (mut tx_a, rx_a) = SampleRing::split();
        let (mut tx_b, rx_b) = SampleRing::split();

        let doc = cx.new(|_| sample_doc());
        let (host, cx) = cx.add_window_view(|window, cx| {
            crate::theme::ActiveTheme::install(cx);
            let router = KeyTargetRouter::install(window, cx);
            let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
            let overlay = cx.new(|cx| OverlayView::new(doc, camera, &GRAPHITE, cx));
            let focus = overlay.read(cx).focus_handle().clone();
            window.focus(&focus, cx);
            let strip = cx.new(|_| InstrumentStrip::new());
            let layer = cx.new(|_| InstrumentLayer::new(&strip));
            OverlayScopeHost {
                focus,
                router,
                overlay,
                strip,
                layer,
            }
        });
        cx.simulate_resize(size(px(1280.0), px(800.0)));
        cx.run_until_parked();

        let (layer, overlay) = cx.update(|_, cx| {
            let h = host.read(cx);
            (h.layer.clone(), h.overlay.clone())
        });
        let sheet_notifies = Rc::new(Cell::new(0u32));
        let sn = sheet_notifies.clone();
        cx.update(|_, cx| {
            let sheet = overlay.read(cx).sheet_entity().clone();
            cx.observe(&sheet, move |_, _| sn.set(sn.get() + 1))
                .detach();
        });

        let scope = cx.update(|window, cx| {
            let scope =
                cx.new(|_| OscilloscopeView::with_channels(&GRAPHITE, Some(rx_a), Some(rx_b)));
            layer.update(cx, |layer, cx| {
                layer.open(InstrumentKind::Oscilloscope, window, cx);
                layer.set_content(InstrumentKind::Oscilloscope, scope.clone().into(), cx);
            });
            scope
        });
        cx.run_until_parked();

        let (initial_sheet_paints, initial_overlay_paints, initial_scope_paints) =
            cx.update(|_, cx| {
                (
                    overlay.read(cx).sheet_paint_count(cx),
                    overlay.read(cx).overlay_paint_count(),
                    scope.read(cx).paint_count(),
                )
            });

        // Stream 60 frames at SK8 (60 Hz) inside U4.1's floating frame.
        let mut idx = 0usize;
        for _ in 0..60 {
            for _ in 0..1667 {
                let t = idx as f64 / 100_000.0;
                let phase = TAU * 723.4 * t;
                let _ = tx_a.push(Sample {
                    t,
                    y: 1.5 * phase.sin(),
                });
                let _ = tx_b.push(Sample {
                    t,
                    y: 0.5 * phase.cos(),
                });
                idx += 1;
            }
            let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
            assert_eq!(ran, 1);
            cx.run_until_parked();
        }

        cx.update(|_, cx| {
            let s = scope.read(cx);
            assert_eq!(s.tick_count(), 60);
            assert_eq!(s.paint_count(), initial_scope_paints + 60);
            assert_eq!(s.consumed_counts(), (60 * 1667, 60 * 1667));
            assert!(s.measurements().ch_a.vpp.is_some());
            assert!(s.measurements().ch_a.freq_hz.is_some());
            assert_eq!(
                overlay.read(cx).sheet_paint_count(cx),
                initial_sheet_paints,
                "SINV9: SheetView must not repaint during 60 Hz OscilloscopeView streaming"
            );
            assert_eq!(
                overlay.read(cx).overlay_paint_count(),
                initial_overlay_paints
            );
        });
        assert_eq!(sheet_notifies.get(), 0);

        // Runtime theme switching updates OscilloscopeView cleanly without repainting SheetView.
        cx.update(|_, cx| set_choice(ThemeChoice::Gray, cx));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(std::ptr::eq(scope.read(cx).theme(), &GRAY));
            assert_eq!(overlay.read(cx).sheet_paint_count(cx), initial_sheet_paints);
        });

        // Clicking controls updates settings with 0 pointer focus steal and 0 SheetView paints.
        let focus_before = cx.update(|window, cx| window.focused(cx));
        cx.update(|window, cx| {
            scope.update(cx, |s, cx| {
                s.step_timebase(-1, cx);
                s.set_channel_coupling(ScopeChannel::A, Coupling::Ac, cx);
                s.set_trigger_slope(TriggerSlope::Falling, cx);
                s.set_stale(true, cx);
            });
            let _ = window;
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(window.focused(cx), focus_before);
            assert_eq!(overlay.read(cx).sheet_paint_count(cx), initial_sheet_paints);
            let s = scope.read(cx);
            assert_eq!(s.timebase().step_idx, DEFAULT_TIMEBASE_IDX - 1);
            assert_eq!(s.channel_settings(ScopeChannel::A).coupling, Coupling::Ac);
            assert_eq!(s.trigger().slope, TriggerSlope::Falling);
            assert!(s.is_stale());
        });

        // Detaching / stopping streaming drops scheduled callbacks to 0 (SB8 / UB4 / B8).
        cx.update(|_, cx| scope.update(cx, |s, cx| s.detach_channels(cx)));
        cx.run_until_parked();
        let _ = cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        assert_eq!(
            cx.update(|window, cx| window.simulate_next_frame(cx)),
            0,
            "SB8: stopping OscilloscopeView drops scheduled animation callbacks to 0"
        );
    }

    #[gpui::test]
    fn sinv9_full_shell_oscilloscope_streaming_leaves_all_sibling_views_untouched(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open_shell(cx);
        let (mut tx_a, rx_a) = SampleRing::split();
        let (mut tx_b, rx_b) = SampleRing::split();

        let (layer, toolbar, status_bar, tab_strip) = cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            (
                ws.instrument_layer().unwrap().clone(),
                ws.toolbar().unwrap().clone(),
                ws.status_bar().unwrap().clone(),
                ws.tab_strip().unwrap().clone(),
            )
        });
        let overlay = cx.update(|_, cx| h.canvas.read(cx).overlay().unwrap());
        let scope = cx.update(|window, cx| {
            let scope =
                cx.new(|_| OscilloscopeView::with_channels(&GRAPHITE, Some(rx_a), Some(rx_b)));
            layer.update(cx, |layer, cx| {
                layer.open(InstrumentKind::Oscilloscope, window, cx);
                layer.set_content(InstrumentKind::Oscilloscope, scope.clone().into(), cx);
            });
            scope
        });
        cx.run_until_parked();

        let (sheet_paints, overlay_paints, toolbar_renders, status_renders, tab_renders) = cx
            .update(|_, cx| {
                (
                    overlay.read(cx).sheet_paint_count(cx),
                    overlay.read(cx).overlay_paint_count(),
                    toolbar.read(cx).render_count(),
                    status_bar.read(cx).render_count(),
                    tab_strip.read(cx).render_count(),
                )
            });

        for i in 0..30 {
            for j in 0..1000 {
                let t = (i * 1000 + j) as f64 / 100_000.0;
                let _ = tx_a.push(Sample {
                    t,
                    y: (TAU * 723.4 * t).sin(),
                });
                let _ = tx_b.push(Sample {
                    t,
                    y: 0.4 * (TAU * 723.4 * t).cos(),
                });
            }
            let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
            assert_eq!(ran, 1);
            cx.run_until_parked();
        }

        cx.update(|_, cx| {
            assert_eq!(overlay.read(cx).sheet_paint_count(cx), sheet_paints);
            assert_eq!(overlay.read(cx).overlay_paint_count(), overlay_paints);
            assert_eq!(toolbar.read(cx).render_count(), toolbar_renders);
            assert_eq!(status_bar.read(cx).render_count(), status_renders);
            assert_eq!(tab_strip.read(cx).render_count(), tab_renders);
            assert_eq!(scope.read(cx).tick_count(), 30);
        });
    }

    #[gpui::test]
    fn interactive_controls_and_cursor_drag_update_state_without_stealing_focus(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open_shell(cx);
        let samples_a = sine_samples(723.4, 2.0, 0.0, 100_000.0, 4000);
        let samples_b = sine_samples(723.4, 0.8, 0.0, 100_000.0, 4000);

        let layer = cx.update(|_, cx| h.workspace.read(cx).instrument_layer().unwrap().clone());
        let scope = cx.update(|window, cx| {
            let scope = cx.new(|_| OscilloscopeView::new(&GRAPHITE));
            scope.update(cx, |s, cx| s.load_static_traces(&samples_a, &samples_b, cx));
            layer.update(cx, |layer, cx| {
                layer.open(InstrumentKind::Oscilloscope, window, cx);
                layer.set_content(InstrumentKind::Oscilloscope, scope.clone().into(), cx);
            });
            scope
        });
        cx.run_until_parked();

        let focus_before = cx.update(|window, cx| window.focused(cx));
        let click = |cx: &mut VisualTestContext, selector: &'static str| {
            let center = cx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("missing selector {selector}"))
                .center();
            cx.simulate_mouse_down(center, gpui::MouseButton::Left, gpui::Modifiers::none());
            cx.simulate_mouse_up(center, gpui::MouseButton::Left, gpui::Modifiers::none());
            cx.run_until_parked();
        };

        click(cx, "scope-tb-dec");
        click(cx, "scope-xpos-inc");
        click(cx, "scope-cha-dec");
        click(cx, "scope-cha-ypos-inc");
        click(cx, "scope-cha-ac");
        click(cx, "scope-chb-gnd");
        click(cx, "scope-trig-falling");
        click(cx, "scope-trig-b");
        click(cx, "scope-trig-inc");
        click(cx, "scope-trig-norm");

        cx.update(|window, cx| {
            assert_eq!(window.focused(cx), focus_before);
            let s = scope.read(cx);
            assert_eq!(s.timebase().step_idx, DEFAULT_TIMEBASE_IDX - 1);
            assert!((s.timebase().x_pos_divs - 0.5).abs() < 1e-9);
            assert_eq!(
                s.channel_settings(ScopeChannel::A).volt_div_idx,
                DEFAULT_VOLT_DIV_IDX - 1
            );
            assert!((s.channel_settings(ScopeChannel::A).offset_divs - 0.5).abs() < 1e-9);
            assert_eq!(s.channel_settings(ScopeChannel::A).coupling, Coupling::Ac);
            assert_eq!(s.channel_settings(ScopeChannel::B).coupling, Coupling::Gnd);
            assert_eq!(s.trigger().slope, TriggerSlope::Falling);
            assert_eq!(s.trigger().channel, ScopeChannel::B);
            assert!(s.trigger().level_v > 0.0);
            assert_eq!(s.trigger().mode, TriggerMode::Normal);
        });

        // Drag cursor T1 on the screen and then reset cursors.
        let screen_bounds = cx
            .debug_bounds("scope-screen")
            .expect("scope screen bounds");
        let start = gpui::point(
            screen_bounds.origin.x + screen_bounds.size.width * 0.22,
            screen_bounds.center().y,
        );
        let target = gpui::point(
            screen_bounds.origin.x + screen_bounds.size.width * 0.35,
            screen_bounds.center().y,
        );
        cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_move(target, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_up(target, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();

        cx.update(|_, cx| {
            let cursors = scope.read(cx).cursors();
            assert!(
                (cursors.t1_div - 3.5).abs() < 0.3,
                "dragged t1={}",
                cursors.t1_div
            );
        });

        click(cx, "scope-cursors-reset");
        cx.update(|_, cx| {
            assert_eq!(scope.read(cx).cursors(), CursorPositions::default());
        });

        // Pressing inside `scope-screen` and releasing outside clears `dragging_cursor` via
        // `.on_mouse_up_out` so subsequent moves do not continue dragging.
        let outside = gpui::point(screen_bounds.origin.x - px(40.0), screen_bounds.center().y);
        cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_up(outside, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        let t1_after_out = cx.update(|_, cx| {
            assert_eq!(scope.read(cx).dragging_cursor, None);
            scope.read(cx).cursors().t1_div
        });
        cx.simulate_mouse_move(target, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!((scope.read(cx).cursors().t1_div - t1_after_out).abs() < 1e-12);
        });
    }

    #[gpui::test]
    fn single_trigger_view_clears_held_trigger_time_on_rearm_mode_change_and_clear(
        cx: &mut TestAppContext,
    ) {
        let (mut tx_a, rx_a) = SampleRing::split();
        let (mut tx_b, rx_b) = SampleRing::split();
        let (scope, cx) = cx.add_window_view(|_, _| {
            OscilloscopeView::with_channels(&GRAPHITE, Some(rx_a), Some(rx_b))
        });
        cx.simulate_resize(size(px(SCOPE_WIDTH), px(SCOPE_HEIGHT)));
        cx.run_until_parked();

        cx.update(|_, cx| {
            scope.update(cx, |s, cx| s.set_trigger_mode(TriggerMode::Single, cx));
        });

        for (sa, sb) in sine_samples(723.4, 1.5, 0.0, 100_000.0, 4_000)
            .into_iter()
            .zip(sine_samples(723.4, 0.5, 0.0, 100_000.0, 4_000))
        {
            assert!(tx_a.push(sa));
            assert!(tx_b.push(sb));
        }

        cx.update(|_, cx| {
            scope.update(cx, |s, _| {
                assert_eq!(s.drain_now(), 8_000);
            });
            let s = scope.read(cx);
            assert!(s.measurements().triggered);
            assert!(s.measurements().trigger_time_s.is_some());
            assert!(s.state.borrow().held_trigger_time_s.is_some());
        });

        // Push > 65,536 post-trigger samples through `drain_now` and verify preserved hold.
        let mut idx = 4_000usize;
        let expected_m = cx.update(|_, cx| scope.read(cx).measurements());
        for _ in 0..35 {
            for _ in 0..2_000 {
                let t = idx as f64 / 100_000.0;
                assert!(tx_a.push(Sample { t, y: -4.5 }));
                assert!(tx_b.push(Sample { t, y: 4.5 }));
                idx += 1;
            }
            cx.update(|_, cx| {
                scope.update(cx, |s, _| {
                    assert_eq!(s.drain_now(), 4_000);
                });
            });
        }
        cx.update(|_, cx| {
            let s = scope.read(cx);
            assert_eq!(s.dropped_counts(), (0, 0));
            assert_eq!(s.measurements(), expected_m);
        });

        // Raise trigger level above signal before re-arming so `recompute_display()` does not
        // immediately re-trigger on the retained sine wave in `history_a`, and verify
        // `rearm_single_trigger` clears `held_trigger_time_s` and `held_window`.
        cx.update(|_, cx| {
            scope.update(cx, |s, cx| {
                s.set_trigger_level(10.0, cx);
                s.rearm_single_trigger(cx);
            });
            let s = scope.read(cx);
            assert!(s.trigger().single_armed);
            assert_eq!(s.state.borrow().held_window, None);
            assert_eq!(s.state.borrow().held_trigger_time_s, None);
            assert_eq!(s.measurements().trigger_time_s, None);
        });

        // Capture in Normal mode, keep holding while trigger level is raised above signal, then
        // verify `set_trigger_mode` clears `held_trigger_time_s` and `held_window`.
        cx.update(|_, cx| {
            scope.update(cx, |s, cx| {
                s.set_trigger_level(0.0, cx);
                s.set_trigger_mode(TriggerMode::Normal, cx);
            });
            let trig_t = scope
                .read(cx)
                .measurements()
                .trigger_time_s
                .expect("Normal trigger_time_s");
            assert_eq!(
                scope.read(cx).state.borrow().held_trigger_time_s,
                Some(trig_t)
            );

            scope.update(cx, |s, cx| s.set_trigger_level(10.0, cx));
            assert_eq!(scope.read(cx).measurements().trigger_time_s, Some(trig_t));

            scope.update(cx, |s, cx| s.set_trigger_mode(TriggerMode::Single, cx));
            let s = scope.read(cx);
            assert_eq!(s.state.borrow().held_window, None);
            assert_eq!(s.state.borrow().held_trigger_time_s, None);
            assert_eq!(s.measurements().trigger_time_s, None);
        });

        // Re-capture on Single, then verify `clear()` clears `held_trigger_time_s`.
        cx.update(|_, cx| {
            scope.update(cx, |s, cx| {
                s.set_trigger_level(0.0, cx);
                s.rearm_single_trigger(cx);
            });
            assert!(scope.read(cx).state.borrow().held_trigger_time_s.is_some());
            scope.update(cx, |s, cx| s.clear(cx));
            let s = scope.read(cx);
            assert_eq!(s.state.borrow().held_window, None);
            assert_eq!(s.state.borrow().held_trigger_time_s, None);
            assert_eq!(s.measurements().trigger_time_s, None);
        });
    }
}
