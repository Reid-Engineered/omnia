//! Integration tests for `omnia-sim-risc` (`S1.5`, `SD1`, `SD2`, `SD6`, `SD13`, `SK4`, `SK5`,
//! `SK11`, `SINV1`, `SINV5`, `SINV7`, `STC-lin-01`, `STC-ac-01`, `STC-tran-01`).

use std::f64::consts::PI;
use std::path::Path;
use std::process::Command as ProcessCommand;
use std::sync::Arc;
use std::time::{Duration, Instant};

use omnia_circuit::Circuit;
use omnia_doc::{
    Command, Doc, ItemId, Label, Orient, PIN_LATTICE_NM, ParamValue, PartId, Pt, Wire, parse_value,
};
use omnia_parts::Catalog;
use omnia_sim::{
    AcSweep, Analysis, CircuitIr, ProbeSpec, Sample, SampleRing, SimEngine, SimError, SimPhase,
    SimState, SolverOptions, Trace,
};
use omnia_sim_risc::{RiscEngine, map_run_error};
use omnia_symbols::SymbolLibrary;

const G: i32 = PIN_LATTICE_NM;

fn pt(gx: i32, gy: i32) -> Pt {
    Pt {
        x: gx * G,
        y: gy * G,
    }
}

fn place_builtin(
    doc: &mut Doc,
    catalog: &Catalog,
    source_id: &str,
    at: Pt,
    orient: Orient,
    designator: &str,
    value: Option<&str>,
) -> PartId {
    let cmd = catalog
        .place_command_with_value(source_id, at, orient, designator.into(), value)
        .unwrap_or_else(|e| panic!("place {source_id}: {e}"));
    let change = doc
        .apply(cmd)
        .unwrap_or_else(|e| panic!("apply {source_id}: {e}"));
    match change.added.as_slice() {
        [ItemId::Part(id)] => *id,
        other => panic!("expected one added part, got {other:?}"),
    }
}

fn pin(doc: &Doc, part: PartId, idx: usize) -> Pt {
    doc.pins(part).unwrap()[idx]
}

fn wire_segment(doc: &mut Doc, a: Pt, b: Pt) {
    if a != b {
        doc.apply(Command::AddWires(vec![Wire { a, b }])).unwrap();
    }
}

fn wire_chain(doc: &mut Doc, part_a: PartId, idx_a: usize, part_b: PartId, idx_b: usize) {
    let a = pin(doc, part_a, idx_a);
    let b = pin(doc, part_b, idx_b);
    wire_segment(doc, a, b);
}

/// Routes orthogonally between two part pins via a horizontal bus at `bus_gy * G` so wires never
/// cross intermediate pins on other rows.
fn wire_via_y_pins(
    doc: &mut Doc,
    part_a: PartId,
    idx_a: usize,
    part_b: PartId,
    idx_b: usize,
    bus_gy: i32,
) {
    let a = pin(doc, part_a, idx_a);
    let b = pin(doc, part_b, idx_b);
    let bus_y = bus_gy * G;
    let a_bus = Pt { x: a.x, y: bus_y };
    let b_bus = Pt { x: b.x, y: bus_y };
    wire_segment(doc, a, a_bus);
    wire_segment(doc, a_bus, b_bus);
    wire_segment(doc, b_bus, b);
}

fn wire_to_ground_pin(doc: &mut Doc, part: PartId, idx: usize, gnd: PartId) {
    wire_via_y_pins(doc, part, idx, gnd, 0, 30);
}

fn label_pin(doc: &mut Doc, part: PartId, idx: usize, text: &str) {
    let at = pin(doc, part, idx);
    doc.apply(Command::AddLabel(Label {
        at,
        text: text.into(),
    }))
    .unwrap();
}

fn set_real_param(doc: &mut Doc, part: PartId, name: &str, raw: &str, unit: Option<&str>) {
    let value = parse_value(raw, unit).expect("valid PK4 real");
    doc.apply(Command::SetParam {
        part,
        name: name.into(),
        value: Some(ParamValue::Real {
            raw: raw.into(),
            value,
        }),
    })
    .unwrap();
}

fn set_enum_param(doc: &mut Doc, part: PartId, name: &str, variant: &str) {
    doc.apply(Command::SetParam {
        part,
        name: name.into(),
        value: Some(ParamValue::Enum(variant.into())),
    })
    .unwrap();
}

fn assert_sk4_close(actual: f64, expected: f64, label: &str) {
    let denom = expected.abs().max(1e-12);
    let rel = (actual - expected).abs() / denom;
    assert!(
        rel <= 1e-7,
        "{label}: actual={actual}, expected={expected}, rel={rel}"
    );
}

fn assert_sk5_close(actual: f64, expected: f64, label: &str) {
    let tol = 1e-4 * expected.abs() + 1e-6;
    let diff = (actual - expected).abs();
    assert!(
        diff <= tol,
        "{label}: actual={actual}, expected={expected}, diff={diff}, tol={tol}"
    );
}

/// `SINV1`: `omnia-sim-risc` has zero GPUI / `omnia-app` / `omnia-agent` / async runtime
/// dependency across all edges.
#[test]
fn sinv1_zero_gpui_dependency() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let output = ProcessCommand::new(env!("CARGO"))
        .current_dir(workspace)
        .args([
            "tree",
            "--locked",
            "--offline",
            "--all-features",
            "--target",
            "all",
            "--edges",
            "normal,build,dev",
            "--prefix",
            "none",
            "--format",
            "{p}",
            "-p",
            "omnia-sim-risc",
        ])
        .output()
        .expect("run cargo tree");
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8(output.stdout).expect("UTF-8 cargo tree");
    for line in tree.lines() {
        let name = line.split_whitespace().next().unwrap_or_default();
        assert!(
            name != "gpui"
                && !name.starts_with("gpui_")
                && name != "omnia-app"
                && name != "omnia-agent"
                && name != "tokio"
                && name != "async-std"
                && name != "smol",
            "SINV1 violation: omnia-sim-risc depends on {line}"
        );
    }
}

