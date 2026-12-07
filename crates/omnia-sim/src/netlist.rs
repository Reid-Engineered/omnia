//! Deterministic SPICE netlist emitter (`S1.2`, `SK1`, `SK2`, `SK3`, `SD2`, `SINV2`, `SINV6`).
//!
//! Writes every finite numeric parameter in plain decimal or scientific-exponent form with zero
//! SPICE SI scale suffixes so that `10M` reaches the netlist as `1e7` and every emitted number
//! parses back to the exact same IEEE-754 `f64` bit pattern (`SINV6`).

use std::fmt::{self, Write as _};

use omnia_doc::FiniteF64;

use crate::{
    SolverOptions,
    binding::{SourceSpec, SourceWaveform},
    ir::{
        CircuitIr, Device, DeviceKind, DeviceOrigin, LoweredAnalysis, LoweredAnalysisKind, NodeId,
    },
};

/// Error returned by [`emit_netlist`] / [`emit_netlist_with`] when [`SolverOptions`] are invalid
/// or a [`LoweredAnalysis`] does not match the target [`CircuitIr`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmitError {
    /// One of [`SolverOptions`]'s fields is non-finite or out of its valid range (`SK2`, `SK3`).
    InvalidSolverOption {
        option: &'static str,
        reason: String,
    },
    /// A `LoweredAnalysis::Dc` references a source device not matching the target `CircuitIr`.
    AnalysisSourceMismatch { source_name: String },
}

impl fmt::Display for EmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSolverOption { option, reason } => {
                write!(f, "invalid solver option `{option}`: {reason}")
            }
            Self::AnalysisSourceMismatch { source_name } => write!(
                f,
                "lowered DC analysis source `{source_name}` does not match target circuit"
            ),
        }
    }
}

impl std::error::Error for EmitError {}

/// Appends a finite [`FiniteF64`] directly to `out` in plain decimal or exponent form with no
/// SPICE SI scale suffix and zero intermediate heap allocation (`SK1`, `SINV6`).
#[inline]
pub(crate) fn write_finite_number(out: &mut String, value: FiniteF64) {
    let v = value.get();
    if v == 0.0 {
        out.push('0');
        return;
    }
    let abs = v.abs();
    if (1.0..1e6).contains(&abs) {
        let truncated = abs as u32;
        if f64::from(truncated) == abs {
            if v < 0.0 {
                out.push('-');
            }
            push_u32(out, truncated);
            return;
        }
    }
    if !(1e-3..1e6).contains(&abs) {
        let _ = write!(out, "{v:e}");
    } else {
        let _ = write!(out, "{v}");
    }
}

/// Formats a finite [`FiniteF64`] in plain decimal or exponent form with no SPICE SI scale suffix
/// (`SK1`, `SINV6`).
///
/// Guarantees:
/// - Zero is always `"0"` (never `"-0"`).
/// - Magnitudes `>= 1e6` or `< 1e-3` use lowercase scientific notation (`1e7` for `10M`,
///   `2.2e-8` for `22n`, etc.).
/// - Output contains only ASCII digits, `'.'`, `'-'`, and `'e'` (no SI suffixes).
/// - Parsing the returned string with `str::parse::<f64>()` recovers the exact IEEE-754 bit
///   pattern of `value.get()`.
pub fn format_finite_number(value: FiniteF64) -> String {
    let mut out = String::with_capacity(24);
    write_finite_number(&mut out, value);
    out
}

/// Formats a finite `f64` in plain decimal or exponent form (`SINV6`), returning `None` if
/// `value` is `NaN` or infinite.
pub fn format_spice_number(value: f64) -> Option<String> {
    FiniteF64::new(value).ok().map(format_finite_number)
}

/// Emits a complete, deterministic SPICE netlist for `ir` using its lowered analysis and the
/// supplied `options` (`SK2`, `SK3`, `SINV2`, `SINV6`).
pub fn emit_netlist(ir: &CircuitIr, options: &SolverOptions) -> Result<String, EmitError> {
    emit_netlist_with(ir, ir.analysis(), options)
}

