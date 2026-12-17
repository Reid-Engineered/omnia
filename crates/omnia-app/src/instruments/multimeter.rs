//! Floating Multimeter (`XMM1`) instrument view (`SD4`, `UK10`, `S3.4`).
//!
//! Renders a 2-terminal bench multimeter inside `U4.1`'s floating frame (`InstrumentLayer::set_content`):
//! - Five-detent rotary selector: `DC V`, `AC V`, `DC I`, `AC I`, `R` (`UQ14`/`UG16` shared activation).
//! - Auto-ranging SI numeric readout on `meter/glass` using `omnia-theme` tokens only (`UINV1`).
//! - Extraction helpers for [`SimResult`] operating-point, DC sweep, and transient waveforms (`STC-lin-01`).

use crate::{
    actions::InstrumentKind,
    key_target::{KeyTargetRouter, Nav},
    theme::{self, ThemeObserver},
    widgets::{
        ButtonVariant, TextButton,
        button::{activation, no_pointer_focus},
    },
};
use gpui::{
    Context, DispatchPhase, ElementId, EventEmitter, FontWeight, HitboxBehavior, HitboxId,
    IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement, PathBuilder, Pixels,
    Point, Render, Role, SharedString, Subscription, TextRun, Window, canvas, div, font, point,
    prelude::*, px,
};
use omnia_sim::{
    MultimeterFunction, Sample, SimError, SimResult, Trace, TraceKind, measure,
    ohmmeter_resistance_from_voltage,
};
use std::rc::Rc;

/// Measurement mode for the floating multimeter (`XMM1`, `SD4`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MultimeterMode {
    #[default]
    DcV,
    AcV,
    DcI,
    AcI,
    Resistance,
}

impl MultimeterMode {
    pub const ALL: [Self; 5] = [Self::DcV, Self::AcV, Self::DcI, Self::AcI, Self::Resistance];

    /// Short mode button label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::DcV => "DC V",
            Self::AcV => "AC V",
            Self::DcI => "DC I",
            Self::AcI => "AC I",
            Self::Resistance => "R",
        }
    }

    /// Descriptive screen sub-label for the active mode.
    pub const fn screen_tag(self) -> &'static str {
        match self {
            Self::DcV => "DC VOLTAGE",
            Self::AcV => "AC RMS VOLTAGE",
            Self::DcI => "DC CURRENT",
            Self::AcI => "AC RMS CURRENT",
            Self::Resistance => "RESISTANCE",
        }
    }

    /// Base SI unit symbol for this mode.
    pub const fn base_unit(self) -> &'static str {
        match self {
            Self::DcV => "V",
            Self::AcV => "Vrms",
            Self::DcI => "A",
            Self::AcI => "Arms",
            Self::Resistance => "Ω",
        }
    }

    /// Debug selector suffix for this mode button.
    pub const fn selector(self) -> &'static str {
        match self {
            Self::DcV => "xmm1-mode-dc-v",
            Self::AcV => "xmm1-mode-ac-v",
            Self::DcI => "xmm1-mode-dc-i",
            Self::AcI => "xmm1-mode-ac-i",
            Self::Resistance => "xmm1-mode-r",
        }
    }

    /// Underlying electrical measurement family (`SD10`, `SQ5`).
    pub const fn function(self) -> MultimeterFunction {
        match self {
            Self::DcV | Self::AcV => MultimeterFunction::Voltage,
            Self::DcI | Self::AcI => MultimeterFunction::Current,
            Self::Resistance => MultimeterFunction::Resistance,
        }
    }
}

/// Events emitted by [`MultimeterView`] when the user changes mode or input-loading settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MultimeterEvent {
    /// Selected measurement mode changed (`DC V`, `AC V`, `DC I`, `AC I`, `R`).
    ModeChanged(MultimeterMode),
    /// User toggled `ideal_open` (`SQ5`) for the active sheet's `XMM1` part.
    ToggleIdealOpen(bool),
}

/// Active input-loading configuration mirrored from the sheet's primary `XMM1` part (`SQ5`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MultimeterInputConfig {
    /// Configured `input_resistance` parameter in ohms (default `10 MΩ`).
    pub input_resistance_ohm: f64,
    /// Whether `ideal_open` is enabled (`∞` input impedance, zero probe loading).
    pub ideal_open: bool,
    /// Whether an `XMM` part is placed on the active sheet (enables toggling `ideal_open`).
    pub sheet_part_present: bool,
}

impl Default for MultimeterInputConfig {
    fn default() -> Self {
        Self {
            input_resistance_ohm: 10e6,
            ideal_open: false,
            sheet_part_present: false,
        }
    }
}

/// Formats an input resistance value compactly (e.g. `10e6` → `"10 MΩ"`, `4.7e6` → `"4.7 MΩ"`).
pub fn format_input_resistance(ohms: f64) -> String {
    if !ohms.is_finite() || ohms <= 0.0 {
        return "— Ω".to_owned();
    }
    let idx = SI_PREFIXES
        .iter()
        .rposition(|(scale, _)| ohms >= *scale)
        .unwrap_or(0);
    let (scale, prefix) = SI_PREFIXES[idx];
    let scaled = ohms / scale;
    let rounded = (scaled * 100.0).round() / 100.0;
    let num = if (rounded - rounded.round()).abs() < 1e-6 {
        format!("{:.0}", rounded.round())
    } else if ((rounded * 10.0) - (rounded * 10.0).round()).abs() < 1e-6 {
        format!("{rounded:.1}")
    } else {
        format!("{rounded:.2}")
    };
    format!("{num} {prefix}Ω")
}

/// Measured quantities held by [`MultimeterView`] across all five modes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MultimeterReading {
    pub dc_v: Option<f64>,
    pub ac_v_rms: Option<f64>,
    pub dc_i: Option<f64>,
    pub ac_i_rms: Option<f64>,
    pub resistance_ohm: Option<f64>,
}

impl MultimeterReading {
    /// Returns the raw numeric reading for `mode`, if available.
    pub const fn value_for(self, mode: MultimeterMode) -> Option<f64> {
        match mode {
            MultimeterMode::DcV => self.dc_v,
            MultimeterMode::AcV => self.ac_v_rms,
            MultimeterMode::DcI => self.dc_i,
            MultimeterMode::AcI => self.ac_i_rms,
            MultimeterMode::Resistance => self.resistance_ohm,
        }
    }
}

/// Formatted auto-ranging readout (`numeric` + prefixed `unit`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormattedReading {
    pub numeric: String,
    pub unit: String,
}

impl FormattedReading {
    /// Combined readout string (for example `"6.667 V"`, `"952.4 mV"`, `"-8.095 mA"`, `"—"`).
    pub fn display(&self) -> String {
        if self.unit.is_empty() {
            self.numeric.clone()
        } else {
            format!("{} {}", self.numeric, self.unit)
        }
    }
}

const SI_PREFIXES: [(f64, &str); 8] = [
    (1e-12, "p"),
    (1e-9, "n"),
    (1e-6, "µ"),
    (1e-3, "m"),
    (1.0, ""),
    (1e3, "k"),
    (1e6, "M"),
    (1e9, "G"),
];