/// `STC-lin-01`: Resistive divider + Wheatstone bridge (`10 V`, `1k`/`2k`/`3k`/`4k`) on `OP` and
/// single-source `DC` sweep matching closed-form nodal voltages & branch current to `SK4` (`1e-7`).
#[test]
fn stc_lin_01_op_and_dc_wheatstone_divider() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();

    let v1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-dc",
        pt(0, 0),
        Orient::IDENTITY,
        "V1",
        Some("10"),
    );
    let gnd = place_builtin(
        &mut doc,
        &catalog,
        "omnia:ground",
        pt(0, 36),
        Orient::IDENTITY,
        "",
        None,
    );

    // Resistive divider: 1k (in -> div) + 2k (div -> 0).
    let r_div_top = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(16, 0),
        Orient::IDENTITY,
        "R1",
        Some("1k"),
    );
    let r_div_bot = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(16, 12),
        Orient::IDENTITY,
        "R2",
        Some("2k"),
    );

    // Wheatstone bridge legs: 1k/2k on left, 3k/4k on right.
    let r_l1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(32, 0),
        Orient::IDENTITY,
        "R3",
        Some("1k"),
    );
    let r_l2 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(32, 12),
        Orient::IDENTITY,
        "R4",
        Some("2k"),
    );
    let r_r1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(48, 0),
        Orient::IDENTITY,
        "R5",
        Some("3k"),
    );
    let r_r2 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(48, 12),
        Orient::IDENTITY,
        "R6",
        Some("4k"),
    );

    wire_to_ground_pin(&mut doc, v1, 1, gnd);
    label_pin(&mut doc, v1, 0, "in");

    for r in [r_div_top, r_l1, r_r1] {
        wire_via_y_pins(&mut doc, v1, 0, r, 0, -8);
    }
    for (top, bot, label) in [
        (r_div_top, r_div_bot, "div"),
        (r_l1, r_l2, "left"),
        (r_r1, r_r2, "right"),
    ] {
        wire_via_y_pins(&mut doc, top, 1, bot, 0, 6);
        label_pin(&mut doc, top, 1, label);
        wire_to_ground_pin(&mut doc, bot, 1, gnd);
    }

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let probes = vec![
        ProbeSpec::net_voltage("v_in", "in"),
        ProbeSpec::net_voltage("v_div", "div"),
        ProbeSpec::net_voltage("v_left", "left"),
        ProbeSpec::net_voltage("v_right", "right"),
        ProbeSpec::diff_voltage("v_bridge", "left", "right"),
        ProbeSpec::branch_current("i_v1", v1),
    ];

    let (ir_op, map_op) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &probes).unwrap();
    let engine = RiscEngine::with_options(SolverOptions::DIFFERENTIAL).unwrap();
    let res_op = engine
        .start_with_source_map(
            Arc::new(ir_op),
            Arc::new(map_op),
            Analysis::Op,
            Vec::new(),
            Vec::new(),
        )
        .unwrap()
        .wait()
        .unwrap();

    let expect_for = |vin: f64| {
        let v_div = vin * (2.0 / 3.0);
        let v_left = vin * (2.0 / 3.0);
        let v_right = vin * (4.0 / 7.0);
        let v_bridge = v_left - v_right;
        let i_v1 = -(vin / 3000.0 + vin / 3000.0 + vin / 7000.0);
        (v_div, v_left, v_right, v_bridge, i_v1)
    };

    let (e_div, e_left, e_right, e_bridge, e_iv1) = expect_for(10.0);
    let get_op = |name: &str| match res_op.trace(name).unwrap() {
        Trace::Real(_, samples) => {
            assert_eq!(samples.len(), 1);
            samples[0].y
        }
        Trace::Ac(_) => panic!("expected real trace"),
    };
    assert_sk4_close(get_op("v_in"), 10.0, "OP v_in");
    assert_sk4_close(get_op("v_div"), e_div, "OP v_div");
    assert_sk4_close(get_op("v_left"), e_left, "OP v_left");
    assert_sk4_close(get_op("v_right"), e_right, "OP v_right");
    assert_sk4_close(get_op("v_bridge"), e_bridge, "OP v_bridge");
    assert_sk4_close(get_op("i_v1"), e_iv1, "OP i_v1");

    // Single-source DC sweep from 0 V to 10 V in 2.5 V steps.
    let dc_analysis = Analysis::Dc {
        source: v1,
        start: 0.0,
        stop: 10.0,
        step: 2.5,
    };
    let (ir_dc, _) = CircuitIr::lower(&doc, &bindings, &dc_analysis, &probes).unwrap();
    let res_dc = engine
        .start(Arc::new(ir_dc), dc_analysis, Vec::new(), Vec::new())
        .unwrap()
        .wait()
        .unwrap();

    let Trace::Real(_, div_dc) = res_dc.trace("v_div").unwrap() else {
        panic!("expected DC real trace");
    };
    let Trace::Real(_, bridge_dc) = res_dc.trace("v_bridge").unwrap() else {
        panic!("expected DC real trace");
    };
    let Trace::Real(_, iv1_dc) = res_dc.trace("i_v1").unwrap() else {
        panic!("expected DC real trace");
    };
    assert_eq!(div_dc.len(), 5);
    for (idx, vin) in [0.0, 2.5, 5.0, 7.5, 10.0].into_iter().enumerate() {
        assert_sk4_close(div_dc[idx].t, vin, "DC axis");
        let (ed, _, _, eb, ei) = expect_for(vin);
        assert_sk4_close(div_dc[idx].y, ed, "DC v_div");
        assert_sk4_close(bridge_dc[idx].y, eb, "DC v_bridge");
        assert_sk4_close(iv1_dc[idx].y, ei, "DC i_v1");
    }
}