/// Emits a complete, deterministic SPICE netlist for `ir` using an explicit validated
/// [`LoweredAnalysis`] and [`SolverOptions`].
pub fn emit_netlist_with(
    ir: &CircuitIr,
    analysis: &LoweredAnalysis,
    options: &SolverOptions,
) -> Result<String, EmitError> {
    options.validate()?;
    if let LoweredAnalysisKind::Dc {
        source_device,
        source_name,
        ..
    } = analysis.kind()
        && (analysis.lineage() != ir.lineage()
            || analysis.revision() != ir.revision()
            || !ir.device(*source_device).is_some_and(|dev| {
                dev.spice_name == *source_name
                    && matches!(
                        dev.kind,
                        DeviceKind::VSource { .. } | DeviceKind::ISource { .. }
                    )
                    && matches!(dev.origin, DeviceOrigin::Component | DeviceOrigin::Rail)
            }))
    {
        return Err(EmitError::AnalysisSourceMismatch {
            source_name: source_name.clone(),
        });
    }

    let reltol = FiniteF64::new(options.reltol).expect("validated reltol is finite");
    let abstol = FiniteF64::new(options.abstol).expect("validated abstol is finite");
    let vntol = FiniteF64::new(options.vntol).expect("validated vntol is finite");
    let temp_c = FiniteF64::new(options.temp_c).expect("validated temp_c is finite");

    let mut out = String::with_capacity(512 + ir.devices().len() * 64);

    // Line 1: SPICE title line.
    out.push_str("* Omnia SPICE netlist\n");

    // SK2 / SK3 options and temperature.
    let _ = writeln!(
        out,
        ".options reltol={} abstol={} vntol={} itl1={}",
        format_finite_number(reltol),
        format_finite_number(abstol),
        format_finite_number(vntol),
        options.itl1,
    );
    let _ = writeln!(out, ".temp {}", format_finite_number(temp_c));

    // Deduplicated embedded .model / .subckt decks in canonical device order.
    for deck in ir.decks() {
        out.push('\n');
        out.push_str(deck.spice.trim_end_matches('\n'));
        out.push('\n');
    }

    // Synthesized .model cards for voltage-controlled switch primitives.
    if !ir.switch_models().is_empty() {
        out.push('\n');
        for sw in ir.switch_models() {
            let _ = writeln!(
                out,
                ".model {} SW(RON={} ROFF={} VT={} VH={})",
                sw.name,
                format_finite_number(sw.params.ron),
                format_finite_number(sw.params.roff),
                format_finite_number(sw.params.vt),
                format_finite_number(sw.params.vh),
            );
        }
    }

    // Device cards in canonical CircuitIr order.
    if !ir.devices().is_empty() {
        out.push('\n');
        for dev in ir.devices() {
            write_device(&mut out, dev);
            out.push('\n');
        }
    }

    // Analysis directive (SD2).
    out.push('\n');
    write_analysis(&mut out, analysis);
    out.push('\n');
    out.push_str(".end\n");
    Ok(out)
}

const DIGIT_PAIRS: [&str; 100] = [
    "00", "01", "02", "03", "04", "05", "06", "07", "08", "09", "10", "11", "12", "13", "14", "15",
    "16", "17", "18", "19", "20", "21", "22", "23", "24", "25", "26", "27", "28", "29", "30", "31",
    "32", "33", "34", "35", "36", "37", "38", "39", "40", "41", "42", "43", "44", "45", "46", "47",
    "48", "49", "50", "51", "52", "53", "54", "55", "56", "57", "58", "59", "60", "61", "62", "63",
    "64", "65", "66", "67", "68", "69", "70", "71", "72", "73", "74", "75", "76", "77", "78", "79",
    "80", "81", "82", "83", "84", "85", "86", "87", "88", "89", "90", "91", "92", "93", "94", "95",
    "96", "97", "98", "99",
];

#[inline]
fn push_u32(out: &mut String, value: u32) {
    if value < 10 {
        out.push_str(&DIGIT_PAIRS[value as usize][1..]);
        return;
    }
    if value < 100 {
        out.push_str(DIGIT_PAIRS[value as usize]);
        return;
    }
    if value < 10_000 {
        let hi = (value / 100) as usize;
        let lo = (value % 100) as usize;
        if hi < 10 {
            out.push_str(&DIGIT_PAIRS[hi][1..]);
        } else {
            out.push_str(DIGIT_PAIRS[hi]);
        }
        out.push_str(DIGIT_PAIRS[lo]);
        return;
    }
    let mut chunks = [0u8; 5];
    let mut count = 0usize;
    let mut rest = value;
    while rest >= 100 {
        chunks[count] = (rest % 100) as u8;
        rest /= 100;
        count += 1;
    }
    if rest < 10 {
        out.push_str(&DIGIT_PAIRS[rest as usize][1..]);
    } else {
        out.push_str(DIGIT_PAIRS[rest as usize]);
    }
    while count > 0 {
        count -= 1;
        out.push_str(DIGIT_PAIRS[chunks[count] as usize]);
    }
}