/// Formats a numeric multimeter value with automatic SI prefix scaling and 4 significant digits.
pub fn format_reading(value: Option<f64>, mode: MultimeterMode) -> FormattedReading {
    let base_unit = mode.base_unit();
    let Some(raw) = value else {
        return FormattedReading {
            numeric: "—".to_owned(),
            unit: base_unit.to_owned(),
        };
    };
    if raw.is_nan() {
        return FormattedReading {
            numeric: "—".to_owned(),
            unit: base_unit.to_owned(),
        };
    }
    if raw.is_infinite() {
        return FormattedReading {
            numeric: "OL".to_owned(),
            unit: base_unit.to_owned(),
        };
    }

    let abs = raw.abs();
    if abs < 1e-15 {
        return FormattedReading {
            numeric: "0.000".to_owned(),
            unit: base_unit.to_owned(),
        };
    }

    let mut idx = SI_PREFIXES
        .iter()
        .rposition(|(scale, _)| abs >= *scale)
        .unwrap_or(0);

    let sign = if raw < 0.0 { "-" } else { "" };
    loop {
        let (scale, prefix) = SI_PREFIXES[idx];
        let scaled = abs / scale;
        let decimals = if scaled < 10.0 {
            3
        } else if scaled < 100.0 {
            2
        } else {
            1
        };
        let mut formatted = format!("{scaled:.decimals$}");
        // Keep exact 4 significant digits when rounding crosses 10.0 or 100.0
        // (e.g. 9.9999 kΩ -> 10.00 kΩ, 99.999 V -> 100.0 V).
        if decimals == 3 && formatted.starts_with("10.") {
            formatted = format!("{scaled:.2}");
        } else if decimals == 2 && formatted.starts_with("100.") {
            formatted = format!("{scaled:.1}");
        }
        // Promote to the next SI prefix when rounding hits 1000.0 (e.g. 999.99 mV -> 1.000 V).
        if formatted.starts_with("1000") && idx + 1 < SI_PREFIXES.len() {
            idx += 1;
            continue;
        }
        return FormattedReading {
            numeric: format!("{sign}{formatted}"),
            unit: format!("{prefix}{base_unit}"),
        };
    }
}

/// Time-weighted AC-coupled RMS of a piecewise-linear trace (`sqrt(mean((y - vavg)^2))`).
fn ac_rms(samples: &[Sample]) -> Option<f64> {
    let mean = measure::vavg(samples)?;
    if samples.len() == 1 {
        return Some(0.0);
    }
    let first_t = samples.first()?.t;
    let last_t = samples.last()?.t;
    let span = last_t - first_t;
    if !span.is_finite() || span <= 0.0 {
        return None;
    }
    let mut scale = 0.0_f64;
    for s in samples {
        let d = (s.y - mean).abs();
        if !d.is_finite() {
            return None;
        }
        scale = scale.max(d);
    }
    if scale == 0.0 {
        return Some(0.0);
    }
    let mut total = 0.0;
    for pair in samples.windows(2) {
        let dt = pair[1].t - pair[0].t;
        if dt < 0.0 || !dt.is_finite() {
            return None;
        }
        if dt == 0.0 {
            continue;
        }
        let a = (pair[0].y - mean) / scale;
        let b = (pair[1].y - mean) / scale;
        total += (dt / span) * ((a * a + a * b + b * b) / 3.0);
    }
    let rms = total.max(0.0).sqrt() * scale;
    rms.is_finite().then_some(rms)
}

/// Extracts `(dc, ac_rms)` from a single real-valued simulation trace.
fn extract_dc_and_ac(trace: &Trace) -> (Option<f64>, Option<f64>) {
    match trace {
        Trace::Real(TraceKind::OperatingPoint, samples) | Trace::Real(TraceKind::Dc, samples) => {
            let dc = samples.last().and_then(|s| s.y.is_finite().then_some(s.y));
            (dc, None)
        }
        Trace::Real(TraceKind::Transient, samples) => (measure::vavg(samples), ac_rms(samples)),
        Trace::Ac(_) => (None, None),
    }
}

/// Computes a [`MultimeterReading`] from `result` using optional voltage (`v_signal`) and
/// branch-current (`i_signal`) trace names.
pub fn compute_reading_from_result(
    result: &SimResult,
    v_signal: Option<&str>,
    i_signal: Option<&str>,
) -> Result<MultimeterReading, SimError> {
    let (dc_v, ac_v_rms) = match v_signal {
        Some(name) => extract_dc_and_ac(result.trace(name)?),
        None => (None, None),
    };
    let (dc_i, ac_i_rms) = match i_signal {
        Some(name) => extract_dc_and_ac(result.trace(name)?),
        None => (None, None),
    };
    let resistance_ohm = match (dc_v, dc_i) {
        (Some(v), Some(i)) if i.abs() > 1e-15 => Some((v / i).abs()),
        (Some(_), Some(_)) => Some(f64::INFINITY),
        _ => None,
    };
    Ok(MultimeterReading {
        dc_v,
        ac_v_rms,
        dc_i,
        ac_i_rms,
        resistance_ohm,
    })
}

/// Computes a differential [`MultimeterReading`] between `pos_signal` and `neg_signal`, plus
/// optional branch current `i_signal`.
pub fn compute_diff_reading_from_result(
    result: &SimResult,
    pos_signal: &str,
    neg_signal: &str,
    i_signal: Option<&str>,
) -> Result<MultimeterReading, SimError> {
    let (dc_v, ac_v_rms) = match (result.trace(pos_signal)?, result.trace(neg_signal)?) {
        (
            Trace::Real(TraceKind::OperatingPoint, pos),
            Trace::Real(TraceKind::OperatingPoint, neg),
        )
        | (Trace::Real(TraceKind::Dc, pos), Trace::Real(TraceKind::Dc, neg)) => {
            let v = match (pos.last(), neg.last()) {
                (Some(a), Some(b)) if a.y.is_finite() && b.y.is_finite() => Some(a.y - b.y),
                _ => None,
            };
            (v, None)
        }
        (Trace::Real(TraceKind::Transient, pos), Trace::Real(TraceKind::Transient, neg))
            if pos.len() == neg.len() && pos.iter().zip(neg).all(|(a, b)| a.t == b.t) =>
        {
            let diff: Vec<Sample> = pos
                .iter()
                .zip(neg)
                .map(|(a, b)| Sample {
                    t: a.t,
                    y: a.y - b.y,
                })
                .collect();
            (measure::vavg(&diff), ac_rms(&diff))
        }
        _ => (None, None),
    };
    let (dc_i, ac_i_rms) = match i_signal {
        Some(name) => extract_dc_and_ac(result.trace(name)?),
        None => (None, None),
    };
    let resistance_ohm = match (dc_v, dc_i) {
        (Some(v), Some(i)) if i.abs() > 1e-15 => Some((v / i).abs()),
        (Some(_), Some(_)) => Some(f64::INFINITY),
        _ => None,
    };
    Ok(MultimeterReading {
        dc_v,
        ac_v_rms,
        dc_i,
        ac_i_rms,
        resistance_ohm,
    })
}

/// Computes a branch-current [`MultimeterReading`] from an `SD10` zero-volt ammeter trace (`DC I`
/// and `AC I` only; voltage and resistance stay `None`).
pub fn compute_current_reading_from_result(
    result: &SimResult,
    i_signal: &str,
) -> Result<MultimeterReading, SimError> {
    let (dc_i, ac_i_rms) = extract_dc_and_ac(result.trace(i_signal)?);
    Ok(MultimeterReading {
        dc_v: None,
        ac_v_rms: None,
        dc_i,
        ac_i_rms,
        resistance_ohm: None,
    })
}

/// Computes a resistance-only [`MultimeterReading`] from the terminal differential DC voltage
/// measured during an `SD10` [`MultimeterFunction::Resistance`] solve.
pub fn compute_ohmmeter_reading_from_voltage(v_diff: Option<f64>) -> MultimeterReading {
    MultimeterReading {
        dc_v: None,
        ac_v_rms: None,
        dc_i: None,
        ac_i_rms: None,
        resistance_ohm: v_diff.and_then(ohmmeter_resistance_from_voltage),
    }
}

/// Bounded selector state: preview never changes the electrical measurement family.
#[derive(Clone, Copy, Debug)]
struct DialDrag {
    last_angle: f32,
    angle: f32,
    index: usize,
    direction: i8,
}