/// `STC-ac-01`: First-order RC low-pass (`10 kΩ`, `10 nF`) and RLC bandpass (`100 Ω`, `10 mH`,
/// `100 nF`) under `AC` (`dec 50 10 1Meg`).
#[test]
fn stc_ac_01_rc_lowpass_and_rlc_bandpass() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();

    // 1. First-order RC low-pass: 10k, 10nF -> f_c ≈ 1591.5494 Hz.
    {
        let mut doc = Doc::new();
        let vin = place_builtin(
            &mut doc,
            &catalog,
            "omnia:vsource-ac",
            pt(0, 0),
            Orient::IDENTITY,
            "V1",
            Some("0"),
        );
        set_real_param(&mut doc, vin, "ac_mag", "1", Some("V"));
        let r1 = place_builtin(
            &mut doc,
            &catalog,
            "omnia:resistor",
            pt(16, 0),
            Orient::IDENTITY,
            "R1",
            Some("10k"),
        );
        let c1 = place_builtin(
            &mut doc,
            &catalog,
            "omnia:capacitor",
            pt(32, 0),
            Orient::IDENTITY,
            "C1",
            Some("10n"),
        );
        let gnd = place_builtin(
            &mut doc,
            &catalog,
            "omnia:ground",
            pt(0, 36),
            Orient::IDENTITY,
            "",
            None,
        );

        wire_to_ground_pin(&mut doc, vin, 1, gnd);
        wire_via_y_pins(&mut doc, vin, 0, r1, 0, -8);
        wire_chain(&mut doc, r1, 1, c1, 0);
        wire_to_ground_pin(&mut doc, c1, 1, gnd);
        label_pin(&mut doc, r1, 1, "out");

        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let probes = vec![ProbeSpec::net_voltage("vout", "out")];

        let ac_dec = Analysis::Ac {
            sweep: AcSweep::Dec,
            points: 50,
            f_start_hz: 10.0,
            f_stop_hz: 1e6,
        };
        let (ir, _) = CircuitIr::lower(&doc, &bindings, &ac_dec, &probes).unwrap();
        let engine = RiscEngine::with_options(SolverOptions::DIFFERENTIAL).unwrap();
        let res = engine
            .start(Arc::new(ir), ac_dec, Vec::new(), Vec::new())
            .unwrap()
            .wait()
            .unwrap();

        let Trace::Ac(samples) = res.trace("vout").unwrap() else {
            panic!("expected AC trace");
        };
        assert_eq!(samples.len(), 251);
        let fc = 1.0 / (2.0 * PI * 10e3 * 10e-9);
        let bw = omnia_sim::measure::bandwidth_3db(samples).unwrap();
        assert!(
            (bw - fc).abs() / fc < 1e-3,
            "3dB bandwidth {bw} Hz vs analytical {fc} Hz"
        );

        // Exact evaluation at f_c via Lin 1-point sweep: -3.0103 dB and -45°.
        let ac_fc = Analysis::Ac {
            sweep: AcSweep::Lin,
            points: 1,
            f_start_hz: fc,
            f_stop_hz: fc,
        };
        let (ir_fc, _) = CircuitIr::lower(&doc, &bindings, &ac_fc, &probes).unwrap();
        let res_fc = engine
            .start(Arc::new(ir_fc), ac_fc, Vec::new(), Vec::new())
            .unwrap()
            .wait()
            .unwrap();
        let Trace::Ac(fc_samples) = res_fc.trace("vout").unwrap() else {
            panic!("expected AC trace");
        };
        let db = 20.0 * fc_samples[0].magnitude.log10();
        let expected_db = 20.0 * std::f64::consts::FRAC_1_SQRT_2.log10();
        assert!((db - expected_db).abs() < 1e-6, "dB at fc: {db}");
        assert!(
            (fc_samples[0].phase_deg - (-45.0)).abs() < 1e-6,
            "phase at fc: {}",
            fc_samples[0].phase_deg
        );
    }

    // 2. Series RLC bandpass: V1 -> L1 (10 mH) -> C1 (100 nF) -> R1 (100 ohm) -> GND.
    {
        let mut doc = Doc::new();
        let vin = place_builtin(
            &mut doc,
            &catalog,
            "omnia:vsource-ac",
            pt(0, 0),
            Orient::IDENTITY,
            "V1",
            Some("0"),
        );
        set_real_param(&mut doc, vin, "ac_mag", "1", Some("V"));
        let l1 = place_builtin(
            &mut doc,
            &catalog,
            "omnia:inductor",
            pt(16, 0),
            Orient::IDENTITY,
            "L1",
            Some("10m"),
        );
        let c1 = place_builtin(
            &mut doc,
            &catalog,
            "omnia:capacitor",
            pt(32, 0),
            Orient::IDENTITY,
            "C1",
            Some("100n"),
        );
        let r1 = place_builtin(
            &mut doc,
            &catalog,
            "omnia:resistor",
            pt(48, 0),
            Orient::IDENTITY,
            "R1",
            Some("100"),
        );
        let gnd = place_builtin(
            &mut doc,
            &catalog,
            "omnia:ground",
            pt(0, 36),
            Orient::IDENTITY,
            "",
            None,
        );

        wire_to_ground_pin(&mut doc, vin, 1, gnd);
        wire_via_y_pins(&mut doc, vin, 0, l1, 0, -8);
        wire_chain(&mut doc, l1, 1, c1, 0);
        wire_chain(&mut doc, c1, 1, r1, 0);
        wire_to_ground_pin(&mut doc, r1, 1, gnd);
        label_pin(&mut doc, c1, 1, "bp_out");

        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let probes = vec![ProbeSpec::net_voltage("v_bp", "bp_out")];
        let ac_dec = Analysis::Ac {
            sweep: AcSweep::Dec,
            points: 50,
            f_start_hz: 10.0,
            f_stop_hz: 1e6,
        };
        let (ir, _) = CircuitIr::lower(&doc, &bindings, &ac_dec, &probes).unwrap();
        let engine = RiscEngine::with_options(SolverOptions::DIFFERENTIAL).unwrap();
        let res = engine
            .start(Arc::new(ir), ac_dec, Vec::new(), Vec::new())
            .unwrap()
            .wait()
            .unwrap();
        let Trace::Ac(samples) = res.trace("v_bp").unwrap() else {
            panic!("expected AC trace");
        };
        let f0 = 1.0 / (2.0 * PI * (10e-3_f64 * 100e-9_f64).sqrt());
        let peak = samples
            .iter()
            .max_by(|a, b| a.magnitude.total_cmp(&b.magnitude))
            .unwrap();
        assert!(
            (peak.hz - f0).abs() / f0 < 0.03,
            "RLC resonance {} Hz vs analytical {} Hz",
            peak.hz,
            f0
        );
        assert!(peak.magnitude > 0.99 && peak.magnitude <= 1.000001);
        for pair in samples.windows(2) {
            assert!(
                (pair[1].phase_deg - pair[0].phase_deg).abs() < 180.0,
                "phase jump between {} Hz and {} Hz: {} -> {}",
                pair[0].hz,
                pair[1].hz,
                pair[0].phase_deg,
                pair[1].phase_deg
            );
        }
    }
}