#[inline]
fn write_node(out: &mut String, node: NodeId) {
    if node.is_ground() {
        out.push('0');
    } else {
        out.push('n');
        push_u32(out, node.raw());
    }
}

fn write_device(out: &mut String, dev: &Device) {
    out.push_str(&dev.spice_name);
    match &dev.kind {
        DeviceKind::Resistor {
            pos,
            neg,
            resistance,
            tc1,
        } => {
            out.push(' ');
            write_node(out, *pos);
            out.push(' ');
            write_node(out, *neg);
            out.push(' ');
            write_finite_number(out, *resistance);
            if let Some(tc1) = tc1 {
                out.push_str(" tc1=");
                write_finite_number(out, *tc1);
            }
        }
        DeviceKind::Capacitor {
            pos,
            neg,
            capacitance,
            ic,
        } => {
            out.push(' ');
            write_node(out, *pos);
            out.push(' ');
            write_node(out, *neg);
            out.push(' ');
            write_finite_number(out, *capacitance);
            if let Some(ic) = ic {
                out.push_str(" IC=");
                write_finite_number(out, *ic);
            }
        }
        DeviceKind::Inductor {
            pos,
            neg,
            inductance,
            ic,
        } => {
            out.push(' ');
            write_node(out, *pos);
            out.push(' ');
            write_node(out, *neg);
            out.push(' ');
            write_finite_number(out, *inductance);
            if let Some(ic) = ic {
                out.push_str(" IC=");
                write_finite_number(out, *ic);
            }
        }
        DeviceKind::VSource { pos, neg, spec } | DeviceKind::ISource { pos, neg, spec } => {
            out.push(' ');
            write_node(out, *pos);
            out.push(' ');
            write_node(out, *neg);
            write_source_spec(out, spec);
        }
        DeviceKind::Vcvs {
            out_pos,
            out_neg,
            in_pos,
            in_neg,
            gain,
        } => {
            out.push(' ');
            write_node(out, *out_pos);
            out.push(' ');
            write_node(out, *out_neg);
            out.push(' ');
            write_node(out, *in_pos);
            out.push(' ');
            write_node(out, *in_neg);
            out.push(' ');
            write_finite_number(out, *gain);
        }
        DeviceKind::Vccs {
            out_pos,
            out_neg,
            in_pos,
            in_neg,
            gm,
        } => {
            out.push(' ');
            write_node(out, *out_pos);
            out.push(' ');
            write_node(out, *out_neg);
            out.push(' ');
            write_node(out, *in_pos);
            out.push(' ');
            write_node(out, *in_neg);
            out.push(' ');
            write_finite_number(out, *gm);
        }
        DeviceKind::Cccs {
            out_pos,
            out_neg,
            sense_source,
            gain,
        } => {
            out.push(' ');
            write_node(out, *out_pos);
            out.push(' ');
            write_node(out, *out_neg);
            out.push(' ');
            out.push_str(sense_source);
            out.push(' ');
            write_finite_number(out, *gain);
        }
        DeviceKind::Ccvs {
            out_pos,
            out_neg,
            sense_source,
            rm,
        } => {
            out.push(' ');
            write_node(out, *out_pos);
            out.push(' ');
            write_node(out, *out_neg);
            out.push(' ');
            out.push_str(sense_source);
            out.push(' ');
            write_finite_number(out, *rm);
        }
        DeviceKind::Switch {
            sw_pos,
            sw_neg,
            ctrl_pos,
            ctrl_neg,
            model_name,
        } => {
            out.push(' ');
            write_node(out, *sw_pos);
            out.push(' ');
            write_node(out, *sw_neg);
            out.push(' ');
            write_node(out, *ctrl_pos);
            out.push(' ');
            write_node(out, *ctrl_neg);
            out.push(' ');
            out.push_str(model_name);
        }
        DeviceKind::ModelInstance {
            nodes, model_name, ..
        } => {
            for &node in nodes {
                out.push(' ');
                write_node(out, node);
            }
            out.push(' ');
            out.push_str(model_name);
        }
        DeviceKind::SubcktInstance {
            nodes, subckt_name, ..
        } => {
            for &node in nodes {
                out.push(' ');
                write_node(out, node);
            }
            out.push(' ');
            out.push_str(subckt_name);
        }
    }
}

