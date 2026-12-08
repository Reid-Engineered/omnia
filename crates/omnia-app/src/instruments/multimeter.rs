//! Floating Multimeter (`XMM1`) instrument view (`SD4`, `UK10`, `S3.4`).
//!
//! Renders a 2-terminal bench multimeter inside `U4.1`'s floating frame (`InstrumentLayer::set_content`):
//! - Mode selector buttons: `DC V`, `AC V`, `DC I`, `AC I`, `R` (`UQ14`/`UG16`-clean via [`TextButton`]).
//! - Auto-ranging SI numeric readout on `instrument/screen` using `omnia-theme` tokens only (`UINV1`).
//! - Extraction helpers for [`SimResult`] operating-point, DC sweep, and transient waveforms (`STC-lin-01`).

use crate::{
    theme::{self, ThemeObserver},
    widgets::{ButtonGroup, ButtonVariant, TextButton},
};
use gpui::{
    Context, FontWeight, IntoElement, ParentElement, Render, Role, SharedString, Window, div,
    prelude::*, px,
};
use omnia_sim::{Sample, SimError, SimResult, Trace, TraceKind, measure};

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
        let formatted = format!("{scaled:.decimals$}");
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

/// Floating Multimeter view (`XMM1`) designed to mount inside `U4.1`'s `FloatingFrame`.
pub struct MultimeterView {
    mode: MultimeterMode,
    reading: MultimeterReading,
    theme_observer: ThemeObserver,
    renders: u64,
}

impl Default for MultimeterView {
    fn default() -> Self {
        Self::new()
    }
}

impl MultimeterView {
    pub fn new() -> Self {
        Self {
            mode: MultimeterMode::default(),
            reading: MultimeterReading::default(),
            theme_observer: ThemeObserver::default(),
            renders: 0,
        }
    }

    pub fn mode(&self) -> MultimeterMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: MultimeterMode, cx: &mut Context<Self>) {
        if self.mode != mode {
            self.mode = mode;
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
        self.set_reading(MultimeterReading::default(), cx);
    }

    /// Formatted readout for the currently selected mode.
    pub fn formatted(&self) -> FormattedReading {
        format_reading(self.reading.value_for(self.mode), self.mode)
    }

    /// Number of times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }
}

impl Render for MultimeterView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        let formatted = self.formatted();
        let owner = cx.weak_entity();
        let screen_readout = formatted.display();

        let mut mode_group = ButtonGroup::new("xmm1-mode-group")
            .height(px(30.0))
            .padding(px(2.0))
            .gap(px(2.0))
            .radius(px(7.0))
            .aria_label("Multimeter mode");

        for mode in MultimeterMode::ALL {
            let selected = self.mode == mode;
            let owner = owner.clone();
            mode_group = mode_group.child(
                TextButton::new(mode.selector(), mode.label())
                    .variant(if selected {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Plain
                    })
                    .active(selected)
                    .height(px(26.0))
                    .padding_x(px(8.0))
                    .radius(px(5.0))
                    .on_click(move |_, _, cx| {
                        owner.update(cx, |view, cx| view.set_mode(mode, cx)).ok();
                    }),
            );
        }

        div()
            .id("xmm1-multimeter")
            .debug_selector(|| "xmm1-multimeter".to_owned())
            .role(Role::Region)
            .aria_label("Multimeter")
            .size_full()
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(10.0))
            .p(px(10.0))
            .bg(theme::color(active.bg_panel))
            .child(
                div()
                    .id("xmm1-screen")
                    .debug_selector(|| "xmm1-screen".to_owned())
                    .flex_1()
                    .min_h(px(64.0))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .px(px(12.0))
                    .py(px(10.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(theme::color(active.rule))
                    .bg(theme::color(active.instrument_screen))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .font_family("Source Code Pro")
                                    .text_size(px(10.5))
                                    .text_color(theme::color(active.rail_icon))
                                    .child(self.mode.screen_tag()),
                            )
                            .child(
                                div()
                                    .font_family("Source Code Pro")
                                    .text_size(px(10.5))
                                    .text_color(theme::color(active.accent_mint))
                                    .child("AUTO"),
                            ),
                    )
                    .child(
                        div()
                            .id("xmm1-readout")
                            .debug_selector(|| "xmm1-readout".to_owned())
                            .aria_label(SharedString::from(screen_readout))
                            .flex()
                            .items_baseline()
                            .justify_end()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .font_family("Source Code Pro")
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(28.0))
                                    .text_color(theme::color(active.stage_tag_text))
                                    .child(formatted.numeric),
                            )
                            .child(
                                div()
                                    .font_family("Source Code Pro")
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(px(14.0))
                                    .text_color(theme::color(active.rail_icon))
                                    .child(formatted.unit),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .child(mode_group),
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
}