/// `STC-tran-01`: RC step response (`PULSE 0 5 1m 1u 1u 10m 20m`, `10 kΩ`, `100 nF`, `0..15 ms`)
/// streamed into `SampleRingProducer` and stored in `SimResult`.
#[test]
fn stc_tran_01_rc_step_and_ring_streaming() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();

    let vin = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-pulse",
        pt(0, 0),
        Orient::IDENTITY,
        "V1",
        Some("5"),
    );
    set_enum_param(&mut doc, vin, "waveform", "pulse");
    set_real_param(&mut doc, vin, "v1", "0", Some("V"));
    set_real_param(&mut doc, vin, "v2", "5", Some("V"));
    set_real_param(&mut doc, vin, "delay", "1m", Some("s"));
    set_real_param(&mut doc, vin, "rise", "1u", Some("s"));
    set_real_param(&mut doc, vin, "fall", "1u", Some("s"));
    set_real_param(&mut doc, vin, "width", "10m", Some("s"));
    set_real_param(&mut doc, vin, "period", "20m", Some("s"));

    let r1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(16, 0),
        Orient::IDENTITY,
        "R1",
        Some("10k"),
    );
    let c1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:capacitor",
        pt(32, 0),
        Orient::IDENTITY,
        "C1",
        Some("100n"),
    );
    let gnd = place_builtin(
        &mut doc,
        &catalog,
        "omnia:ground",
        pt(0, 36),
        Orient::IDENTITY,
        "",
        None,
    );

    wire_to_ground_pin(&mut doc, vin, 1, gnd);
    wire_via_y_pins(&mut doc, vin, 0, r1, 0, -8);
    wire_chain(&mut doc, r1, 1, c1, 0);
    wire_to_ground_pin(&mut doc, c1, 1, gnd);
    label_pin(&mut doc, r1, 1, "out");

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let probes = vec![ProbeSpec::net_voltage("vout", "out")];
    let tran = Analysis::Tran {
        step_s: 50e-6,
        stop_s: 0.015,
        start_s: 0.0,
        max_step_s: Some(25e-6),
        uic: false,
    };
    let (ir, _) = CircuitIr::lower(&doc, &bindings, &tran, &probes).unwrap();

    let (tx, mut rx) = SampleRing::split();
    let engine = RiscEngine::with_options(SolverOptions::DIFFERENTIAL).unwrap();
    let handle = engine
        .start(Arc::new(ir), tran, Vec::new(), vec![tx])
        .unwrap();
    let res = handle.wait().unwrap();

    let Trace::Real(_, samples) = res.trace("vout").unwrap() else {
        panic!("expected transient real trace");
    };
    assert!(!samples.is_empty());

    let mut ring_samples: Vec<Sample> = Vec::new();
    while let Some(s) = rx.pop() {
        ring_samples.push(s);
    }
    assert_eq!(rx.dropped_count(), 0);
    assert_eq!(ring_samples, *samples);

    let tau: f64 = 10e3 * 100e-9; // 1 ms
    let delay = 1e-3_f64;
    let rise = 1e-6_f64;
    let width = 10e-3_f64;
    let fall = 1e-6_f64;
    let v_amp = 5.0_f64;
    let t1 = delay + rise;
    let t2 = t1 + width;
    let t3 = t2 + fall;
    let v_t1 = (v_amp / rise) * (rise - tau * (1.0 - (-rise / tau).exp()));
    let v_t2 = v_amp + (v_t1 - v_amp) * (-width / tau).exp();
    let v_t3 = v_amp - (v_amp / fall) * (fall - tau * (1.0 - (-fall / tau).exp()))
        + (v_t2 - v_amp) * (-fall / tau).exp();

    let exact_rc_pulse = |t: f64| -> f64 {
        if t <= delay {
            0.0
        } else if t <= t1 {
            let dt = t - delay;
            (v_amp / rise) * (dt - tau * (1.0 - (-dt / tau).exp()))
        } else if t <= t2 {
            v_amp + (v_t1 - v_amp) * (-(t - t1) / tau).exp()
        } else if t <= t3 {
            let dt = t - t2;
            v_amp - (v_amp / fall) * (dt - tau * (1.0 - (-dt / tau).exp()))
                + (v_t2 - v_amp) * (-dt / tau).exp()
        } else {
            v_t3 * (-(t - t3) / tau).exp()
        }
    };

    for s in samples {
        let expected = exact_rc_pulse(s.t);
        assert_sk5_close(s.y, expected, &format!("TRAN t={}", s.t));
    }
}

