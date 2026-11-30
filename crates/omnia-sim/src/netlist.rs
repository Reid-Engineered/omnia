//! Deterministic SPICE netlist emitter (`S1.2`, `SK1`, `SK2`, `SK3`, `SD2`, `SINV2`, `SINV6`).
//!
//! Writes every finite numeric parameter in plain decimal or scientific-exponent form with zero
//! SPICE SI scale suffixes so that `10M` reaches the netlist as `1e7` and every emitted number
//! parses back to the exact same IEEE-754 `f64` bit pattern (`SINV6`).

use std::fmt::Write as _;

use omnia_doc::FiniteF64;

use crate::{
    SolverOptions,
    binding::{SourceSpec, SourceWaveform},
    ir::{CircuitIr, Device, DeviceKind, LoweredAnalysis, NodeId},
};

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
    let v = value.get();
    if v == 0.0 {
        return "0".to_owned();
    }
    let abs = v.abs();
    if !(1e-3..1e6).contains(&abs) {
        format!("{v:e}")
    } else {
        format!("{v}")
    }
}

/// Formats a finite `f64` in plain decimal or exponent form (`SINV6`), returning `None` if
/// `value` is `NaN` or infinite.
pub fn format_spice_number(value: f64) -> Option<String> {
    FiniteF64::new(value).ok().map(format_finite_number)
}

/// Emits a complete, deterministic SPICE netlist for `ir` using its lowered analysis and the
/// supplied `options` (`SK2`, `SK3`, `SINV2`, `SINV6`).
pub fn emit_netlist(ir: &CircuitIr, options: &SolverOptions) -> String {
    emit_netlist_with(ir, ir.analysis(), options)
}

/// Emits a complete, deterministic SPICE netlist for `ir` using an explicit [`LoweredAnalysis`]
/// and [`SolverOptions`].
pub fn emit_netlist_with(
    ir: &CircuitIr,
    analysis: &LoweredAnalysis,
    options: &SolverOptions,
) -> String {
    let mut out = String::with_capacity(512 + ir.devices().len() * 48);

    // Line 1: SPICE title line.
    out.push_str("* Omnia SPICE netlist\n");

    // SK2 / SK3 options and temperature.
    let reltol = format_opt(options.reltol, SolverOptions::INTERACTIVE.reltol);
    let abstol = format_opt(options.abstol, SolverOptions::INTERACTIVE.abstol);
    let vntol = format_opt(options.vntol, SolverOptions::INTERACTIVE.vntol);
    let temp_c = format_opt(options.temp_c, SolverOptions::INTERACTIVE.temp_c);
    let _ = writeln!(
        out,
        ".options reltol={reltol} abstol={abstol} vntol={vntol} itl1={}",
        options.itl1
    );
    let _ = writeln!(out, ".temp {temp_c}");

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
    out
}

fn format_opt(value: f64, fallback: f64) -> String {
    format_spice_number(value)
        .or_else(|| format_spice_number(fallback))
        .expect("fallback solver option is finite")
}

fn write_node(out: &mut String, node: NodeId) {
    if node.is_ground() {
        out.push('0');
    } else {
        let _ = write!(out, "n{}", node.raw());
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
            out.push_str(&format_finite_number(*resistance));
            if let Some(tc1) = tc1 {
                out.push_str(" tc1=");
                out.push_str(&format_finite_number(*tc1));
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
            out.push_str(&format_finite_number(*capacitance));
            if let Some(ic) = ic {
                out.push_str(" IC=");
                out.push_str(&format_finite_number(*ic));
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
            out.push_str(&format_finite_number(*inductance));
            if let Some(ic) = ic {
                out.push_str(" IC=");
                out.push_str(&format_finite_number(*ic));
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
            out.push_str(&format_finite_number(*gain));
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
            out.push_str(&format_finite_number(*gm));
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
            out.push_str(&format_finite_number(*gain));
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
            out.push_str(&format_finite_number(*rm));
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
        out.push_str(&format_finite_number(dc));
    }
    if let Some(ac) = spec.ac {
        out.push_str(" AC ");
        out.push_str(&format_finite_number(ac.mag));
        out.push(' ');
        out.push_str(&format_finite_number(ac.phase_deg));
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
            out.push_str(&format_finite_number(offset));
            out.push(' ');
            out.push_str(&format_finite_number(ampl));
            out.push(' ');
            out.push_str(&format_finite_number(freq));
            out.push(' ');
            out.push_str(&format_finite_number(delay));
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
            out.push_str(&format_finite_number(v1));
            out.push(' ');
            out.push_str(&format_finite_number(v2));
            out.push(' ');
            out.push_str(&format_finite_number(delay));
            out.push(' ');
            out.push_str(&format_finite_number(rise));
            out.push(' ');
            out.push_str(&format_finite_number(fall));
            out.push(' ');
            out.push_str(&format_finite_number(width));
            out.push(' ');
            out.push_str(&format_finite_number(period));
            out.push(')');
        }
    }
}

fn write_analysis(out: &mut String, analysis: &LoweredAnalysis) {
    match analysis {
        LoweredAnalysis::Op => {
            out.push_str(".op");
        }
        LoweredAnalysis::Dc {
            source_name,
            start,
            stop,
            step,
            ..
        } => {
            let _ = write!(
                out,
                ".dc {source_name} {} {} {}",
                format_spice_number(*start).expect("validated DC start is finite"),
                format_spice_number(*stop).expect("validated DC stop is finite"),
                format_spice_number(*step).expect("validated DC step is finite"),
            );
        }
        LoweredAnalysis::Ac {
            sweep,
            points,
            f_start_hz,
            f_stop_hz,
        } => {
            let _ = write!(
                out,
                ".ac {} {points} {} {}",
                sweep.spice_keyword(),
                format_spice_number(*f_start_hz).expect("validated AC f_start_hz is finite"),
                format_spice_number(*f_stop_hz).expect("validated AC f_stop_hz is finite"),
            );
        }
        LoweredAnalysis::Tran {
            step_s,
            stop_s,
            start_s,
            max_step_s,
            uic,
        } => {
            let _ = write!(
                out,
                ".tran {} {}",
                format_spice_number(*step_s).expect("validated TRAN step_s is finite"),
                format_spice_number(*stop_s).expect("validated TRAN stop_s is finite"),
            );
            if let Some(tmax) = max_step_s {
                let _ = write!(
                    out,
                    " {} {}",
                    format_spice_number(*start_s).expect("validated TRAN start_s is finite"),
                    format_spice_number(*tmax).expect("validated TRAN max_step_s is finite"),
                );
            } else if *start_s > 0.0 {
                let _ = write!(
                    out,
                    " {}",
                    format_spice_number(*start_s).expect("validated TRAN start_s is finite"),
                );
            }
            if *uic {
                out.push_str(" uic");
            }
        }
    }
}