impl DialDrag {
    fn start(angle: f32, mode: MultimeterMode) -> Option<Self> {
        (angle.abs() <= 142.5).then_some(Self {
            last_angle: angle,
            angle,
            index: mode.index(),
            direction: 0,
        })
    }

    fn update(&mut self, angle: f32) -> MultimeterMode {
        let delta = (angle - self.last_angle + 180.0).rem_euclid(360.0) - 180.0;
        self.last_angle = angle;
        self.angle = (self.angle + delta).clamp(-114.0, 114.0);
        // Keep the current detent at the midpoint; 3° hysteresis prevents chatter.
        while self.index < 4
            && self.angle
                > -114.0
                    + self.index as f32 * 57.0
                    + 28.5
                    + if self.direction < 0 { 3.0 } else { 0.0 }
        {
            self.index += 1;
            self.direction = 1;
        }
        while self.index > 0
            && self.angle
                < -114.0 + self.index as f32 * 57.0
                    - 28.5
                    - if self.direction > 0 { 3.0 } else { 0.0 }
        {
            self.index -= 1;
            self.direction = -1;
        }
        MultimeterMode::ALL[self.index]
    }
}

impl MultimeterMode {
    fn index(self) -> usize {
        Self::ALL.iter().position(|mode| *mode == self).unwrap()
    }

    fn angle(self) -> f32 {
        -114.0 + self.index() as f32 * 57.0
    }

    fn dial_label(self) -> &'static str {
        match self {
            Self::DcV => "V⎓",
            Self::AcV => "V∿",
            Self::DcI => "A⎓",
            Self::AcI => "A∿",
            Self::Resistance => "Ω",
        }
    }
}

/// Numeric AUTO range, independent of rounded display text (SD4).
fn auto_range(value: Option<f64>) -> Option<(f64, usize)> {
    let value = value.filter(|v| v.is_finite())?.abs();
    if value == 0.0 {
        return Some((1.0, 0));
    }
    let decade = 10.0_f64.powf(value.log10().floor());
    let full = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|n| n * decade)
        .find(|n| *n >= value && n.is_finite())?;
    Some((
        full,
        (40.0 * (value / full)).round().clamp(0.0, 40.0) as usize,
    ))
}

/// Floating Multimeter view (`XMM1`) designed to mount inside `U4.1`'s `FloatingFrame`.
pub struct MultimeterView {
    mode: MultimeterMode,
    preview: Option<MultimeterMode>,
    drag: Option<DialDrag>,
    dial_center: Point<Pixels>,
    dial_hitbox: Option<HitboxId>,
    activation_observer: Option<Subscription>,
    reading: MultimeterReading,
    input_config: MultimeterInputConfig,
    status_hint: Option<SharedString>,
    theme_observer: ThemeObserver,
    renders: u64,
}

impl EventEmitter<MultimeterEvent> for MultimeterView {}

impl Default for MultimeterView {
    fn default() -> Self {
        Self::new()
    }
}

impl MultimeterView {
    pub fn new() -> Self {
        Self {
            mode: MultimeterMode::default(),
            preview: None,
            drag: None,
            dial_center: Point::default(),
            dial_hitbox: None,
            activation_observer: None,
            reading: MultimeterReading::default(),
            input_config: MultimeterInputConfig::default(),
            status_hint: None,
            theme_observer: ThemeObserver::default(),
            renders: 0,
        }
    }

    pub fn mode(&self) -> MultimeterMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: MultimeterMode, cx: &mut Context<Self>) {
        self.cancel_drag(cx);
        if self.mode != mode {
            self.mode = mode;
            cx.emit(MultimeterEvent::ModeChanged(mode));
            cx.notify();
        }
    }

    /// Initializes the selected mode without emitting [`MultimeterEvent::ModeChanged`] (for
    /// restoring persisted per-sheet mode when reopening the floating frame).
    pub fn set_mode_silent(&mut self, mode: MultimeterMode, cx: &mut Context<Self>) {
        self.cancel_drag(cx);
        if self.mode != mode {
            self.mode = mode;
            cx.notify();
        }
    }

    pub fn input_config(&self) -> MultimeterInputConfig {
        self.input_config
    }

    pub fn set_input_config(&mut self, config: MultimeterInputConfig, cx: &mut Context<Self>) {
        if self.input_config != config {
            self.input_config = config;
            cx.notify();
        }
    }

    pub fn status_hint(&self) -> Option<&str> {
        self.status_hint.as_deref()
    }

    pub fn set_status_hint(&mut self, hint: Option<SharedString>, cx: &mut Context<Self>) {
        if self.status_hint != hint {
            self.status_hint = hint;
            cx.notify();
        }
    }

    pub fn reading(&self) -> MultimeterReading {
        self.reading
    }

    pub fn set_reading(&mut self, reading: MultimeterReading, cx: &mut Context<Self>) {
        if self.reading != reading {
            self.reading = reading;
            cx.notify();
        }
    }

    fn display_mode(&self) -> MultimeterMode {
        self.preview.unwrap_or(self.mode)
    }

    fn cancel_drag(&mut self, cx: &mut Context<Self>) {
        self.drag = None;
        if self.preview.take().is_some() {
            cx.notify();
        }
    }

    fn dial_angle(&self, position: Point<Pixels>) -> Option<f32> {
        let dx = f32::from(position.x - self.dial_center.x);
        let dy = f32::from(position.y - self.dial_center.y);
        (dx * dx + dy * dy >= 100.0).then(|| dx.atan2(-dy).to_degrees())
    }

    /// Updates the displayed readings from a [`SimResult`], preserving `mode`.
    pub fn update_from_result(
        &mut self,
        result: &SimResult,
        v_signal: Option<&str>,
        i_signal: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<(), SimError> {
        let next = compute_reading_from_result(result, v_signal, i_signal)?;
        self.set_reading(next, cx);
        Ok(())
    }

    /// Updates the displayed readings from a differential voltage pair in [`SimResult`].
    pub fn update_from_diff_result(
        &mut self,
        result: &SimResult,
        pos_signal: &str,
        neg_signal: &str,
        i_signal: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<(), SimError> {
        let next = compute_diff_reading_from_result(result, pos_signal, neg_signal, i_signal)?;
        self.set_reading(next, cx);
        Ok(())
    }

    /// Clears the measured values (for example when results become stale or reset).
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.cancel_drag(cx);
        self.set_reading(MultimeterReading::default(), cx);
    }

    /// Formatted readout for the currently selected mode.
    pub fn formatted(&self) -> FormattedReading {
        format_reading(
            self.reading.value_for(self.display_mode()),
            self.display_mode(),
        )
    }

    /// Number of times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }
}