/// `SINV5` + `SK11`: Pause, Resume, and Cancel via `ControlFlow::Break(())` terminate cleanly
/// within `SK11` (`100 ms`), including cancelling while paused.
#[test]
fn sinv5_pause_resume_and_cancel_within_sk11() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();

    let vin = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-ac",
        pt(0, 0),
        Orient::IDENTITY,
        "V1",
        Some("1"),
    );
    set_real_param(&mut doc, vin, "freq", "1k", Some("Hz"));
    let r1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(16, 0),
        Orient::IDENTITY,
        "R1",
        Some("1k"),
    );
    let c1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:capacitor",
        pt(32, 0),
        Orient::IDENTITY,
        "C1",
        Some("1u"),
    );
    let gnd = place_builtin(
        &mut doc,
        &catalog,
        "omnia:ground",
        pt(0, 36),
        Orient::IDENTITY,
        "",
        None,
    );

    wire_to_ground_pin(&mut doc, vin, 1, gnd);
    wire_via_y_pins(&mut doc, vin, 0, r1, 0, -8);
    wire_chain(&mut doc, r1, 1, c1, 0);
    wire_to_ground_pin(&mut doc, c1, 1, gnd);
    label_pin(&mut doc, r1, 1, "out");

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let probes = vec![ProbeSpec::net_voltage("vout", "out")];
    let long_tran = Analysis::Tran {
        step_s: 1e-5,
        stop_s: 10.0,
        start_s: 0.0,
        max_step_s: Some(1e-5),
        uic: false,
    };
    let (ir, _) = CircuitIr::lower(&doc, &bindings, &long_tran, &probes).unwrap();
    let ir = Arc::new(ir);
    let engine = RiscEngine::new();

    // 1. Pause -> verify paused & quiesced -> Resume -> Cancel -> wait within 100 ms.
    let (tx, mut rx) = SampleRing::split();
    let handle = engine
        .start(Arc::clone(&ir), long_tran.clone(), Vec::new(), vec![tx])
        .unwrap();

    let wait_start = Instant::now();
    while rx.pop().is_none() {
        assert!(wait_start.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(1));
    }
    handle.pause().unwrap();
    assert!(matches!(handle.state(), SimState::Paused { .. }));
    std::thread::sleep(Duration::from_millis(20));
    while rx.pop().is_some() {}
    std::thread::sleep(Duration::from_millis(20));
    assert!(rx.pop().is_none(), "no samples should stream while paused");

    handle.resume().unwrap();
    let resume_wait = Instant::now();
    while rx.pop().is_none() {
        assert!(resume_wait.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(1));
    }

    let cancel_t0 = Instant::now();
    handle.cancel();
    let outcome = handle.wait();
    assert_eq!(outcome.unwrap_err(), SimError::Cancelled);
    assert!(
        cancel_t0.elapsed() < Duration::from_millis(100),
        "SINV5 / SK11 cancel took {:?}",
        cancel_t0.elapsed()
    );

    // 2. Cancel directly while Paused must wake Condvar and return within 100 ms.
    let (tx2, mut rx2) = SampleRing::split();
    let handle2 = engine.start(ir, long_tran, Vec::new(), vec![tx2]).unwrap();
    let wait2 = Instant::now();
    while rx2.pop().is_none() {
        assert!(wait2.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(1));
    }
    handle2.pause().unwrap();
    let cancel_t1 = Instant::now();
    handle2.cancel();
    let outcome2 = handle2.wait();
    assert_eq!(outcome2.unwrap_err(), SimError::Cancelled);
    assert!(
        cancel_t1.elapsed() < Duration::from_millis(100),
        "paused cancel took {:?}",
        cancel_t1.elapsed()
    );
}