fn write_source_spec(out: &mut String, spec: &SourceSpec) {
    if let Some(dc) = spec.dc {
        out.push_str(" DC ");
        write_finite_number(out, dc);
    }
    if let Some(ac) = spec.ac {
        out.push_str(" AC ");
        write_finite_number(out, ac.mag);
        out.push(' ');
        write_finite_number(out, ac.phase_deg);
    }
    match spec.waveform {
        SourceWaveform::Dc(_) => {}
        SourceWaveform::Sin {
            offset,
            ampl,
            freq,
            delay,
        } => {
            out.push_str(" SIN(");
            write_finite_number(out, offset);
            out.push(' ');
            write_finite_number(out, ampl);
            out.push(' ');
            write_finite_number(out, freq);
            out.push(' ');
            write_finite_number(out, delay);
            out.push(')');
        }
        SourceWaveform::Pulse {
            v1,
            v2,
            delay,
            rise,
            fall,
            width,
            period,
        } => {
            out.push_str(" PULSE(");
            write_finite_number(out, v1);
            out.push(' ');
            write_finite_number(out, v2);
            out.push(' ');
            write_finite_number(out, delay);
            out.push(' ');
            write_finite_number(out, rise);
            out.push(' ');
            write_finite_number(out, fall);
            out.push(' ');
            write_finite_number(out, width);
            out.push(' ');
            write_finite_number(out, period);
            out.push(')');
        }
    }
}

fn write_analysis(out: &mut String, analysis: &LoweredAnalysis) {
    match analysis.kind() {
        LoweredAnalysisKind::Op => {
            out.push_str(".op");
        }
        LoweredAnalysisKind::Dc {
            source_name,
            start,
            stop,
            step,
            ..
        } => {
            let _ = write!(
                out,
                ".dc {source_name} {} {} {}",
                format_finite_number(*start),
                format_finite_number(*stop),
                format_finite_number(*step),
            );
        }
        LoweredAnalysisKind::Ac {
            sweep,
            points,
            f_start_hz,
            f_stop_hz,
        } => {
            let _ = write!(
                out,
                ".ac {} {points} {} {}",
                sweep.spice_keyword(),
                format_finite_number(*f_start_hz),
                format_finite_number(*f_stop_hz),
            );
        }
        LoweredAnalysisKind::Tran {
            step_s,
            stop_s,
            start_s,
            max_step_s,
            uic,
        } => {
            let _ = write!(
                out,
                ".tran {} {}",
                format_finite_number(*step_s),
                format_finite_number(*stop_s),
            );
            if let Some(tmax) = max_step_s {
                let _ = write!(
                    out,
                    " {} {}",
                    format_finite_number(*start_s),
                    format_finite_number(*tmax),
                );
            } else if start_s.get() > 0.0 {
                let _ = write!(out, " {}", format_finite_number(*start_s));
            }
            if *uic {
                out.push_str(" uic");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_finite_number_integer_fast_path_matches_display() {
        let values = [
            0.0,
            -0.0,
            1.0,
            -1.0,
            9.0,
            10.0,
            99.0,
            100.0,
            999.0,
            1_000.0,
            4_700.0,
            10_000.0,
            99_999.0,
            999_999.0,
            -999_999.0,
            1_000_000.0,
            -1_000_000.0,
            4.7,
            -4.7,
            1e-3,
            9.99e-4,
            1e-9,
            1e7,
        ];
        for v in values {
            let f = FiniteF64::new(v).expect("finite");
            let actual = format_finite_number(f);
            let expected = if v == 0.0 {
                "0".to_owned()
            } else if !(1e-3..1e6).contains(&v.abs()) {
                format!("{v:e}")
            } else {
                format!("{v}")
            };
            assert_eq!(actual, expected, "mismatch for {v}");
            let parsed: f64 = actual.parse().expect("roundtrip parses");
            assert_eq!(parsed.to_bits(), (if v == 0.0 { 0.0 } else { v }).to_bits());
        }
    }

    #[test]
    fn push_u32_matches_to_string_across_boundaries() {
        let cases = [
            0u32,
            1,
            9,
            10,
            99,
            100,
            999,
            1_000,
            9_999,
            10_000,
            99_999,
            1_000_000,
            u32::MAX,
        ];
        let mut buf = String::new();
        for n in cases {
            buf.clear();
            push_u32(&mut buf, n);
            assert_eq!(buf, n.to_string());
        }
    }
}