impl Render for MultimeterView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        if self.activation_observer.is_none() {
            self.activation_observer =
                Some(cx.observe_window_activation(window, |view, window, cx| {
                    if !window.is_window_active() {
                        view.cancel_drag(cx);
                        window.release_pointer();
                    }
                }));
        }
        let active = self.theme_observer.theme(cx);
        let formatted = self.formatted();
        let owner = cx.weak_entity();
        let screen_readout = formatted.display();
        let status_hint = self.status_hint.clone();

        // Register only meter navigation; all other instruments retain U4.5 routing.
        if let Some(router) = KeyTargetRouter::for_window(window, cx) {
            let owner = owner.clone();
            router.update(cx, |router, _| {
                router.set_instrument_navigation(
                    super::layer::key_target(InstrumentKind::Multimeter),
                    Rc::new(move |nav, window, cx| {
                        owner
                            .update(cx, |view, cx| match nav {
                                Nav::Cancel if view.drag.is_some() => {
                                    view.cancel_drag(cx);
                                    window.release_pointer();
                                    true
                                }
                                Nav::Left | Nav::Down | Nav::Right | Nav::Up => {
                                    let index = view.mode.index() as isize
                                        + if matches!(nav, Nav::Left | Nav::Down) {
                                            -1
                                        } else {
                                            1
                                        };
                                    view.set_mode(
                                        MultimeterMode::ALL[index.clamp(0, 4) as usize],
                                        cx,
                                    );
                                    true
                                }
                                _ => false,
                            })
                            .unwrap_or(false)
                    }),
                )
            });
        }
        let mode = self.display_mode();
        let mut dial = no_pointer_focus(div().id("xmm1-dial"))
            .role(Role::Group)
            .aria_label("Multimeter function selector")
            .debug_selector(|| "xmm1-dial".into())
            .absolute()
            .left(px(174.0))
            .top(px(25.0))
            .w(px(144.0))
            .h(px(130.0));
        for choice in MultimeterMode::ALL {
            let angle = choice.angle().to_radians();
            let owner = owner.clone();
            let id: ElementId = choice.selector().into();
            let label = div()
                .id(id.clone())
                .debug_selector(move || choice.selector().into())
                .role(Role::Button)
                .aria_label(choice.screen_tag())
                .aria_toggled(if mode == choice {
                    gpui::Toggled::True
                } else {
                    gpui::Toggled::False
                })
                .w(px(30.0))
                .h(px(20.0))
                .flex()
                .items_center()
                .justify_center()
                .font_family("Inter")
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::color(if mode == choice {
                    active.meter_index
                } else {
                    active.meter_label
                }))
                .cursor_pointer()
                .child(choice.dial_label());
            let label = activation(
                label,
                &id,
                Some(Rc::new(move |_, _, cx| {
                    owner.update(cx, |view, cx| view.set_mode(choice, cx)).ok();
                })),
                window,
                cx,
            );
            dial = dial.child(
                div()
                    .absolute()
                    .left(px(75.0 + 56.0 * angle.sin() - 15.0))
                    .top(px(64.0 - 56.0 * angle.cos() - 10.0))
                    .child(label),
            );
        }

        let dial_owner = owner.clone();
        let paint_owner = owner.clone();
        dial = dial.child(
            no_pointer_focus(div().id("xmm1-knob"))
                .debug_selector(|| "xmm1-knob".into())
                .absolute()
                .left(px(37.0))
                .top(px(26.0))
                .size(px(76.0))
                .rounded_full()
                .bg(theme::color(active.meter_recess))
                .p(px(3.0))
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    dial_owner
                        .update(cx, |view, _| {
                            view.drag = view
                                .dial_angle(event.position)
                                .and_then(|angle| DialDrag::start(angle, view.mode));
                            if view.drag.is_some()
                                && let Some(hitbox) = view.dial_hitbox
                            {
                                window.capture_pointer(hitbox);
                            }
                        })
                        .ok();
                })
                .child(
                    div()
                        .size_full()
                        .rounded_full()
                        .bg(theme::color(active.meter_knob))
                        .child(
                            canvas(
                                |bounds, window, _| {
                                    window.insert_hitbox(bounds, HitboxBehavior::Normal)
                                },
                                move |bounds, hitbox, window, cx| {
                                    paint_owner
                                        .update(cx, |view, _| {
                                            // Hitbox ids change when this view repaints. Keep a
                                            // live captured gesture bound to the replacement,
                                            // without reclaiming capture after another owner took it.
                                            if view.drag.is_some()
                                                && view.dial_hitbox.is_some()
                                                && window.captured_hitbox() == view.dial_hitbox
                                            {
                                                window.capture_pointer(hitbox.id);
                                            }
                                            view.dial_center = bounds.center();
                                            view.dial_hitbox = Some(hitbox.id);
                                        })
                                        .ok();
                                    let center = bounds.center();
                                    let angle = mode.angle().to_radians();
                                    let mut grip = PathBuilder::stroke(px(15.0));
                                    grip.move_to(
                                        center
                                            - point(
                                                px(angle.sin() * 24.0),
                                                px(-angle.cos() * 24.0),
                                            ),
                                    );
                                    grip.line_to(
                                        center
                                            + point(
                                                px(angle.sin() * 24.0),
                                                px(-angle.cos() * 24.0),
                                            ),
                                    );
                                    if let Ok(path) = grip.build() {
                                        window.paint_path(path, theme::color(active.meter_recess));
                                    }
                                    let mut index = PathBuilder::stroke(px(3.0));
                                    index.move_to(
                                        center
                                            + point(
                                                px(angle.sin() * 17.0),
                                                px(-angle.cos() * 17.0),
                                            ),
                                    );
                                    index.line_to(
                                        center
                                            + point(
                                                px(angle.sin() * 29.0),
                                                px(-angle.cos() * 29.0),
                                            ),
                                    );
                                    if let Ok(path) = index.build() {
                                        window.paint_path(path, theme::color(active.meter_index));
                                    }
                                    let move_owner = paint_owner.clone();
                                    window.on_mouse_event(
                                        move |event: &MouseMoveEvent, phase, window, cx| {
                                            if phase != DispatchPhase::Capture {
                                                return;
                                            }
                                            move_owner
                                                .update(cx, |view, cx| {
                                                    if view.drag.is_some() {
                                                        cx.stop_propagation();
                                                    }
                                                    if event.pressed_button
                                                        != Some(MouseButton::Left)
                                                        || window.captured_hitbox()
                                                            != view.dial_hitbox
                                                    {
                                                        view.cancel_drag(cx);
                                                        return;
                                                    }
                                                    if let Some(angle) =
                                                        view.dial_angle(event.position)
                                                        && let Some(drag) = &mut view.drag
                                                    {
                                                        let next = drag.update(angle);
                                                        if view.preview != Some(next) {
                                                            view.preview = Some(next);
                                                            cx.notify();
                                                        }
                                                    }
                                                })
                                                .ok();
                                        },
                                    );
                                    let up_owner = paint_owner.clone();
                                    window.on_mouse_event(
                                        move |event: &MouseUpEvent, phase, window, cx| {
                                            if phase != DispatchPhase::Capture
                                                || event.button != MouseButton::Left
                                            {
                                                return;
                                            }
                                            up_owner
                                                .update(cx, |view, cx| {
                                                    if view.drag.is_some() {
                                                        cx.stop_propagation();
                                                        if window.captured_hitbox()
                                                            == view.dial_hitbox
                                                        {
                                                            let next =
                                                                view.preview.unwrap_or(view.mode);
                                                            view.set_mode(next, cx);
                                                        } else {
                                                            view.cancel_drag(cx);
                                                        }
                                                    }
                                                })
                                                .ok();
                                        },
                                    );
                                },
                            )
                            .size_full(),
                        ),
                ),
        );

        let input_bar = match self.mode.function() {
            MultimeterFunction::Voltage => {
                let ideal = self.input_config.ideal_open;
                let load_text = if ideal {
                    "LOAD  IDEAL (∞)".to_owned()
                } else {
                    format!(
                        "LOAD  {}",
                        format_input_resistance(self.input_config.input_resistance_ohm)
                    )
                };
                let load_color = if ideal {
                    theme::color(active.meter_index)
                } else {
                    theme::color(active.meter_label)
                };
                let toggle_owner = owner.clone();
                let next_ideal = !ideal;
                let tooltip: SharedString = if !self.input_config.sheet_part_present {
                    "Place XMM1 on the sheet to configure input loading".into()
                } else if ideal {
                    format!(
                        "Ideal open input active (∞ Ω). Click to restore {} probe loading (SQ5).",
                        format_input_resistance(self.input_config.input_resistance_ohm)
                    )
                    .into()
                } else {
                    format!(
                        "Realistic {} probe loading to ground per lead (SQ5). Click for ideal open (∞ Ω).",
                        format_input_resistance(self.input_config.input_resistance_ohm)
                    )
                    .into()
                };
                div()
                    .id("xmm1-input-bar")
                    .debug_selector(|| "xmm1-input-bar".to_owned())
                    .flex()
                    .flex_none()
                    .h(px(14.0))
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("xmm1-load-label")
                            .debug_selector(|| "xmm1-load-label".to_owned())
                            .font_family("Source Code Pro")
                            .text_size(px(10.0))
                            .text_color(load_color)
                            .child(load_text),
                    )
                    .child(
                        TextButton::new("xmm1-ideal-toggle", "Ideal (∞)")
                            .variant(if ideal {
                                ButtonVariant::Primary
                            } else {
                                ButtonVariant::Plain
                            })
                            .active(ideal)
                            .disabled(!self.input_config.sheet_part_present)
                            .height(px(14.0))
                            .padding_x(px(7.0))
                            .radius(px(5.0))
                            .aria_label("Ideal open input")
                            .tooltip(tooltip)
                            .on_click(move |_, _, cx| {
                                toggle_owner
                                    .update(cx, |_, cx| {
                                        cx.emit(MultimeterEvent::ToggleIdealOpen(next_ideal));
                                    })
                                    .ok();
                            }),
                    )
            }
            MultimeterFunction::Current => div()
                .id("xmm1-input-bar")
                .debug_selector(|| "xmm1-input-bar".to_owned())
                .flex()
                .flex_none()
                .h(px(14.0))
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .id("xmm1-load-label")
                        .debug_selector(|| "xmm1-load-label".to_owned())
                        .font_family("Source Code Pro")
                        .text_size(px(10.0))
                        .text_color(theme::color(active.meter_label))
                        .child("SHUNT  0 Ω (V = 0)"),
                )
                .child(
                    div()
                        .font_family("Source Code Pro")
                        .text_size(px(10.0))
                        .text_color(theme::color(active.meter_label))
                        .child("SERIES"),
                ),
            MultimeterFunction::Resistance => div()
                .id("xmm1-input-bar")
                .debug_selector(|| "xmm1-input-bar".to_owned())
                .flex()
                .flex_none()
                .h(px(14.0))
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .id("xmm1-load-label")
                        .debug_selector(|| "xmm1-load-label".to_owned())
                        .font_family("Source Code Pro")
                        .text_size(px(10.0))
                        .text_color(theme::color(active.meter_label))
                        .child("TEST  100 µA"),
                )
                .child(
                    div()
                        .font_family("Source Code Pro")
                        .text_size(px(10.0))
                        .text_color(theme::color(active.meter_label))
                        .child("DE-ENERGIZED"),
                ),
        };

        let value = self.reading.value_for(mode);
        let range = auto_range(value);
        let range_label = range
            .map(|(full, _)| {
                // Use the reading's prefix for both scales, including decade boundaries.
                let unit = mode.base_unit();
                let prefix = formatted.unit.strip_suffix(unit).unwrap_or("");
                let scale = SI_PREFIXES
                    .iter()
                    .find(|(_, p)| *p == prefix)
                    .map_or(1.0, |(s, _)| *s);
                format!("{} {}", full / scale, formatted.unit)
            })
            .unwrap_or_else(|| "—".into());
        let text: SharedString = formatted.numeric.clone().into();
        let run = TextRun {
            len: text.len(),
            font: gpui::Font {
                weight: FontWeight::SEMIBOLD,
                ..font("Source Code Pro")
            },
            color: theme::color(active.meter_ink),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let width = window
            .text_system()
            .shape_line(text, px(30.0), &[run], None)
            .width();
        let numeric_size = (30.0 * 134.0 / f32::from(width).max(134.0)).min(30.0);
        let status_hint = status_hint.or_else(|| value.is_none().then(|| "Run simulation".into()));
        let screen = div()
            .id("xmm1-screen")
            .debug_selector(|| "xmm1-screen".into())
            .absolute()
            .left(px(14.0))
            .top(px(15.0))
            .w(px(160.0))
            .h(px(148.0))
            .rounded(px(4.0))
            .border_4()
            .border_color(theme::color(active.meter_recess))
            .bg(theme::color(active.meter_glass))
            .text_color(theme::color(active.meter_ink))
            .font_family("Source Code Pro")
            .p(px(9.0))
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_size(px(9.0))
                    .child("AUTO")
                    .child(match mode {
                        MultimeterMode::AcV | MultimeterMode::AcI => "AC RMS",
                        MultimeterMode::Resistance => "RESISTANCE",
                        _ => "DC",
                    }),
            )
            .child(
                div()
                    .id("xmm1-readout")
                    .debug_selector(|| "xmm1-readout".into())
                    .aria_label(screen_readout)
                    .flex()
                    .flex_col()
                    .items_end()
                    .child(
                        div()
                            .text_size(px(numeric_size))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(formatted.numeric),
                    )
                    .child(div().text_size(px(15.0)).child(formatted.unit)),
            )
            .child(
                div()
                    .id("xmm1-status")
                    .debug_selector(|| "xmm1-status".into())
                    .text_size(px(8.0))
                    .child(status_hint.unwrap_or_default()),
            )
            .child(div().flex().gap(px(1.0)).children((0..40).map(|i| {
                div().w(px(2.0)).h(px(8.0)).bg(theme::color(
                    if range.is_some_and(|(_, count)| i < count) {
                        active.meter_ink
                    } else {
                        active.meter_segment_off
                    },
                ))
            })))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_size(px(8.0))
                    .child("0")
                    .child(range_label),
            );
        no_pointer_focus(div().id("xmm1-multimeter"))
            .debug_selector(|| "xmm1-multimeter".to_owned())
            .role(Role::Region)
            .aria_label("Multimeter")
            .size_full()
            .relative()
            .bg(theme::color(active.meter_housing))
            .child(screen)
            .child(dial)
            .child(
                div()
                    .absolute()
                    .left(px(210.0))
                    .top(px(145.0))
                    .text_size(px(8.0))
                    .text_color(theme::color(active.meter_label))
                    .child("F U N C T I O N"),
            )
            .child(
                div()
                    .absolute()
                    .left(px(8.0))
                    .right(px(8.0))
                    .bottom(px(1.0))
                    .child(input_bar),
            )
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
    use gpui::{AnyView, Modifiers, MouseButton, TestAppContext};
    use omnia_circuit::Circuit;
    use omnia_doc::{Command, Doc, ItemId, Label, Orient, PIN_LATTICE_NM, PartId, Pt};
    use omnia_parts::Catalog;
    use omnia_sim::{Analysis, CircuitIr, EngineKind, ProbeSpec, SimEngine, SolverOptions};
    use omnia_sim_risc::RiscEngine;
    use omnia_symbols::SymbolLibrary;
    use std::f64::consts::TAU;
    use std::sync::Arc;

    const GROUND: &str = "com";

    struct LinFixture {
        doc: Doc,
        catalog: Catalog,
        symbols: Arc<SymbolLibrary>,
        next_slot: i32,
    }

    impl LinFixture {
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

        fn run_op(&self, probes: &[ProbeSpec]) -> SimResult {
            let circuit = Circuit::build(&self.doc, &self.symbols);
            let bindings = circuit.bindings(&self.doc).unwrap();
            let (ir, map) = CircuitIr::lower(&self.doc, &bindings, &Analysis::Op, probes).unwrap();
            let engine = RiscEngine::with_options(SolverOptions::DIFFERENTIAL).unwrap();
            assert_eq!(engine.kind(), EngineKind::RisC);
            engine
                .start_with_source_map(
                    Arc::new(ir),
                    Arc::new(map),
                    Analysis::Op,
                    Vec::new(),
                    Vec::new(),
                )
                .unwrap()
                .wait()
                .unwrap()
        }
    }

    fn build_stc_lin_01() -> (LinFixture, PartId) {
        let mut fx = LinFixture::new();
        let v1 = fx.part("omnia:vsource-dc", "V1", Some("10"), &["vin", GROUND]);
        fx.part("omnia:resistor", "R1", Some("1k"), &["vin", "vdiv"]);
        fx.part("omnia:resistor", "R2", Some("2k"), &["vdiv", GROUND]);
        fx.part("omnia:resistor", "R3", Some("1k"), &["vin", "vleft"]);
        fx.part("omnia:resistor", "R4", Some("2k"), &["vleft", GROUND]);
        fx.part("omnia:resistor", "R5", Some("3k"), &["vin", "vright"]);
        fx.part("omnia:resistor", "R6", Some("4k"), &["vright", GROUND]);
        (fx, v1)
    }

    #[test]
    fn sd4_auto_range_uses_raw_signed_values_and_clears_invalid_data() {
        assert_eq!(auto_range(Some(12.48)), Some((20.0, 25)));
        assert_eq!(auto_range(Some(-0.316)), Some((0.5, 25)));
        assert_eq!(auto_range(Some(0.0)), Some((1.0, 0)));
        assert_eq!(auto_range(Some(5.0)), Some((5.0, 40)));
        assert_eq!(auto_range(Some(5.00001)), Some((10.0, 20)));
        for value in [None, Some(f64::NAN), Some(f64::INFINITY)] {
            assert_eq!(auto_range(value), None);
        }
    }

    #[test]
    fn sd4_selector_end_stops_dead_sector_and_hysteresis() {
        assert!(DialDrag::start(143.0, MultimeterMode::DcV).is_none());
        let mut drag = DialDrag::start(-114.0, MultimeterMode::DcV).unwrap();
        assert_eq!(drag.update(-85.5), MultimeterMode::DcV); // midpoint
        assert_eq!(drag.update(-85.4), MultimeterMode::AcV);
        assert_eq!(drag.update(-85.6), MultimeterMode::AcV); // reversal hysteresis
        assert_eq!(drag.update(-88.6), MultimeterMode::DcV);
        assert_eq!(drag.update(0.0), MultimeterMode::DcI);
        assert_eq!(drag.update(114.0), MultimeterMode::Resistance);
        assert_eq!(drag.update(175.0), MultimeterMode::Resistance);
        assert_eq!(drag.update(-175.0), MultimeterMode::Resistance); // unwrap, no bottom jump
        assert_eq!(drag.update(-140.0), MultimeterMode::Resistance);
    }

    #[test]
    fn si_formatting_covers_prefixes_zero_negative_and_overload() {
        assert_eq!(format_reading(None, MultimeterMode::DcV).display(), "— V");
        assert_eq!(
            format_reading(Some(f64::NAN), MultimeterMode::DcV).display(),
            "— V"
        );
        assert_eq!(
            format_reading(Some(f64::INFINITY), MultimeterMode::Resistance).display(),
            "OL Ω"
        );
        assert_eq!(
            format_reading(Some(-0.0), MultimeterMode::DcV).display(),
            "0.000 V"
        );
        assert_eq!(
            format_reading(Some(10.0), MultimeterMode::DcV).display(),
            "10.00 V"
        );
        assert_eq!(
            format_reading(Some(10.0 * 2.0 / 3.0), MultimeterMode::DcV).display(),
            "6.667 V"
        );
        assert_eq!(
            format_reading(Some(10.0 * (2.0 / 3.0 - 4.0 / 7.0)), MultimeterMode::DcV).display(),
            "952.4 mV"
        );
        assert_eq!(
            format_reading(Some(0.99999), MultimeterMode::DcV).display(),
            "1.000 V"
        );
        assert_eq!(
            format_reading(Some(9999.99), MultimeterMode::Resistance).display(),
            "10.00 kΩ"
        );
        assert_eq!(
            format_reading(Some(99.999), MultimeterMode::DcV).display(),
            "100.0 V"
        );
        assert_eq!(
            format_reading(
                Some(-10.0 * (2.0 / 3000.0 + 1.0 / 7000.0)),
                MultimeterMode::DcI
            )
            .display(),
            "-8.095 mA"
        );
        assert_eq!(
            format_reading(Some(1235.294), MultimeterMode::Resistance).display(),
            "1.235 kΩ"
        );
        assert_eq!(
            format_reading(Some(15.0e-6), MultimeterMode::AcI).display(),
            "15.00 µArms"
        );
    }

    #[test]
    fn stc_lin_01_readouts_match_closed_form_op_values() {
        let (fx, v1) = build_stc_lin_01();
        let probes = [
            ProbeSpec::net_voltage("vin", "vin"),
            ProbeSpec::net_voltage("vdiv", "vdiv"),
            ProbeSpec::net_voltage("vleft", "vleft"),
            ProbeSpec::net_voltage("vright", "vright"),
            ProbeSpec::diff_voltage("vbridge", "vleft", "vright"),
            ProbeSpec::branch_current("i_v1", v1),
        ];
        let op = fx.run_op(&probes);

        let r_vin = compute_reading_from_result(&op, Some("vin"), Some("i_v1")).unwrap();
        assert!((r_vin.dc_v.unwrap() - 10.0).abs() < 1e-7);
        assert!((r_vin.dc_i.unwrap() + 10.0 * (2.0 / 3000.0 + 1.0 / 7000.0)).abs() < 1e-9);
        assert!((r_vin.resistance_ohm.unwrap() - 21_000.0 / 17.0).abs() < 1e-6);
        assert_eq!(
            format_reading(r_vin.dc_v, MultimeterMode::DcV).display(),
            "10.00 V"
        );
        assert_eq!(
            format_reading(r_vin.dc_i, MultimeterMode::DcI).display(),
            "-8.095 mA"
        );
        assert_eq!(
            format_reading(r_vin.resistance_ohm, MultimeterMode::Resistance).display(),
            "1.235 kΩ"
        );

        let r_div = compute_reading_from_result(&op, Some("vdiv"), None).unwrap();
        assert_eq!(
            format_reading(r_div.dc_v, MultimeterMode::DcV).display(),
            "6.667 V"
        );

        let r_bridge_diff =
            compute_diff_reading_from_result(&op, "vleft", "vright", Some("i_v1")).unwrap();
        assert!((r_bridge_diff.dc_v.unwrap() - 10.0 * (2.0 / 3.0 - 4.0 / 7.0)).abs() < 1e-7);
        assert_eq!(
            format_reading(r_bridge_diff.dc_v, MultimeterMode::DcV).display(),
            "952.4 mV"
        );

        let r_bridge_probe = compute_reading_from_result(&op, Some("vbridge"), None).unwrap();
        assert_eq!(
            format_reading(r_bridge_probe.dc_v, MultimeterMode::DcV).display(),
            "952.4 mV"
        );
    }

    #[test]
    fn transient_ac_rms_separates_dc_offset_from_ac_component() {
        let samples: Vec<_> = (0..=4096)
            .map(|i| {
                let t = f64::from(i) / 4096.0;
                Sample {
                    t,
                    y: 2.5 + 2.0_f64.sqrt() * (4.0 * TAU * t).sin(),
                }
            })
            .collect();
        let (fx, _) = build_stc_lin_01();
        let circuit = Circuit::build(&fx.doc, &fx.symbols);
        let bindings = circuit.bindings(&fx.doc).unwrap();
        let (ir, _) = CircuitIr::lower(&fx.doc, &bindings, &Analysis::Op, &[]).unwrap();
        let mut res = SimResult::new(&ir);
        res.store_real("vsig", TraceKind::Transient, &samples)
            .unwrap();
        let reading = compute_reading_from_result(&res, Some("vsig"), None).unwrap();
        assert!((reading.dc_v.unwrap() - 2.5).abs() < 1e-9);
        assert!((reading.ac_v_rms.unwrap() - 1.0).abs() < 1e-5);
        assert_eq!(
            format_reading(reading.ac_v_rms, MultimeterMode::AcV).display(),
            "1.000 Vrms"
        );
    }

    #[gpui::test]
    fn gpui_multimeter_modes_and_ub3_zero_sheet_paints(cx: &mut TestAppContext) {
        let (h, cx) = open_shell(cx);
        let (fx, v1) = build_stc_lin_01();
        let op = fx.run_op(&[
            ProbeSpec::net_voltage("vdiv", "vdiv"),
            ProbeSpec::branch_current("i_v1", v1),
        ]);

        let (layer, overlay) = cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            (
                ws.instrument_layer().unwrap().clone(),
                h.canvas.read(cx).overlay().unwrap(),
            )
        });

        let mm = cx.new(|_| MultimeterView::new());
        cx.update(|window, cx| {
            layer.update(cx, |layer, cx| {
                layer.open(InstrumentKind::Multimeter, window, cx);
                let view: AnyView = mm.clone().into();
                layer.set_content(InstrumentKind::Multimeter, view, cx);
            });
        });
        cx.run_until_parked();

        let initial_sheet_paints = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        let initial_overlay_paints = cx.update(|_, cx| overlay.read(cx).overlay_paint_count());

        cx.update(|_, cx| {
            mm.update(cx, |view, cx| {
                view.update_from_result(&op, Some("vdiv"), Some("i_v1"), cx)
                    .unwrap();
            });
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let view = mm.read(cx);
            assert_eq!(view.mode(), MultimeterMode::DcV);
            assert_eq!(view.formatted().display(), "6.667 V");
        });

        // Click DC I and R mode buttons via simulated pointer events; SheetView must stay untouched (UB3).
        for (mode, expected) in [
            (MultimeterMode::DcI, "-8.095 mA"),
            (MultimeterMode::Resistance, "823.5 Ω"),
            (MultimeterMode::AcV, "— Vrms"),
            (MultimeterMode::DcV, "6.667 V"),
        ] {
            let center = bounds(cx, mode.selector()).center();
            cx.simulate_mouse_down(center, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_up(center, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
            cx.update(|_, cx| {
                let view = mm.read(cx);
                assert_eq!(view.mode(), mode);
                assert_eq!(view.formatted().display(), expected);
                assert_eq!(
                    overlay.read(cx).sheet_paint_count(cx),
                    initial_sheet_paints,
                    "UB3: XMM1 mode click must trigger 0 SheetView paints"
                );
                assert_eq!(
                    overlay.read(cx).overlay_paint_count(),
                    initial_overlay_paints,
                    "UB3: XMM1 mode click must trigger 0 OverlayView paints"
                );
            });
        }

        // SD4: pointer capture commits only on release, even outside the knob.
        let center = bounds(cx, "xmm1-knob").center();
        let start = center + point(px(-27.0), px(12.0));
        let end = center + point(px(130.0), px(-85.0));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(mm.read(cx).mode(), MultimeterMode::DcV);
            assert_eq!(mm.read(cx).display_mode(), MultimeterMode::AcI);
        });
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(mm.read(cx).mode(), MultimeterMode::AcI));

        cx.update(|_, cx| {
            assert_eq!(
                overlay.read(cx).sheet_paint_count(cx),
                initial_sheet_paints,
                "drag release"
            )
        });
        // Dispatch Nav actions to isolate local invalidation from GPUI's platform
        // input-modality refresh (window.rs dispatch_event refreshes on mouse→keyboard).
        // Escape cancels preview first; arrows then step the committed detent.
        cx.simulate_mouse_down(
            center + point(px(27.0), px(-12.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(
            center + point(px(0.0), px(-30.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.update(|_, cx| {
            assert!(mm.read(cx).drag.is_some(), "drag active before Escape");
            assert_eq!(
                overlay.read(cx).sheet_paint_count(cx),
                initial_sheet_paints,
                "before Escape"
            );
        });
        cx.dispatch_action(crate::keymap::NavCancel);
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(mm.read(cx).mode(), MultimeterMode::AcI);
            assert!(mm.read(cx).preview.is_none());
            assert_eq!(
                overlay.read(cx).sheet_paint_count(cx),
                initial_sheet_paints,
                "after Escape"
            );
        });
        cx.simulate_mouse_up(center, MouseButton::Left, Modifiers::none());
        cx.update(|_, cx| {
            assert_eq!(
                overlay.read(cx).sheet_paint_count(cx),
                initial_sheet_paints,
                "escape release"
            )
        });
        cx.dispatch_action(crate::keymap::NavRight);
        cx.dispatch_action(crate::keymap::NavRight);
        cx.dispatch_action(crate::keymap::NavLeft);
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(mm.read(cx).mode(), MultimeterMode::AcI);
            assert_eq!(
                overlay.read(cx).sheet_paint_count(cx),
                initial_sheet_paints,
                "UB3: dial and keys paint no sheet"
            );
            assert_eq!(
                overlay.read(cx).overlay_paint_count(),
                initial_overlay_paints
            );
            mm.update(cx, |view, cx| view.set_mode(MultimeterMode::DcV, cx));
        });

        // Real keystrokes exercise Shell bindings as well. GPUI's input-modality
        // change refreshes globally before routing; it is outside the local UB3 test above.
        cx.simulate_keystrokes("left");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(mm.read(cx).mode(), MultimeterMode::DcV); // left stops at the end
        });

        // Theme switch re-renders MultimeterView cleanly, and clear() resets to placeholder.
        let renders_before_theme = cx.update(|_, cx| mm.read(cx).render_count());
        cx.dispatch_action(SetTheme {
            choice: ThemeChoice::Gray,
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(mm.read(cx).render_count() > renders_before_theme);
            mm.update(cx, |view, cx| view.clear(cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(mm.read(cx).formatted().display(), "— V");
        });
    }

    #[test]
    fn stc_lin_01_dc_sweep_reads_final_bias_point() {
        let (fx, v1) = build_stc_lin_01();
        let dc = Analysis::Dc {
            source: v1,
            start: 0.0,
            stop: 10.0,
            step: 0.5,
        };
        let circuit = Circuit::build(&fx.doc, &fx.symbols);
        let bindings = circuit.bindings(&fx.doc).unwrap();
        let probes = [
            ProbeSpec::net_voltage("vleft", "vleft"),
            ProbeSpec::net_voltage("vright", "vright"),
            ProbeSpec::branch_current("i_v1", v1),
        ];
        let (ir, map) = CircuitIr::lower(&fx.doc, &bindings, &dc, &probes).unwrap();
        let engine = RiscEngine::with_options(SolverOptions::DIFFERENTIAL).unwrap();
        let res = engine
            .start_with_source_map(Arc::new(ir), Arc::new(map), dc, Vec::new(), Vec::new())
            .unwrap()
            .wait()
            .unwrap();
        let reading =
            compute_diff_reading_from_result(&res, "vleft", "vright", Some("i_v1")).unwrap();
        assert_eq!(
            format_reading(reading.dc_v, MultimeterMode::DcV).display(),
            "952.4 mV"
        );
        assert_eq!(
            format_reading(reading.dc_i, MultimeterMode::DcI).display(),
            "-8.095 mA"
        );
    }

    #[test]
    fn s5_1_input_resistance_formatting_and_ammeter_ohmmeter_risc_parity() {
        use omnia_doc::{FiniteF64, ParamValue};
        use omnia_sim::LowerOptions;

        assert_eq!(format_input_resistance(10e6), "10 MΩ");
        assert_eq!(format_input_resistance(1e6), "1 MΩ");
        assert_eq!(format_input_resistance(4.7e6), "4.7 MΩ");
        assert_eq!(format_input_resistance(100e3), "100 kΩ");
        assert_eq!(format_input_resistance(500.0), "500 Ω");

        // 1. Series ammeter on RIS-C: 5 V -> XMM1 (+ to -) -> 1 kΩ -> GND => +5.000 mA.
        let run_ammeter = |reverse: bool| -> MultimeterReading {
            let mut fx = LinFixture::new();
            fx.part("omnia:vsource-dc", "V1", Some("5"), &["vin", GROUND]);
            let xmm_nets = if reverse {
                ["load", "vin"]
            } else {
                ["vin", "load"]
            };
            let xmm = fx.part("omnia:multimeter", "XMM1", None, &xmm_nets);
            fx.part("omnia:resistor", "R1", Some("1k"), &["load", GROUND]);

            let mut opts = LowerOptions::default();
            opts.multimeter_functions
                .insert(xmm, MultimeterFunction::Current);
            let circuit = Circuit::build(&fx.doc, &fx.symbols);
            let bindings = circuit.bindings(&fx.doc).unwrap();
            let probes = [ProbeSpec::branch_current("I(XMM1)", xmm)];
            let (ir, map) =
                CircuitIr::lower_with_options(&fx.doc, &bindings, &Analysis::Op, &probes, &opts)
                    .unwrap();
            let engine = RiscEngine::with_options(SolverOptions::DIFFERENTIAL).unwrap();
            let res = engine
                .start_with_source_map(
                    Arc::new(ir),
                    Arc::new(map),
                    Analysis::Op,
                    Vec::new(),
                    Vec::new(),
                )
                .unwrap()
                .wait()
                .unwrap();
            compute_current_reading_from_result(&res, "I(XMM1)").unwrap()
        };

        let fwd = run_ammeter(false);
        assert!((fwd.dc_i.unwrap() - 5e-3).abs() < 1e-9);
        assert_eq!(
            format_reading(fwd.dc_i, MultimeterMode::DcI).display(),
            "5.000 mA"
        );
        let rev = run_ammeter(true);
        assert!((rev.dc_i.unwrap() + 5e-3).abs() < 1e-9);
        assert_eq!(
            format_reading(rev.dc_i, MultimeterMode::DcI).display(),
            "-5.000 mA"
        );

        // 2. Ohmmeter on RIS-C: standalone 20 kΩ, de-energized 20k || (10k + 10k) = 10 kΩ,
        //    shorted 0 Ω, and open-circuit capacitor -> OL Ω.
        let run_ohmmeter = |fx: &LinFixture, xmm: PartId, pos: &str, neg: Option<&str>| {
            let mut opts = LowerOptions::default();
            opts.multimeter_functions
                .insert(xmm, MultimeterFunction::Resistance);
            let circuit = Circuit::build(&fx.doc, &fx.symbols);
            let bindings = circuit.bindings(&fx.doc).unwrap();
            let mut probes = vec![ProbeSpec::net_voltage("p", pos)];
            if let Some(n) = neg {
                probes.push(ProbeSpec::net_voltage("n", n));
            }
            let (ir, map) =
                CircuitIr::lower_with_options(&fx.doc, &bindings, &Analysis::Op, &probes, &opts)
                    .unwrap();
            let engine = RiscEngine::with_options(SolverOptions::DIFFERENTIAL).unwrap();
            let res = engine
                .start_with_source_map(
                    Arc::new(ir),
                    Arc::new(map),
                    Analysis::Op,
                    Vec::new(),
                    Vec::new(),
                )
                .unwrap()
                .wait()
                .unwrap();
            let v_reading = match neg {
                Some(_) => compute_diff_reading_from_result(&res, "p", "n", None).unwrap(),
                None => compute_reading_from_result(&res, Some("p"), None).unwrap(),
            };
            compute_ohmmeter_reading_from_voltage(v_reading.dc_v)
        };

        // 2a. Standalone 20 kΩ (floating above ground via ohmmeter 100 GΩ reference bleed).
        let mut fx_20k = LinFixture::new();
        fx_20k.part("omnia:resistor", "R2", Some("20k"), &["a", "b"]);
        let xmm_20k = fx_20k.part("omnia:multimeter", "XMM1", None, &["a", "b"]);
        let r_20k = run_ohmmeter(&fx_20k, xmm_20k, "a", Some("b"));
        assert!((r_20k.resistance_ohm.unwrap() - 20_000.0).abs() < 1e-3);
        assert_eq!(
            format_reading(r_20k.resistance_ohm, MultimeterMode::Resistance).display(),
            "20.00 kΩ"
        );

        // 2b. Omnia_5 divider de-energized (V1 = 0 V): R2 || (R1 + R3) = 20k || 20k = 10 kΩ.
        let mut fx_div = LinFixture::new();
        let v1 = fx_div.part("omnia:vsource-dc", "V1", Some("0"), &["vin", GROUND]);
        fx_div
            .doc
            .apply(Command::SetParam {
                part: v1,
                name: "dc".into(),
                value: Some(ParamValue::Real {
                    raw: "0".into(),
                    value: FiniteF64::new(0.0).unwrap(),
                }),
            })
            .unwrap();
        fx_div.part("omnia:resistor", "R1", Some("10k"), &["vin", "a"]);
        fx_div.part("omnia:resistor", "R2", Some("20k"), &["a", "b"]);
        fx_div.part("omnia:resistor", "R3", Some("10k"), &["b", GROUND]);
        let xmm_div = fx_div.part("omnia:multimeter", "XMM1", None, &["a", "b"]);
        let r_div = run_ohmmeter(&fx_div, xmm_div, "a", Some("b"));
        assert!((r_div.resistance_ohm.unwrap() - 10_000.0).abs() < 1e-2);
        assert_eq!(
            format_reading(r_div.resistance_ohm, MultimeterMode::Resistance).display(),
            "10.00 kΩ"
        );

        // 2c. Open circuit (capacitor at DC): OL Ω.
        let mut fx_open = LinFixture::new();
        fx_open.part("omnia:capacitor", "C1", Some("1u"), &["a", GROUND]);
        let xmm_open = fx_open.part("omnia:multimeter", "XMM1", None, &["a", GROUND]);
        let r_open = run_ohmmeter(&fx_open, xmm_open, "a", None);
        assert_eq!(
            format_reading(r_open.resistance_ohm, MultimeterMode::Resistance).display(),
            "OL Ω"
        );

        // 3. Voltage probe loading on a 5 V / 10k / 20k / 10k divider:
        //    10 MΩ default loads A and B to ground (~2.49875 V -> "2.499 V");
        //    ideal_open = true removes probe loading (2.500000 V -> "2.500 V").
        let mut fx_load = LinFixture::new();
        fx_load.part("omnia:vsource-dc", "V1", Some("5"), &["vin", GROUND]);
        fx_load.part("omnia:resistor", "R1", Some("10k"), &["vin", "a"]);
        fx_load.part("omnia:resistor", "R2", Some("20k"), &["a", "b"]);
        fx_load.part("omnia:resistor", "R3", Some("10k"), &["b", GROUND]);
        let xmm_load = fx_load.part("omnia:multimeter", "XMM1", None, &["a", "b"]);

        let probes = [
            ProbeSpec::net_voltage("a", "a"),
            ProbeSpec::net_voltage("b", "b"),
        ];
        let op_loaded = fx_load.run_op(&probes);
        let r_loaded = compute_diff_reading_from_result(&op_loaded, "a", "b", None).unwrap();
        assert!((r_loaded.dc_v.unwrap() - 2.49875).abs() < 1e-4);
        assert_eq!(
            format_reading(r_loaded.dc_v, MultimeterMode::DcV).display(),
            "2.499 V"
        );

        fx_load
            .doc
            .apply(Command::SetParam {
                part: xmm_load,
                name: "ideal_open".into(),
                value: Some(ParamValue::Bool(true)),
            })
            .unwrap();
        let op_ideal = fx_load.run_op(&probes);
        let r_ideal = compute_diff_reading_from_result(&op_ideal, "a", "b", None).unwrap();
        assert!((r_ideal.dc_v.unwrap() - 2.5).abs() < 1e-7);
        assert_eq!(
            format_reading(r_ideal.dc_v, MultimeterMode::DcV).display(),
            "2.500 V"
        );
    }
}