/// `SINV7`: Missing signal names always return `SimError::MissingSignal`, never `0.0`.
#[test]
fn sinv7_missing_signal_returns_error_never_zero() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();

    let v1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-dc",
        pt(0, 0),
        Orient::IDENTITY,
        "V1",
        Some("5"),
    );
    let r1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(16, 0),
        Orient::IDENTITY,
        "R1",
        Some("1k"),
    );
    let gnd = place_builtin(
        &mut doc,
        &catalog,
        "omnia:ground",
        pt(0, 36),
        Orient::IDENTITY,
        "",
        None,
    );
    wire_to_ground_pin(&mut doc, v1, 1, gnd);
    wire_via_y_pins(&mut doc, v1, 0, r1, 0, -8);
    wire_to_ground_pin(&mut doc, r1, 1, gnd);
    label_pin(&mut doc, v1, 0, "out");

    // Also add an isolated labelled wire with no devices attached so `CircuitIr::lower` assigns a
    // `NodeId` that has no SPICE device references and thus no allocated signal in `RIS-C`.
    doc.apply(Command::AddWires(vec![Wire {
        a: pt(40, 0),
        b: pt(44, 0),
    }]))
    .unwrap();
    doc.apply(Command::AddLabel(Label {
        at: pt(40, 0),
        text: "orphan".into(),
    }))
    .unwrap();

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let engine = RiscEngine::new();

    // Case 1: valid run -> querying an absent trace name returns `MissingSignal`.
    let probes = vec![ProbeSpec::net_voltage("vout", "out")];
    let (ir, _) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &probes).unwrap();
    let ir = Arc::new(ir);
    let result = engine
        .start(Arc::clone(&ir), Analysis::Op, Vec::new(), Vec::new())
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        result.trace("missing_trace").unwrap_err(),
        SimError::MissingSignal {
            name: "missing_trace".into()
        }
    );

    // Case 2: requesting a probe name not lowered into `ir` returns `MissingSignal`.
    let err = engine
        .start(
            ir,
            Analysis::Op,
            vec![ProbeSpec::net_voltage("ghost", "no_such_net")],
            Vec::new(),
        )
        .err()
        .expect("unknown probe must error");
    assert_eq!(
        err,
        SimError::MissingSignal {
            name: "ghost".into()
        }
    );

    // Case 3: lowered probe on an isolated node unallocated by `RIS-C` returns `MissingSignal`.
    let orphan_probes = vec![ProbeSpec::net_voltage("v_orphan", "orphan")];
    let (ir_orphan, _) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &orphan_probes).unwrap();
    let err_orphan = engine
        .start(Arc::new(ir_orphan), Analysis::Op, Vec::new(), Vec::new())
        .err()
        .expect("unallocated RIS-C node signal must error, never return 0.0");
    assert_eq!(
        err_orphan,
        SimError::MissingSignal {
            name: "v_orphan".into()
        }
    );

    // Case 4 (B1): strict probe verification rejects unverified label reuse and absent-SourceMap
    // reuse for `NetIdVoltage` and `BranchCurrent`.
    let out_net = bindings.net_of_pin(r1, 0).unwrap().net;
    let gnd_net = bindings.net_of_pin(r1, 1).unwrap().net;
    let mixed_probes = vec![
        ProbeSpec::net_voltage("Vout", "out"),
        ProbeSpec::diff_voltage("Vdiff", "out", "0"),
        ProbeSpec::net_id_voltage("Vnid", out_net),
        ProbeSpec::branch_current("Iv1", v1),
    ];
    let (ir_mixed, map_mixed) =
        CircuitIr::lower(&doc, &bindings, &Analysis::Op, &mixed_probes).unwrap();
    let ir_mixed = Arc::new(ir_mixed);
    let map_mixed = Arc::new(map_mixed);

    // Unverified non-ground label mismatches (even with `SourceMap`) must error.
    for mismatched in [
        ProbeSpec::net_voltage("Vout", "in"),
        ProbeSpec::diff_voltage("Vdiff", "in", "0"),
        ProbeSpec::branch_current("Vout", v1),
        ProbeSpec::diff_voltage("vout", "out", "0"),
        ProbeSpec::net_voltage("Vout", "0"),
        ProbeSpec::net_id_voltage("Vnid", gnd_net),
    ] {
        let mismatch_err = engine
            .start_with_source_map(
                Arc::clone(&ir_mixed),
                Arc::clone(&map_mixed),
                Analysis::Op,
                vec![mismatched],
                Vec::new(),
            )
            .err()
            .expect("unverified or mismatched target for existing probe name must error");
        assert!(matches!(mismatch_err, SimError::InvalidRequest(_)));
    }

    // Without `SourceMap` (`RiscEngine::start`), `NetIdVoltage` and `BranchCurrent` reuse must error.
    for unverified in [
        ProbeSpec::net_id_voltage("Vnid", out_net),
        ProbeSpec::branch_current("Iv1", v1),
    ] {
        let err = engine
            .start(
                Arc::clone(&ir_mixed),
                Analysis::Op,
                vec![unverified],
                Vec::new(),
            )
            .err()
            .expect("reusing IR probe without SourceMap verification must error");
        assert!(matches!(err, SimError::InvalidRequest(_)));
    }

    // Case 5 (B1): With `SourceMap`, verified `NetIdVoltage` and `BranchCurrent` reuse succeeds
    // case-insensitively and emits traces under the caller's requested casing.
    let lower_res = engine
        .start_with_source_map(
            Arc::clone(&ir_mixed),
            Arc::clone(&map_mixed),
            Analysis::Op,
            vec![
                ProbeSpec::net_id_voltage("vnid", out_net),
                ProbeSpec::branch_current("iv1", v1),
            ],
            Vec::new(),
        )
        .unwrap()
        .wait()
        .unwrap();
    let Trace::Real(_, lower_samples) = lower_res.trace("vnid").unwrap() else {
        panic!("expected real trace");
    };
    assert_sk4_close(lower_samples[0].y, 5.0, "case-folded probe vnid");
    let Trace::Real(_, iv1_samples) = lower_res.trace("iv1").unwrap() else {
        panic!("expected real trace");
    };
    assert_sk4_close(iv1_samples[0].y, -0.005, "case-folded probe iv1");

    // Case 6: `DiffNetIdVoltage` and `PinCurrent` probe reuse and `SINV7` missing-signal refusal.
    let pin_probes = vec![
        ProbeSpec::pin_current("Ip_r1_fwd", r1, 0, false),
        ProbeSpec::pin_current("Ip_r1_rev", r1, 0, true),
        ProbeSpec::diff_net_id_voltage("Vdiff_nid", Some(out_net), Some(gnd_net)),
        ProbeSpec::diff_net_id_voltage("Vdiff_gnd", Some(out_net), None),
    ];
    let (ir_pin, map_pin) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &pin_probes).unwrap();
    let ir_pin = Arc::new(ir_pin);
    let map_pin = Arc::new(map_pin);
    let pin_res = engine
        .start_with_source_map(
            Arc::clone(&ir_pin),
            Arc::clone(&map_pin),
            Analysis::Op,
            vec![
                ProbeSpec::pin_current("ip_r1_fwd", r1, 0, false),
                ProbeSpec::pin_current("ip_r1_rev", r1, 0, true),
                ProbeSpec::diff_net_id_voltage("vdiff_nid", Some(out_net), Some(gnd_net)),
                ProbeSpec::diff_net_id_voltage("vdiff_gnd", Some(out_net), None),
                // Re-probing the already-spliced pin under a fresh probe name also works.
                ProbeSpec::pin_current("ip_r1_alt", r1, 0, true),
            ],
            Vec::new(),
        )
        .unwrap()
        .wait()
        .unwrap();
    let val = |name: &str| match pin_res.trace(name).unwrap() {
        Trace::Real(_, s) => s[0].y,
        _ => panic!("expected real trace"),
    };
    assert_sk4_close(val("ip_r1_fwd"), 0.005, "ip_r1_fwd");
    assert_sk4_close(val("ip_r1_rev"), -0.005, "ip_r1_rev");
    assert_sk4_close(val("ip_r1_alt"), -0.005, "ip_r1_alt");
    assert_sk4_close(val("vdiff_nid"), 5.0, "vdiff_nid");
    assert_sk4_close(val("vdiff_gnd"), 5.0, "vdiff_gnd");

    // Reusing `Ip_r1_fwd` with a mismatched `reversed` flag or un-spliced pin fails cleanly.
    let mismatch_rev = engine
        .start_with_source_map(
            Arc::clone(&ir_pin),
            Arc::clone(&map_pin),
            Analysis::Op,
            vec![ProbeSpec::pin_current("Ip_r1_fwd", r1, 0, true)],
            Vec::new(),
        )
        .err()
        .expect("mismatched reversed flag must fail");
    assert!(matches!(mismatch_rev, SimError::InvalidRequest(_)));

    let unspliced = engine
        .start_with_source_map(
            Arc::clone(&ir_pin),
            Arc::clone(&map_pin),
            Analysis::Op,
            vec![ProbeSpec::pin_current("ip_r1_p1", r1, 1, false)],
            Vec::new(),
        )
        .err()
        .expect("un-spliced pin must return MissingSignal");
    assert_eq!(
        unspliced,
        SimError::MissingSignal {
            name: "ip_r1_p1".into()
        }
    );
}

/// `SD13`: Solver failures map through `SourceMap` to typed `SimError` with attributed `NetId`s
/// and `PartId`s (and zero leaked solver `NodeId` strings).
#[test]
fn sd13_maps_risc_errors_through_source_map() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();

    // Floating capacitor node with no DC path to ground -> singular DC operating point.
    let v1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-dc",
        pt(0, 0),
        Orient::IDENTITY,
        "V1",
        Some("5"),
    );
    let c1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:capacitor",
        pt(16, 0),
        Orient::IDENTITY,
        "C1",
        Some("1u"),
    );
    let c2 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:capacitor",
        pt(32, 0),
        Orient::IDENTITY,
        "C2",
        Some("1u"),
    );
    let gnd = place_builtin(
        &mut doc,
        &catalog,
        "omnia:ground",
        pt(0, 36),
        Orient::IDENTITY,
        "",
        None,
    );

    wire_to_ground_pin(&mut doc, v1, 1, gnd);
    wire_via_y_pins(&mut doc, v1, 0, c1, 0, -8);
    wire_chain(&mut doc, c1, 1, c2, 0);
    wire_to_ground_pin(&mut doc, c2, 1, gnd);
    label_pin(&mut doc, c1, 1, "floating_cap");

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let probes = vec![ProbeSpec::net_voltage("v_float", "floating_cap")];
    let (ir, source_map) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &probes).unwrap();
    let ir = Arc::new(ir);
    let source_map = Arc::new(source_map);

    let engine = RiscEngine::new();
    let float_net = bindings.net_of_pin(c1, 1).unwrap().net;
    let err = engine
        .start_with_source_map(
            Arc::clone(&ir),
            Arc::clone(&source_map),
            Analysis::Op,
            Vec::new(),
            Vec::new(),
        )
        .unwrap()
        .wait()
        .unwrap_err();

    match &err {
        SimError::SingularMatrix { nodes } => {
            assert!(!nodes.is_empty());
            let expected_tag = format!("net:{}", float_net.0);
            assert!(
                nodes
                    .iter()
                    .any(|n| n.nets.iter().any(|name| name == &expected_tag))
            );
            assert!(
                nodes
                    .iter()
                    .any(|n| n.parts.contains(&c1) && n.parts.contains(&c2))
            );
            for n in nodes {
                assert!(
                    !n.nets
                        .iter()
                        .any(|s| s.starts_with('n') && s[1..].chars().all(|c| c.is_ascii_digit())),
                    "solver NodeId must not leak into user diagnostic: {:?}",
                    n.nets
                );
            }
        }
        other => panic!("expected SingularMatrix, got {other:?}"),
    }

    // Verify `map_run_error` treats probe names consistently (ASCII case-insensitive).
    let upper_probes = vec![ProbeSpec::net_voltage("V_FLOAT", "floating_cap")];
    let singular_err = risc_c::RunError::Analysis {
        index: 0,
        kind: "op",
        source: risc_c::Error::Singular("empty equation".into()),
    };
    match map_run_error(&singular_err, &ir, &upper_probes, Some(&source_map)) {
        SimError::SingularMatrix { nodes } => {
            assert!(
                nodes
                    .iter()
                    .any(|n| n.nets.iter().any(|name| name == "floating_cap"))
            );
        }
        other => panic!("expected SingularMatrix, got {other:?}"),
    }

    // Verify direct `map_run_error` variants cleanly (a `NoConvergence` signal that names
    // nothing in this circuit attributes nothing).
    let conv_err = risc_c::RunError::Analysis {
        index: 0,
        kind: "dc",
        source: risc_c::Error::Convergence {
            iterations: 100,
            residual: 1e-2,
            signal: "v(absent)".into(),
        },
    };
    assert_eq!(
        map_run_error(&conv_err, &ir, &probes, Some(&source_map)),
        SimError::NoConvergence {
            phase: SimPhase::Dc,
            step_t: None,
            nodes: Vec::new(),
        }
    );

    let tstep_err = risc_c::RunError::Analysis {
        index: 0,
        kind: "tran",
        source: risc_c::Error::TimeStep {
            time: 1.25e-6,
            reason: "minimum step reached".into(),
        },
    };
    assert_eq!(
        map_run_error(&tstep_err, &ir, &probes, Some(&source_map)),
        SimError::TimestepTooSmall { t: 1.25e-6 }
    );

    let cancel_err = risc_c::RunError::Analysis {
        index: 0,
        kind: "tran",
        source: risc_c::Error::Cancelled,
    };
    assert_eq!(
        map_run_error(&cancel_err, &ir, &probes, Some(&source_map)),
        SimError::Cancelled
    );
}

#[test]
fn engine_metadata_drop_cleanup_and_analysis_override() {
    let engine = RiscEngine::new();
    assert_eq!(engine.kind(), omnia_sim::EngineKind::RisC);

    let bad_opts = SolverOptions {
        reltol: 0.0,
        ..SolverOptions::INTERACTIVE
    };
    assert!(matches!(
        RiscEngine::with_options(bad_opts),
        Err(SimError::InvalidRequest(_))
    ));

    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();
    let v1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-ac",
        pt(0, 0),
        Orient::IDENTITY,
        "V1",
        Some("5"),
    );
    set_real_param(&mut doc, v1, "dc", "5", Some("V"));
    set_real_param(&mut doc, v1, "ac_mag", "1", Some("V"));
    let r1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(16, 0),
        Orient::IDENTITY,
        "R1",
        Some("1k"),
    );
    let c1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:capacitor",
        pt(32, 0),
        Orient::IDENTITY,
        "C1",
        Some("1u"),
    );
    let gnd = place_builtin(
        &mut doc,
        &catalog,
        "omnia:ground",
        pt(0, 36),
        Orient::IDENTITY,
        "",
        None,
    );
    wire_to_ground_pin(&mut doc, v1, 1, gnd);
    wire_via_y_pins(&mut doc, v1, 0, r1, 0, -8);
    wire_chain(&mut doc, r1, 1, c1, 0);
    wire_to_ground_pin(&mut doc, c1, 1, gnd);
    label_pin(&mut doc, r1, 1, "out");

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let probes = vec![ProbeSpec::net_voltage("vout", "out")];
    let (ir, source_map) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &probes).unwrap();
    let ir = Arc::new(ir);
    let source_map = Arc::new(source_map);

    // Non-transient (`Op`) runs reject `pause()` without switching to `SimState::Paused`.
    let op_handle = engine
        .start(Arc::clone(&ir), Analysis::Op, Vec::new(), Vec::new())
        .unwrap();
    if let Err(err) = op_handle.pause() {
        assert!(matches!(err, SimError::InvalidRequest(_)));
        assert!(!matches!(op_handle.state(), SimState::Paused { .. }));
    } else {
        panic!("pause() on non-transient OP run must be rejected");
    }
    assert!(op_handle.wait().is_ok());

    // Override lowered `Op` with `Dc` via shared `CircuitIr::resolve_analysis`.
    let dc = Analysis::Dc {
        source: v1,
        start: 1.0,
        stop: 3.0,
        step: 1.0,
    };
    let dc_res = engine
        .start_with_source_map(
            Arc::clone(&ir),
            Arc::clone(&source_map),
            dc,
            Vec::new(),
            Vec::new(),
        )
        .unwrap()
        .wait()
        .unwrap();
    assert!(matches!(dc_res.trace("vout").unwrap(), Trace::Real(_, s) if s.len() == 3));

    // Override lowered `Op` with `Ac` on the same `Arc<CircuitIr>`.
    let ac = Analysis::Ac {
        sweep: AcSweep::Lin,
        points: 3,
        f_start_hz: 100.0,
        f_stop_hz: 1000.0,
    };
    let ac_res = engine
        .start(Arc::clone(&ir), ac, Vec::new(), Vec::new())
        .unwrap()
        .wait()
        .unwrap();
    assert!(matches!(ac_res.trace("vout").unwrap(), Trace::Ac(s) if s.len() == 3));

    // Dropping an active handle cancels and joins cleanly within SK11.
    let long_tran = Analysis::Tran {
        step_s: 1e-5,
        stop_s: 10.0,
        start_s: 0.0,
        max_step_s: Some(1e-5),
        uic: false,
    };
    let handle = engine.start(ir, long_tran, Vec::new(), Vec::new()).unwrap();
    let drop_t0 = Instant::now();
    drop(handle);
    assert!(
        drop_t0.elapsed() < Duration::from_millis(100),
        "handle Drop cleanup took {:?}",
        drop_t0.elapsed()
    );
}
