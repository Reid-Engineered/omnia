//! Dual-engine differential parity suite (`S2.1`, `SB7`, `SINV8`).
//!
//! Each test builds one `STC-*` reference circuit, runs it on `RIS-C` and `ngspice` under the
//! tightened `SK2` differential options, and asserts that the engines agree within `SK4`
//! (linear `OP`/`DC`) or `SK5` (nonlinear `OP`/`DC`, `AC`, `TRAN`). Closed-form checks named by
//! the scenario run alongside the engine-to-engine comparison.

use std::f64::consts::PI;
use std::sync::Arc;
use std::time::{Duration, Instant};

use omnia_doc::PartId;
use omnia_sim::{
    AcSweep, Analysis, ErcCode, ProbeSpec, Sample, SimEngine, SimError, SimState, SolverOptions,
    blocks_run,
};
use omnia_sim_tests::{
    Engines, Fixture, GROUND, Gate, assert_expected, assert_gate, db, interpolate, pid_is_alive,
    real_trace,
};

fn dc_source(fx: &mut Fixture, designator: &str, volts: &str, pos: &str, neg: &str) -> PartId {
    fx.part("omnia:vsource-dc", designator, Some(volts), &[pos, neg])
}

fn resistor(fx: &mut Fixture, designator: &str, value: &str, a: &str, b: &str) -> PartId {
    fx.part("omnia:resistor", designator, Some(value), &[a, b])
}

fn dc_sweep(source: PartId, start: f64, stop: f64, step: f64) -> Analysis {
    Analysis::Dc {
        source,
        start,
        stop,
        step,
    }
}

// ---------------------------------------------------------------------------------------------
// Linear OP / DC (SK4)
// ---------------------------------------------------------------------------------------------

/// `STC-lin-01`: resistive divider and Wheatstone bridge (`10 V`, `1k`/`2k`/`3k`/`4k`) on `OP`
/// and `DC`; both engines match the closed-form nodal voltages and source current and each
/// other to `SK4`.
#[test]
fn stc_lin_01_divider_and_wheatstone_parity() {
    let Some(engines) = Engines::differential() else {
        return;
    };
    let mut fx = Fixture::new();
    let v1 = dc_source(&mut fx, "V1", "10", "vin", GROUND);
    resistor(&mut fx, "R1", "1k", "vin", "vdiv");
    resistor(&mut fx, "R2", "2k", "vdiv", GROUND);
    resistor(&mut fx, "R3", "1k", "vin", "vleft");
    resistor(&mut fx, "R4", "2k", "vleft", GROUND);
    resistor(&mut fx, "R5", "3k", "vin", "vright");
    resistor(&mut fx, "R6", "4k", "vright", GROUND);
    let probes = [
        ProbeSpec::net_voltage("vin", "vin"),
        ProbeSpec::net_voltage("vdiv", "vdiv"),
        ProbeSpec::net_voltage("vleft", "vleft"),
        ProbeSpec::net_voltage("vright", "vright"),
        ProbeSpec::diff_voltage("vbridge", "vleft", "vright"),
        ProbeSpec::branch_current("i_v1", v1),
    ];

    let op = engines.run(&fx, &Analysis::Op, &probes);
    let expected = [
        ("vin", 10.0),
        ("vdiv", 10.0 * 2.0 / 3.0),
        ("vleft", 10.0 * 2.0 / 3.0),
        ("vright", 10.0 * 4.0 / 7.0),
        ("vbridge", 10.0 * (2.0 / 3.0 - 4.0 / 7.0)),
        ("i_v1", -10.0 * (2.0 / 3000.0 + 1.0 / 7000.0)),
    ];
    for (name, value) in expected {
        let (risc, ngspice) = op.assert_op(Gate::Sk4, name);
        assert_expected(Gate::Sk4, risc, value, &format!("RIS-C OP {name}"));
        assert_expected(Gate::Sk4, ngspice, value, &format!("ngspice OP {name}"));
    }

    let dc = engines.run(&fx, &dc_sweep(v1, 0.0, 10.0, 0.5), &probes);
    for name in ["vin", "vdiv", "vleft", "vright", "vbridge", "i_v1"] {
        let (risc, _) = dc.assert_dc(Gate::Sk4, name);
        assert_eq!(risc.len(), 21, "DC {name}: 0..10 V step 0.5 V");
    }
    let (vbridge, _) = dc.assert_dc(Gate::Sk4, "vbridge");
    for s in vbridge {
        assert_expected(Gate::Sk4, s.y, s.t * (2.0 / 3.0 - 4.0 / 7.0), "DC vbridge");
    }
}

/// `STC-lin-02`: dependent-source network. `V1 = 1 V` drives `R1 = 1k`; VCVS `E1` (gain `5`)
/// senses `vin` and drives `eout` into `R2 = 1k` / `R3 = 1k` (`vload = 2.5 V`); VCCS `G1`
/// (`gm = 0.4 mS`) senses `eout` and drives `R4 = 1k`. Both engines match the analytical gain,
/// input current and output currents, and each other, to `SK4`.
#[test]
fn stc_lin_02_dependent_sources_parity() {
    let Some(engines) = Engines::differential() else {
        return;
    };
    let mut fx = Fixture::new();
    let v1 = dc_source(&mut fx, "V1", "1", "vin", GROUND);
    resistor(&mut fx, "R1", "1k", "vin", GROUND);
    fx.part(
        "omnia:vcvs",
        "E1",
        Some("5"),
        &["eout", GROUND, "vin", GROUND],
    );
    resistor(&mut fx, "R2", "1k", "eout", "vload");
    resistor(&mut fx, "R3", "1k", "vload", GROUND);
    fx.part(
        "omnia:vccs",
        "G1",
        Some("0.4m"),
        &[GROUND, "gout", "eout", GROUND],
    );
    resistor(&mut fx, "R4", "1k", "gout", GROUND);
    let probes = [
        ProbeSpec::net_voltage("vin", "vin"),
        ProbeSpec::net_voltage("eout", "eout"),
        ProbeSpec::net_voltage("vload", "vload"),
        ProbeSpec::net_voltage("gout", "gout"),
        ProbeSpec::branch_current("i_in", v1),
    ];
    let op = engines.run(&fx, &Analysis::Op, &probes);
    let (_, vin) = op.assert_op(Gate::Sk4, "vin");
    let (risc_e, ngspice_e) = op.assert_op(Gate::Sk4, "eout");
    // E gain: V(eout) / V(vin) = 5.
    assert_expected(Gate::Sk4, risc_e / vin, 5.0, "RIS-C VCVS gain");
    assert_expected(Gate::Sk4, ngspice_e / vin, 5.0, "ngspice VCVS gain");
    // VCVS output current through R2 + R3 = 5 V / 2k.
    let (risc_l, ngspice_l) = op.assert_op(Gate::Sk4, "vload");
    assert_expected(
        Gate::Sk4,
        (risc_e - risc_l) / 1e3,
        2.5e-3,
        "RIS-C E1 out current",
    );
    assert_expected(
        Gate::Sk4,
        (ngspice_e - ngspice_l) / 1e3,
        2.5e-3,
        "ngspice E1 out current",
    );
    // VCCS: gm * V(eout) = 2 mA flows out+ -> out- through the source, into `gout`.
    let (risc_g, ngspice_g) = op.assert_op(Gate::Sk4, "gout");
    assert_expected(Gate::Sk4, risc_g, 2.0, "RIS-C VCCS output");
    assert_expected(Gate::Sk4, ngspice_g, 2.0, "ngspice VCCS output");
    // Input current: only R1 loads V1 (dependent-source inputs draw nothing).
    let (risc_i, ngspice_i) = op.assert_op(Gate::Sk4, "i_in");
    assert_expected(Gate::Sk4, risc_i, -1e-3, "RIS-C input current");
    assert_expected(Gate::Sk4, ngspice_i, -1e-3, "ngspice input current");
}

// ---------------------------------------------------------------------------------------------
// Nonlinear OP / DC (SK5)
// ---------------------------------------------------------------------------------------------

/// `STC-nl-01`: half-wave signal diode (`1N4148` class) into a `1k` load, `DC` sweep
/// `-2 V..+5 V`. Knee voltage (diode drop at `V_in = 5 V`) lies in `0.65..0.72 V`, and the
/// output and source current agree across engines within `SK5` at every sweep point.
#[test]
fn stc_nl_01_half_wave_diode_parity() {
    let Some(engines) = Engines::differential() else {
        return;
    };
    let mut fx = Fixture::new();
    let v1 = dc_source(&mut fx, "V1", "5", "vin", GROUND);
    fx.part("omnia:diode-signal", "D1", None, &["vin", "vout"]);
    resistor(&mut fx, "R1", "1k", "vout", GROUND);
    let probes = [
        ProbeSpec::net_voltage("vin", "vin"),
        ProbeSpec::net_voltage("vout", "vout"),
        ProbeSpec::diff_voltage("vd", "vin", "vout"),
        ProbeSpec::branch_current("i_v1", v1),
    ];

    let op = engines.run(&fx, &Analysis::Op, &probes);
    for name in ["vout", "vd", "i_v1"] {
        op.assert_op(Gate::Sk5, name);
    }
    let (risc_vd, ngspice_vd) = op.op("vd");
    for (engine, vd) in [("RIS-C", risc_vd), ("ngspice", ngspice_vd)] {
        assert!(
            (0.65..=0.72).contains(&vd),
            "{engine}: knee voltage {vd} V outside 0.65..0.72 V"
        );
    }

    let dc = engines.run(&fx, &dc_sweep(v1, -2.0, 5.0, 0.05), &probes);
    for name in ["vout", "vd", "i_v1"] {
        let (risc, _) = dc.assert_dc(Gate::Sk5, name);
        assert_eq!(risc.len(), 141, "DC {name}: -2..5 V step 50 mV");
    }
    // Reverse bias blocks: below 0 V the load sees only the diode's nA-scale leakage.
    let (vout, _) = dc.assert_dc(Gate::Sk5, "vout");
    assert!(vout.iter().filter(|s| s.t <= 0.0).all(|s| s.y.abs() < 1e-5));
}

/// `STC-nl-02`: common-emitter NPN (`2N2222` class) biased from `12 V` (`R1 = 47k`, `R2 = 10k`,
/// `RC = 2.2k`, `RE = 470`, collector current measured by a `0 V` source). `V_B`, `V_C`, `V_E`
/// and `I_C` agree within `SK5` at the operating point and across a `0..12 V` supply sweep.
#[test]
fn stc_nl_02_common_emitter_npn_parity() {
    let Some(engines) = Engines::differential() else {
        return;
    };
    let mut fx = Fixture::new();
    let vcc = dc_source(&mut fx, "V1", "12", "vcc", GROUND);
    resistor(&mut fx, "R1", "47k", "vcc", "vb");
    resistor(&mut fx, "R2", "10k", "vb", GROUND);
    resistor(&mut fx, "RC", "2.2k", "vcc", "vrc");
    let vm = dc_source(&mut fx, "VM", "0", "vrc", "vc");
    fx.part("omnia:bjt-npn-gp", "Q1", None, &["vc", "vb", "ve"]);
    resistor(&mut fx, "RE", "470", "ve", GROUND);
    let probes = [
        ProbeSpec::net_voltage("vb", "vb"),
        ProbeSpec::net_voltage("vc", "vc"),
        ProbeSpec::net_voltage("ve", "ve"),
        ProbeSpec::branch_current("ic", vm),
    ];

    let op = engines.run(&fx, &Analysis::Op, &probes);
    for name in ["vb", "vc", "ve", "ic"] {
        op.assert_op(Gate::Sk5, name);
    }
    // Forward-active bias sanity on both engines: V_BE ≈ 0.6..0.75 V, V_C > V_E, I_C ≈ V_E / RE.
    for (engine, result) in [("RIS-C", &op.risc), ("ngspice", &op.ngspice)] {
        let v = |n| omnia_sim_tests::op_value(result, n);
        let vbe = v("vb") - v("ve");
        assert!((0.6..=0.75).contains(&vbe), "{engine}: V_BE {vbe}");
        assert!(v("vc") > v("ve") + 0.3, "{engine}: not in forward-active");
        let ic = v("ic");
        assert!(
            (ic - v("ve") / 470.0).abs() < 0.02 * ic,
            "{engine}: I_C {ic} vs I_E {}",
            v("ve") / 470.0
        );
    }

    let dc = engines.run(&fx, &dc_sweep(vcc, 0.0, 12.0, 0.1), &probes);
    for name in ["vb", "vc", "ve", "ic"] {
        dc.assert_dc(Gate::Sk5, name);
    }
}

/// `STC-nl-03`: enhancement NMOS (`2N7000` class) common-source inverter (`V_DD = 5 V`,
/// `R_D = 1k`), `V_GS` sweep `0..5 V`. The threshold transition and drain current agree within
/// `SK5` at every sweep point.
#[test]
fn stc_nl_03_nmos_inverter_parity() {
    let Some(engines) = Engines::differential() else {
        return;
    };
    let mut fx = Fixture::new();
    let vdd = dc_source(&mut fx, "VDD", "5", "vdd", GROUND);
    let vgs = dc_source(&mut fx, "VGS", "3", "vg", GROUND);
    resistor(&mut fx, "RD", "1k", "vdd", "vd");
    fx.part("omnia:mosfet-nmos-enh", "M1", None, &["vd", "vg", GROUND]);
    let probes = [
        ProbeSpec::net_voltage("vd", "vd"),
        ProbeSpec::branch_current("idd", vdd),
    ];

    let op = engines.run(&fx, &Analysis::Op, &probes);
    op.assert_op(Gate::Sk5, "vd");
    op.assert_op(Gate::Sk5, "idd");

    let dc = engines.run(&fx, &dc_sweep(vgs, 0.0, 5.0, 0.02), &probes);
    let (vd, _) = dc.assert_dc(Gate::Sk5, "vd");
    let (idd, _) = dc.assert_dc(Gate::Sk5, "idd");
    assert_eq!(vd.len(), 251, "0..5 V step 20 mV");
    // Below threshold (`VTO = 2 V`) the drain sits at V_DD; well above it the device pulls the
    // drain low (triode) and conducts most of V_DD / R_D.
    for s in vd.iter().filter(|s| s.t < 1.9) {
        assert!(
            (s.y - 5.0).abs() < 1e-3,
            "off-state drain {} at {}",
            s.y,
            s.t
        );
    }
    let on = vd.last().unwrap();
    assert!(on.y < 0.5, "on-state drain {} V", on.y);
    assert!(idd.last().unwrap().y < -4.5e-3, "on-state supply current");
}

/// `STC-nl-04`: standalone inverting op-amp (`R1 = 10k`, `R2 = 22k`, `V_in = 1 V`, `±12 V`
/// rails, JFET-input macromodel). `V_out ≈ -2.200 V` in the linear region, saturates cleanly
/// short of the `±12 V` rails at the sweep ends, and both engines agree within `SK5`.
#[test]
fn stc_nl_04_inverting_opamp_parity() {
    let Some(engines) = Engines::differential() else {
        return;
    };
    let (fx, vin) = inverting_opamp(false);
    let probes = [
        ProbeSpec::net_voltage("vout", "vout"),
        ProbeSpec::net_voltage("vinn", "vinn"),
        ProbeSpec::branch_current("i_in", vin),
    ];
    let op = engines.run(&fx, &Analysis::Op, &probes);
    let (risc, ngspice) = op.assert_op(Gate::Sk5, "vout");
    op.assert_op(Gate::Sk5, "vinn");
    op.assert_op(Gate::Sk5, "i_in");
    for (engine, vout) in [("RIS-C", risc), ("ngspice", ngspice)] {
        // Closed loop with A_OL = 2e5: -2.2 / (1 + 3.2 / 2e5) ≈ -2.19996 V.
        assert!((vout + 2.2).abs() < 1e-3, "{engine}: V_out {vout} V");
    }

    let dc = engines.run(&fx, &dc_sweep(vin, -10.0, 10.0, 0.1), &probes);
    let (vout, _) = dc.assert_dc(Gate::Sk5, "vout");
    dc.assert_dc(Gate::Sk5, "vinn");
    dc.assert_dc(Gate::Sk5, "i_in");
    let (low, high) = (vout.last().unwrap().y, vout.first().unwrap().y);
    // V_in = +10 V drives the output to the negative clamp and -10 V to the positive one.
    assert!((-12.0..-10.0).contains(&low), "negative saturation {low} V");
    assert!((10.0..12.0).contains(&high), "positive saturation {high} V");
    // Saturation is flat: the last volt of the sweep moves the output by under 1 %.
    let flat = interpolate(vout, 9.0);
    assert!(
        (flat - low).abs() < 0.01 * low.abs(),
        "clamp not flat: {flat} vs {low}"
    );
    let flat = interpolate(vout, -9.0);
    assert!(
        (flat - high).abs() < 0.01 * high.abs(),
        "positive clamp not flat: {flat} vs {high}"
    );
}

/// Inverting amplifier shared by `STC-nl-04` (`DC` source) and `STC-ac-02` (`AC` source).
fn inverting_opamp(ac: bool) -> (Fixture, PartId) {
    let mut fx = Fixture::new();
    let vin = if ac {
        let v = fx.part("omnia:vsource-ac", "V1", None, &["vsrc", GROUND]);
        fx.set_real(v, "ac_mag", "1", Some("V"));
        fx.set_real(v, "ampl", "0", Some("V"));
        v
    } else {
        dc_source(&mut fx, "V1", "1", "vsrc", GROUND)
    };
    resistor(&mut fx, "R1", "10k", "vsrc", "vinn");
    resistor(&mut fx, "R2", "22k", "vinn", "vout");
    fx.part_by_number(
        "omnia:opamp-jfet",
        "U1",
        None,
        &[
            ("3", GROUND),
            ("2", "vinn"),
            ("8", "+12V"),
            ("4", "-12V"),
            ("1", "vout"),
        ],
    );
    fx.part("omnia:rail-pos-12v", "", None, &["+12V"]);
    fx.part("omnia:rail-neg-12v", "", None, &["-12V"]);
    (fx, vin)
}

// ---------------------------------------------------------------------------------------------
// AC (0.05 dB / 0.5°)
// ---------------------------------------------------------------------------------------------

fn ac_source(fx: &mut Fixture, designator: &str, pos: &str) -> PartId {
    let v = fx.part("omnia:vsource-ac", designator, None, &[pos, GROUND]);
    fx.set_real(v, "ac_mag", "1", Some("V"));
    v
}

/// `STC-ac-01`: RC low-pass (`10k`, `10n`) and series RLC band-pass (`10 mH`, `100 nF`,
/// `100 Ω`) on `AC dec 50 10 1Meg`. `-3.01 dB` / `-45°` at `f_c ≈ 1591.5 Hz`, unity gain at
/// resonance, and engine agreement within `0.05 dB` / `0.5°` at every frequency.
#[test]
fn stc_ac_01_rc_lowpass_and_rlc_bandpass_parity() {
    let Some(engines) = Engines::differential() else {
        return;
    };
    let mut fx = Fixture::new();
    ac_source(&mut fx, "V1", "vin");
    resistor(&mut fx, "R1", "10k", "vin", "vrc");
    fx.part("omnia:capacitor", "C1", Some("10n"), &["vrc", GROUND]);
    ac_source(&mut fx, "V2", "vin2");
    fx.part("omnia:inductor", "L1", Some("10m"), &["vin2", "vl"]);
    fx.part("omnia:capacitor", "C2", Some("100n"), &["vl", "vr"]);
    resistor(&mut fx, "R2", "100", "vr", GROUND);
    let probes = [
        ProbeSpec::net_voltage("vrc", "vrc"),
        ProbeSpec::net_voltage("vr", "vr"),
    ];
    let ac = Analysis::Ac {
        sweep: AcSweep::Dec,
        points: 50,
        f_start_hz: 10.0,
        f_stop_hz: 1e6,
    };
    let pair = engines.run(&fx, &ac, &probes);
    let (lowpass, _) = pair.assert_ac("vrc");
    let (bandpass, _) = pair.assert_ac("vr");
    assert_eq!(lowpass.len(), 251, "dec 50 over five decades");
    let fc = 1.0 / (2.0 * PI * 10e3 * 10e-9);
    for s in lowpass {
        let x = s.hz / fc;
        let expected_db = -10.0 * (1.0 + x * x).log10();
        assert!(
            (db(s.magnitude) - expected_db).abs() <= 0.05,
            "RC |H| at {} Hz",
            s.hz
        );
        assert!(
            (s.phase_deg + x.atan().to_degrees()).abs() <= 0.5,
            "RC phase at {} Hz",
            s.hz
        );
    }

    // Resonance: one-point sweep at f_0 = 1 / (2π sqrt(LC)).
    let f0 = 1.0 / (2.0 * PI * (10e-3_f64 * 100e-9).sqrt());
    let at_f0 = Analysis::Ac {
        sweep: AcSweep::Lin,
        points: 1,
        f_start_hz: f0,
        f_stop_hz: f0,
    };
    let pair = engines.run(&fx, &at_f0, &probes);
    let (risc, ngspice) = pair.assert_ac("vr");
    for (engine, s) in [("RIS-C", risc[0]), ("ngspice", ngspice[0])] {
        assert!(db(s.magnitude).abs() <= 0.05, "{engine}: resonance gain");
        assert!(s.phase_deg.abs() <= 0.5, "{engine}: resonance phase");
    }
    assert!(bandpass.iter().all(|s| db(s.magnitude) <= 0.05));
}

/// `STC-ac-02`: inverting op-amp closed-loop response (`R1 = 10k`, `R2 = 22k`, JFET-input
/// macromodel, `GBW = 3 MHz`). Flat `+6.85 dB` passband, `-3 dB` near `GBW / (1 + R2/R1)`,
/// `-20 dB/dec` roll-off beyond it, and engine agreement within `0.05 dB` / `0.5°`.
#[test]
fn stc_ac_02_inverting_opamp_response_parity() {
    let Some(engines) = Engines::differential() else {
        return;
    };
    let (fx, _) = inverting_opamp(true);
    let probes = [ProbeSpec::net_voltage("vout", "vout")];
    let ac = Analysis::Ac {
        sweep: AcSweep::Dec,
        points: 50,
        f_start_hz: 10.0,
        f_stop_hz: 1e8,
    };
    let pair = engines.run(&fx, &ac, &probes);
    let (risc, _) = pair.assert_ac("vout");

    let passband = 20.0 * 2.2_f64.log10();
    let at = |hz: f64| {
        risc.iter()
            .min_by(|a, b| (a.hz / hz).ln().abs().total_cmp(&(b.hz / hz).ln().abs()))
            .copied()
            .unwrap()
    };
    let flat = at(100.0);
    assert!(
        (db(flat.magnitude) - passband).abs() <= 0.05,
        "passband {}",
        db(flat.magnitude)
    );
    assert!(
        (flat.phase_deg.rem_euclid(360.0) - 180.0).abs() <= 0.5,
        "inverting phase"
    );

    let f_cl = 3e6 / (1.0 + 22.0 / 10.0);
    let corner = risc
        .windows(2)
        .find(|w| db(w[1].magnitude) < passband - 3.0 && db(w[0].magnitude) >= passband - 3.0)
        .map(|w| w[1].hz)
        .expect("-3 dB crossing");
    assert!(
        (corner / f_cl - 1.0).abs() < 0.05,
        "-3 dB at {corner} Hz, expected ≈ {f_cl} Hz"
    );
    let slope = db(at(5e7).magnitude) - db(at(5e6).magnitude);
    assert!((-21.0..=-19.0).contains(&slope), "roll-off {slope} dB/dec");
}

// ---------------------------------------------------------------------------------------------
// TRAN (SK5)
// ---------------------------------------------------------------------------------------------

/// Compares two transient traces taken on different adaptive time grids under `SK5`. Each
/// `RIS-C` sample is compared with `ngspice` at the same instant, reconstructed as
/// `reference(t)` plus the linearly interpolated `ngspice` residual `y - reference`. The
/// residual is small and smooth, so interpolating it adds error far below `SK5`, whereas
/// interpolating the raw curve between `10 µs` samples adds up to `h²/8 · |v''|` (tens of µV
/// here) and would compare the grids rather than the solutions.
#[track_caller]
fn assert_tran_parity(
    name: &str,
    risc: &[Sample],
    ngspice: &[Sample],
    reference: impl Fn(f64) -> f64,
) {
    let residual: Vec<Sample> = ngspice
        .iter()
        .map(|s| Sample {
            t: s.t,
            y: s.y - reference(s.t),
        })
        .collect();
    let end = ngspice.last().unwrap().t.min(risc.last().unwrap().t);
    let mut compared = 0;
    for s in risc.iter().filter(|s| s.t <= end) {
        let other = reference(s.t) + interpolate(&residual, s.t);
        assert_gate(Gate::Sk5, s.y, other, &format!("TRAN {name} at {} s", s.t));
        compared += 1;
    }
    assert!(
        compared > 100,
        "TRAN {name}: only {compared} points compared"
    );
}

/// `STC-tran-01`: RC step response (`PULSE 0 5 1m 1u 1u 10m 20m`, `10k`, `100n`, `0..15 ms`).
/// Both engines follow `5(1 - e^{-(t-1ms)/1ms})` over `1..11 ms` and the matching decay after
/// `11 ms` within `SK5`, and agree with each other within `SK5`.
#[test]
fn stc_tran_01_rc_step_parity() {
    let Some(engines) = Engines::differential() else {
        return;
    };
    let mut fx = Fixture::new();
    let v1 = dc_source(&mut fx, "V1", "0", "vin", GROUND);
    fx.set_enum(v1, "waveform", "pulse");
    for (name, raw) in [
        ("v1", "0"),
        ("v2", "5"),
        ("delay", "1m"),
        ("rise", "1u"),
        ("fall", "1u"),
        ("width", "10m"),
        ("period", "20m"),
    ] {
        let unit = if matches!(name, "v1" | "v2") {
            "V"
        } else {
            "s"
        };
        fx.set_real(v1, name, raw, Some(unit));
    }
    resistor(&mut fx, "R1", "10k", "vin", "vout");
    fx.part("omnia:capacitor", "C1", Some("100n"), &["vout", GROUND]);
    let probes = [ProbeSpec::net_voltage("vout", "vout")];
    let tran = Analysis::Tran {
        step_s: 10e-6,
        stop_s: 15e-3,
        start_s: 0.0,
        max_step_s: Some(10e-6),
        uic: false,
    };
    let pair = engines.run(&fx, &tran, &probes);
    let (risc, ngspice) = pair.tran("vout");

    // Exact response of the RC to the trapezoidal pulse: superpose the four ramp responses
    // `r(t) = t - τ(1 - e^{-t/τ})` (`t >= 0`) of the 1 µs rise from 1 ms and fall from 11.001 ms.
    // Over 1..11 ms this is `5(1 - e^{-(t-1ms)/1ms})` with the ramp's sub-µs offset, and after
    // 11 ms the matching decay.
    let tau: f64 = 10e3 * 100e-9;
    let ramp = |t: f64| {
        if t <= 0.0 {
            0.0
        } else {
            t - tau * (1.0 - (-t / tau).exp())
        }
    };
    let (t_rise, t_fall, edge) = (1e-3, 11.001e-3, 1e-6);
    let analytic = |t: f64| {
        5.0 / edge * (ramp(t - t_rise) - ramp(t - t_rise - edge))
            - 5.0 / edge * (ramp(t - t_fall) - ramp(t - t_fall - edge))
    };
    for (engine, trace) in [("RIS-C", risc), ("ngspice", ngspice)] {
        assert!(
            trace.last().unwrap().t >= 15e-3 * (1.0 - 1e-9),
            "{engine} stop"
        );
        for s in trace {
            assert_expected(
                Gate::Sk5,
                s.y,
                analytic(s.t),
                &format!("{engine} at {} s", s.t),
            );
        }
    }
    assert_tran_parity("vout", risc, ngspice, analytic);
}

/// `STC-tran-02`: full-wave bridge rectifier (four signal diodes, `100 µF` filter, `1k` load)
/// driven by a floating `10 V`, `60 Hz` sine (`1 MΩ` reference to ground), `0..50 ms`. The
/// steady-state peak voltage and ripple of the last full cycle agree within `SK5`.
#[test]
fn stc_tran_02_bridge_rectifier_parity() {
    let Some(engines) = Engines::differential() else {
        return;
    };
    let mut fx = Fixture::new();
    let v1 = fx.part("omnia:vsource-ac", "V1", None, &["aca", "acb"]);
    fx.set_real(v1, "ampl", "10", Some("V"));
    fx.set_real(v1, "freq", "60", Some("Hz"));
    resistor(&mut fx, "RREF", "1M", "acb", GROUND);
    fx.part("omnia:diode-signal", "D1", None, &["aca", "vpos"]);
    fx.part("omnia:diode-signal", "D2", None, &["acb", "vpos"]);
    fx.part("omnia:diode-signal", "D3", None, &[GROUND, "aca"]);
    fx.part("omnia:diode-signal", "D4", None, &[GROUND, "acb"]);
    fx.part("omnia:capacitor", "C1", Some("100u"), &["vpos", GROUND]);
    resistor(&mut fx, "RL", "1k", "vpos", GROUND);
    let probes = [ProbeSpec::net_voltage("vout", "vpos")];
    let tran = Analysis::Tran {
        step_s: 5e-6,
        stop_s: 50e-3,
        start_s: 0.0,
        max_step_s: Some(5e-6),
        uic: false,
    };
    let pair = engines.run(&fx, &tran, &probes);
    let (risc, ngspice) = pair.tran("vout");

    // Last full cycle: 50 ms - 1/60 s .. 50 ms.
    let window = |trace: &[Sample]| {
        let from = 50e-3 - 1.0 / 60.0;
        let cycle: Vec<f64> = trace.iter().filter(|s| s.t >= from).map(|s| s.y).collect();
        let peak = cycle.iter().copied().fold(f64::MIN, f64::max);
        let trough = cycle.iter().copied().fold(f64::MAX, f64::min);
        (peak, peak - trough)
    };
    let (risc_peak, risc_ripple) = window(risc);
    let (ngspice_peak, ngspice_ripple) = window(ngspice);
    assert!(
        (7.5..9.5).contains(&risc_peak),
        "peak {risc_peak} V after two diode drops"
    );
    assert!((0.3..1.2).contains(&risc_ripple), "ripple {risc_ripple} V");
    assert_gate(Gate::Sk5, risc_peak, ngspice_peak, "STC-tran-02 peak");
    assert_gate(Gate::Sk5, risc_ripple, ngspice_ripple, "STC-tran-02 ripple");
}

// ---------------------------------------------------------------------------------------------
// Errors and Stop (STC-err-01)
// ---------------------------------------------------------------------------------------------

/// `STC-err-01` (singular): a zero-resistance voltage-source loop (`V1 = 5 V` from `vx` to
/// ground, `V2 = 10 V` from `vx` to `vb`, `V3 = 1 V` from `vb` to ground) has no consistent
/// solution. Document ERC blocks Run with `ERC004`; driven past that gate straight into the
/// solvers, both engines return a typed `SimError::SingularMatrix` that names the offending
/// nets and parts through the `SourceMap` (`SD13`).
#[test]
fn stc_err_01_singular_source_loop_on_both_engines() {
    let Some(engines) = Engines::with_options(SolverOptions::INTERACTIVE) else {
        return;
    };
    let mut fx = Fixture::new();
    let v1 = dc_source(&mut fx, "V1", "5", "vx", GROUND);
    let v2 = dc_source(&mut fx, "V2", "10", "vx", "vb");
    let v3 = dc_source(&mut fx, "V3", "1", "vb", GROUND);
    let erc = fx.erc();
    assert!(
        erc.iter().any(|d| d.code == ErcCode::Erc004) && blocks_run(&erc),
        "ERC004 must block the loop: {erc:?}"
    );
    let probes = [ProbeSpec::net_voltage("vx", "vx")];
    let lowered = fx.lower_unchecked(&Analysis::Op, &probes);
    let loop_parts = [v1, v2, v3];
    let mut failures = Vec::new();
    for (engine, result) in [
        ("RIS-C", engines.run_risc(&lowered, &Analysis::Op)),
        ("ngspice", engines.run_ngspice(&lowered, &Analysis::Op)),
    ] {
        match result {
            Err(SimError::SingularMatrix { nodes }) => {
                let named = nodes
                    .iter()
                    .any(|n| !n.nets.is_empty() && n.parts.iter().any(|p| loop_parts.contains(p)));
                if !named {
                    failures.push(format!(
                        "{engine}: SingularMatrix names no offending net/part: {nodes:?}"
                    ));
                }
            }
            other => failures.push(format!("{engine}: expected SingularMatrix, got {other:?}")),
        }
    }
    assert!(failures.is_empty(), "STC-err-01: {failures:#?}");
}

/// `STC-err-01` (non-convergent): a 1 A sink and diode-connected NPN with
/// -1 mS conductance at x pass document ERC, but neither engine converges in OP.
#[test]
fn stc_err_01_non_convergent_on_both_engines() {
    let Some(engines) = Engines::with_options(SolverOptions::INTERACTIVE) else {
        return;
    };
    let mut fx = Fixture::new();
    let i = fx.part("omnia:isource-dc", "I1", Some("1"), &["x", GROUND]);
    let q = fx.part("omnia:bjt-npn-gp", "Q1", None, &["x", "x", GROUND]);
    let g = fx.part("omnia:vccs", "G1", Some("1m"), &[GROUND, "x", "x", GROUND]);
    assert!(
        !blocks_run(&fx.erc()),
        "STC-err-01: ERC must permit this circuit"
    );
    let lowered = fx.lower(&Analysis::Op, &[ProbeSpec::net_voltage("x", "x")]);
    for engine in ["RIS-C", "ngspice"] {
        let started = Instant::now();
        let handle = if engine == "RIS-C" {
            engines.risc.start_with_source_map(
                Arc::clone(&lowered.ir),
                Arc::clone(&lowered.source_map),
                Analysis::Op,
                Vec::new(),
                Vec::new(),
            )
        } else {
            engines.ngspice.start_with_source_map(
                Arc::clone(&lowered.ir),
                Arc::clone(&lowered.source_map),
                Analysis::Op,
                Vec::new(),
                Vec::new(),
            )
        }
        .expect("start non-convergent OP");
        // A broken solver must not leave CI waiting forever. Cancel on expiry before
        // failing. Cleanup joins off-thread so a broken cancellation cannot hang CI.
        let deadline = started + Duration::from_secs(60);
        while !matches!(handle.state(), SimState::Completed | SimState::Failed(_)) {
            if Instant::now() >= deadline {
                handle.cancel();
                std::thread::spawn(move || drop(handle));
                panic!("{engine}: non-convergent OP exceeded 60 s; cancelled");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let error = handle.wait().expect_err("OP must fail to converge");
        eprintln!(
            "STC-err-01 {engine} after {:?}: {error:?}",
            started.elapsed()
        );
        let SimError::NoConvergence { nodes, .. } = error else {
            panic!("{engine}: expected typed NoConvergence, got {error:?}");
        };
        assert!(
            nodes
                .iter()
                .any(|n| !n.nets.is_empty() && n.parts.contains(&q)),
            "{engine}: no offending net/part: {nodes:?}"
        );
        // ngspice names the whole node. RIS-C names the node voltage it could not settle,
        // which may be internal to Q1, and then names only that device.
        if engine == "ngspice" {
            for part in [i, q, g] {
                assert!(
                    nodes.iter().any(|n| n.parts.contains(&part)),
                    "missing {part:?}: {nodes:?}"
                );
            }
        }
    }
}

/// `STC-err-01` (Stop) / `SINV5`: a long transient is stopped mid-run on each engine; the run
/// ends `Cancelled` within `100 ms` and the `ngspice` worker process is gone (`SK11`). `SB4`'s
/// timed gate on the reference machine belongs to S2.3.
#[test]
fn stc_err_01_mid_run_stop_on_both_engines() {
    let Some(engines) = Engines::with_options(SolverOptions::INTERACTIVE) else {
        return;
    };
    let mut fx = Fixture::new();
    let v1 = dc_source(&mut fx, "V1", "0", "n0", GROUND);
    fx.set_enum(v1, "waveform", "pulse");
    fx.set_real(v1, "v2", "5", Some("V"));
    fx.set_real(v1, "width", "50u", Some("s"));
    fx.set_real(v1, "period", "100u", Some("s"));
    for stage in 1..=16 {
        let (prev, node) = (format!("n{}", stage - 1), format!("n{stage}"));
        resistor(&mut fx, &format!("R{stage}"), "1k", &prev, &node);
        fx.part(
            "omnia:capacitor",
            &format!("C{stage}"),
            Some("10n"),
            &[&node, GROUND],
        );
        fx.part(
            "omnia:diode-signal",
            &format!("D{stage}"),
            None,
            &[&node, GROUND],
        );
    }
    let probes = [ProbeSpec::net_voltage("vout", "n16")];
    let tran = Analysis::Tran {
        step_s: 1e-6,
        stop_s: 5.0,
        start_s: 0.0,
        max_step_s: Some(1e-6),
        uic: false,
    };
    let lowered = fx.lower(&tran, &probes);

    // RIS-C: in-process run.
    let handle = engines
        .risc
        .start(
            Arc::clone(&lowered.ir),
            tran.clone(),
            Vec::new(),
            Vec::new(),
        )
        .unwrap();
    wait_running(&*handle, "RIS-C");
    let t0 = Instant::now();
    handle.cancel();
    assert_eq!(handle.wait().unwrap_err(), SimError::Cancelled);
    let elapsed = t0.elapsed();
    assert!(
        elapsed < Duration::from_millis(100),
        "RIS-C stop took {elapsed:?}"
    );

    // ngspice: worker process, killed and reaped on Stop.
    let (handle, pid) = engines
        .ngspice
        .start_with_pid(
            Arc::clone(&lowered.ir),
            Some(Arc::clone(&lowered.source_map)),
            tran,
            Vec::new(),
            Vec::new(),
        )
        .unwrap();
    wait_running(&*handle, "ngspice");
    let t0 = Instant::now();
    handle.cancel();
    assert_eq!(handle.wait().unwrap_err(), SimError::Cancelled);
    let elapsed = t0.elapsed();
    assert!(
        elapsed < Duration::from_millis(100),
        "ngspice stop took {elapsed:?}"
    );
    assert!(
        !pid_is_alive(pid).expect("query worker pid"),
        "SINV5: worker {pid} still alive after Stop"
    );
}

fn wait_running(handle: &dyn omnia_sim::SimRunHandle, engine: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !matches!(handle.state(), SimState::Running { .. }) {
        assert!(Instant::now() < deadline, "{engine}: run never started");
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(Duration::from_millis(20));
    assert!(
        matches!(handle.state(), SimState::Running { .. }),
        "{engine}: expected a running transient, got {:?}",
        handle.state()
    );
}

/// Every probe name in the suite resolves on both engines: a probe absent from the result is a
/// `MissingSignal` error, never a silent zero (`SINV7`), so the parity checks above cannot pass
/// by comparing two missing traces.
#[test]
fn sinv7_parity_never_compares_missing_signals() {
    let Some(engines) = Engines::differential() else {
        return;
    };
    let mut fx = Fixture::new();
    dc_source(&mut fx, "V1", "1", "vin", GROUND);
    resistor(&mut fx, "R1", "1k", "vin", GROUND);
    let pair = engines.run(&fx, &Analysis::Op, &[ProbeSpec::net_voltage("vin", "vin")]);
    for result in [&pair.risc, &pair.ngspice] {
        assert!(matches!(
            result.trace("absent"),
            Err(SimError::MissingSignal { .. })
        ));
        assert_eq!(real_trace(result, "vin")[0].y, 1.0);
    }
}

/// `S5.1` / `SD10` / `SINV8`: dual-engine parity for `XMM1` zero-volt ammeter (`+5 mA` / `-5 mA`)
/// and de-energized ohmmeter (`20 kΩ` standalone, `10 kΩ` network, `OL Ω` open) on both `RIS-C`
/// and `ngspice`.
#[test]
fn s5_1_xmm_ammeter_and_ohmmeter_dual_engine_parity() {
    use omnia_doc::{Command, FiniteF64, ParamValue};
    use omnia_sim::{
        CircuitIr, LowerOptions, MultimeterFunction, SimEngine, ohmmeter_resistance_from_voltage,
    };

    let Some(engines) = Engines::differential() else {
        return;
    };

    let run_both =
        |fx: &Fixture, analysis: &Analysis, probes: &[ProbeSpec], opts: &LowerOptions| {
            let symbols = omnia_symbols::SymbolLibrary::builtin();
            let circuit = omnia_circuit::Circuit::build(&fx.doc, &symbols);
            let bindings = circuit.bindings(&fx.doc).expect("fresh bindings");
            let (ir, map) =
                CircuitIr::lower_with_options(&fx.doc, &bindings, analysis, probes, opts)
                    .expect("lower_with_options");
            let ir = Arc::new(ir);
            let risc = engines
                .risc
                .start_with_source_map(
                    Arc::clone(&ir),
                    Arc::new(map),
                    analysis.clone(),
                    Vec::new(),
                    Vec::new(),
                )
                .expect("start RIS-C")
                .wait()
                .expect("RIS-C wait");
            let ngspice = engines
                .ngspice
                .start(Arc::clone(&ir), analysis.clone(), Vec::new(), Vec::new())
                .expect("start ngspice")
                .wait()
                .expect("ngspice wait");
            (risc, ngspice)
        };

    // 1. Ammeter forward (+5 mA) and reversed (-5 mA).
    for (reverse, expected) in [(false, 5e-3_f64), (true, -5e-3_f64)] {
        let mut fx = Fixture::new();
        dc_source(&mut fx, "V1", "5", "vin", GROUND);
        let xmm_nets = if reverse {
            ["load", "vin"]
        } else {
            ["vin", "load"]
        };
        let xmm = fx.part("omnia:multimeter", "XMM1", None, &xmm_nets);
        resistor(&mut fx, "R1", "1k", "load", GROUND);

        let mut opts = LowerOptions::default();
        opts.multimeter_functions
            .insert(xmm, MultimeterFunction::Current);
        let probes = [ProbeSpec::branch_current("i_xmm", xmm)];
        let (risc, ng) = run_both(&fx, &Analysis::Op, &probes, &opts);
        let i_r = real_trace(&risc, "i_xmm")[0].y;
        let i_n = real_trace(&ng, "i_xmm")[0].y;
        assert!(
            (i_r - expected).abs() < 1e-9,
            "RIS-C ammeter expected {expected}, got {i_r}"
        );
        assert!(
            (i_n - expected).abs() < 1e-9,
            "ngspice ammeter expected {expected}, got {i_n}"
        );
        assert!(
            (i_r - i_n).abs() <= 1e-7 * expected.abs() + 1e-12,
            "SK4 parity mismatch: RIS-C={i_r} ngspice={i_n}"
        );
    }

    // 2. Ohmmeter: de-energized divider (R2 || (R1 + R3) = 10 kΩ) + open capacitor (OL).
    {
        let mut fx = Fixture::new();
        let v1 = dc_source(&mut fx, "V1", "0", "vin", GROUND);
        fx.doc
            .apply(Command::SetParam {
                part: v1,
                name: "dc".into(),
                value: Some(ParamValue::Real {
                    raw: "0".into(),
                    value: FiniteF64::new(0.0).unwrap(),
                }),
            })
            .unwrap();
        resistor(&mut fx, "R1", "10k", "vin", "a");
        resistor(&mut fx, "R2", "20k", "a", "b");
        resistor(&mut fx, "R3", "10k", "b", GROUND);
        let xmm = fx.part("omnia:multimeter", "XMM1", None, &["a", "b"]);

        let mut opts = LowerOptions::default();
        opts.multimeter_functions
            .insert(xmm, MultimeterFunction::Resistance);
        let probes = [ProbeSpec::diff_voltage("v_xmm", "a", "b")];
        let (risc, ng) = run_both(&fx, &Analysis::Op, &probes, &opts);
        let r_r = ohmmeter_resistance_from_voltage(real_trace(&risc, "v_xmm")[0].y).unwrap();
        let r_n = ohmmeter_resistance_from_voltage(real_trace(&ng, "v_xmm")[0].y).unwrap();
        assert!(
            (r_r - 10_000.0).abs() < 1e-2,
            "RIS-C ohmmeter expected 10k, got {r_r}"
        );
        assert!(
            (r_n - 10_000.0).abs() < 1e-2,
            "ngspice ohmmeter expected 10k, got {r_n}"
        );
        assert!(
            (r_r - r_n).abs() <= 1e-7 * 10_000.0 + 1e-6,
            "SK4 ohmmeter parity mismatch: RIS-C={r_r} ngspice={r_n}"
        );
    }
}

/// `S5.2` / `SD10` / `SINV8` / Item 9: dual-engine parity for `ProbeTarget::PinCurrent`,
/// `ProbeTarget::DiffNetIdVoltage`, and `measure_probe_trace` across `OP`, `DC`, `TRAN`, and `AC`.
#[test]
fn s5_2_pin_current_diff_net_id_and_metrics_dual_engine_parity() {
    use omnia_sim::{measure, run_erc, validate_probes};

    let Some(engines) = Engines::differential() else {
        return;
    };

    // 1. Item 9 series loop: V1 = 6 V driving R1 = 390 Ω, R2 = 560 Ω, R3 = 1.2 kΩ in series.
    //    Expected loop current: 6 / 2150 = 2.790697674... mA (2.79 mA rounded, -2.79 mA reversed).
    {
        let mut fx = Fixture::new();
        let v1 = dc_source(&mut fx, "V1", "6", "n_top", GROUND);
        let r1 = resistor(&mut fx, "R1", "390", "n_top", "n_1");
        let r2 = resistor(&mut fx, "R2", "560", "n_1", "n_2");
        let r3 = resistor(&mut fx, "R3", "1.2k", "n_2", GROUND);

        let symbols = omnia_symbols::SymbolLibrary::builtin();
        let circuit = omnia_circuit::Circuit::build(&fx.doc, &symbols);
        let bindings = circuit.bindings(&fx.doc).expect("fresh bindings");
        let net_1 = bindings.net_of_pin(r1, 1).unwrap().net;
        let net_2 = bindings.net_of_pin(r2, 1).unwrap().net;
        let net_top = bindings.net_of_pin(v1, 0).unwrap().net;

        let probes = [
            ProbeSpec::pin_current("i_r1_fwd", r1, 0, false),
            ProbeSpec::pin_current("i_r1_rev", r1, 0, true),
            ProbeSpec::pin_current("i_r2_out", r2, 1, false),
            ProbeSpec::pin_current("i_v1_p0", v1, 0, false),
            ProbeSpec::pin_current("i_v1_p1", v1, 1, false),
            ProbeSpec::pin_current("i_r3_p0", r3, 0, false),
            ProbeSpec::diff_net_id_voltage("v_r2_diff", Some(net_1), Some(net_2)),
            ProbeSpec::diff_net_id_voltage("v_top_gnd", Some(net_top), None),
        ];

        assert!(run_erc(&fx.doc, &bindings).unwrap().is_empty());
        assert!(
            validate_probes(&fx.doc, &bindings, &probes)
                .unwrap()
                .is_empty()
        );

        let i_loop = 6.0 / (390.0 + 560.0 + 1200.0);
        let v_r2 = i_loop * 560.0;

        let op = engines.run(&fx, &Analysis::Op, &probes);
        let expected_op = [
            ("i_r1_fwd", i_loop),
            ("i_r1_rev", -i_loop),
            ("i_r2_out", -i_loop),
            ("i_v1_p0", -i_loop),
            ("i_v1_p1", i_loop),
            ("i_r3_p0", i_loop),
            ("v_r2_diff", v_r2),
            ("v_top_gnd", 6.0),
        ];
        for (name, exp) in expected_op {
            let (r, n) = op.assert_op(Gate::Sk4, name);
            assert_expected(Gate::Sk4, r, exp, &format!("RIS-C OP {name}"));
            assert_expected(Gate::Sk4, n, exp, &format!("ngspice OP {name}"));
        }

        // Verify Item 9 rounded readout (2.79 mA / -2.79 mA) and steady-DC metrics on TRAN.
        let tran = Analysis::Tran {
            step_s: 100e-6,
            stop_s: 2e-3,
            start_s: 0.0,
            max_step_s: Some(100e-6),
            uic: false,
        };
        let tr = engines.run(&fx, &tran, &probes);
        for engine_res in [&tr.risc, &tr.ngspice] {
            let m_fwd = measure::measure_probe_trace(engine_res.trace("i_r1_fwd").unwrap(), false);
            let m_rev = measure::measure_probe_trace(engine_res.trace("i_r1_rev").unwrap(), false);
            let ma_fwd = (m_fwd.reading.unwrap() * 1e3 * 100.0).round() / 100.0;
            let ma_rev = (m_rev.reading.unwrap() * 1e3 * 100.0).round() / 100.0;
            assert_eq!(ma_fwd, 2.79);
            assert_eq!(ma_rev, -2.79);
            assert!(m_fwd.peak_to_peak.unwrap() < 1e-12);
            assert!(m_fwd.ac_rms.unwrap() < 1e-12);
            assert_eq!(m_fwd.freq_hz, None);
            assert!(m_rev.peak_to_peak.unwrap() < 1e-12);
            assert!(m_rev.ac_rms.unwrap() < 1e-12);
            assert_eq!(m_rev.freq_hz, None);
        }

        // Verify DC sweep works even when V1 itself has PinCurrent probes on its pins.
        let dc = engines.run(&fx, &dc_sweep(v1, 0.0, 6.0, 1.5), &probes);
        let (r_dc, _) = dc.assert_dc(Gate::Sk4, "i_r1_fwd");
        assert_eq!(r_dc.len(), 5);
        assert_expected(Gate::Sk4, r_dc[4].y, i_loop, "DC 6 V i_r1_fwd");
    }

    // 2. AC sine with DC offset (3 V + 2 V * sin(2π * 1 kHz * t)) across TRAN and AC parity.
    {
        let mut fx = Fixture::new();
        let v1 = fx.part("omnia:vsource-ac", "V1", None, &["vin", GROUND]);
        fx.set_real(v1, "dc", "3", Some("V"));
        fx.set_real(v1, "offset", "3", Some("V"));
        fx.set_real(v1, "ampl", "2", Some("V"));
        fx.set_real(v1, "freq", "1k", Some("Hz"));
        fx.set_real(v1, "ac_mag", "2", Some("V"));
        let r1 = resistor(&mut fx, "R1", "1k", "vin", "vout");
        let r2 = resistor(&mut fx, "R2", "1k", "vout", GROUND);

        let symbols = omnia_symbols::SymbolLibrary::builtin();
        let circuit = omnia_circuit::Circuit::build(&fx.doc, &symbols);
        let bindings = circuit.bindings(&fx.doc).expect("fresh bindings");
        let net_in = bindings.net_of_pin(v1, 0).unwrap().net;
        let net_out = bindings.net_of_pin(r2, 0).unwrap().net;

        let probes = [
            ProbeSpec::diff_net_id_voltage("v_in", Some(net_in), None),
            ProbeSpec::diff_net_id_voltage("v_diff_r1", Some(net_in), Some(net_out)),
            ProbeSpec::pin_current("i_r1_fwd", r1, 0, false),
            ProbeSpec::pin_current("i_r1_rev", r1, 0, true),
        ];

        let tran = Analysis::Tran {
            step_s: 2e-6,
            stop_s: 5e-3,
            start_s: 0.0,
            max_step_s: Some(2e-6),
            uic: false,
        };
        let tr = engines.run(&fx, &tran, &probes);
        for name in ["v_in", "v_diff_r1", "i_r1_fwd", "i_r1_rev"] {
            let (r, n) = tr.tran(name);
            let mr = measure::measure_probe_samples(omnia_sim::TraceKind::Transient, r, false);
            let mn = measure::measure_probe_samples(omnia_sim::TraceKind::Transient, n, false);
            assert_gate(
                Gate::Sk5,
                mr.dc_component.unwrap(),
                mn.dc_component.unwrap(),
                &format!("TRAN dc {name}"),
            );
            assert_gate(
                Gate::Sk5,
                mr.ac_rms.unwrap(),
                mn.ac_rms.unwrap(),
                &format!("TRAN ac_rms {name}"),
            );
        }
        let mr_vin = measure::measure_probe_trace(tr.risc.trace("v_in").unwrap(), false);
        assert!((mr_vin.dc_component.unwrap() - 3.0).abs() < 1e-3);
        assert!((mr_vin.peak_to_peak.unwrap() - 4.0).abs() < 1e-3);
        assert!((mr_vin.ac_rms.unwrap() - std::f64::consts::SQRT_2).abs() < 1e-3);
        assert!((mr_vin.freq_hz.unwrap() - 1000.0).abs() < 5.0);

        let mr_ifwd = measure::measure_probe_trace(tr.risc.trace("i_r1_fwd").unwrap(), false);
        let mr_irev = measure::measure_probe_trace(tr.risc.trace("i_r1_rev").unwrap(), false);
        assert!((mr_ifwd.dc_component.unwrap() - 1.5e-3).abs() < 1e-5);
        assert!((mr_irev.dc_component.unwrap() + 1.5e-3).abs() < 1e-5);
        assert!((mr_ifwd.ac_rms.unwrap() - 1e-3 / std::f64::consts::SQRT_2).abs() < 1e-5);
        assert_gate(
            Gate::Sk4,
            mr_ifwd.ac_rms.unwrap(),
            mr_irev.ac_rms.unwrap(),
            "rev ac_rms",
        );

        let ac = Analysis::Ac {
            sweep: AcSweep::Dec,
            points: 5,
            f_start_hz: 100.0,
            f_stop_hz: 10_000.0,
        };
        let ac_pair = engines.run(&fx, &ac, &probes);
        let (ac_fwd_r, _) = ac_pair.assert_ac("i_r1_fwd");
        let (ac_rev_r, _) = ac_pair.assert_ac("i_r1_rev");
        ac_pair.assert_ac("v_diff_r1");
        assert!((ac_fwd_r[0].magnitude - 1e-3).abs() < 1e-6);
        assert!((ac_rev_r[0].magnitude - 1e-3).abs() < 1e-6);
        assert!(((ac_fwd_r[0].phase_deg - ac_rev_r[0].phase_deg).abs() - 180.0).abs() < 1e-6);
    }

    // 3. Multi-pin BJT PinCurrent parity (collector, base, emitter KCL: I_C + I_B + I_E = 0).
    {
        let mut fx = Fixture::new();
        dc_source(&mut fx, "V1", "12", "vcc", GROUND);
        resistor(&mut fx, "R1", "47k", "vcc", "vb");
        resistor(&mut fx, "R2", "10k", "vb", GROUND);
        resistor(&mut fx, "RC", "2.2k", "vcc", "vc");
        let q1 = fx.part("omnia:bjt-npn-gp", "Q1", None, &["vc", "vb", "ve"]);
        resistor(&mut fx, "RE", "470", "ve", GROUND);
        let probes = [
            ProbeSpec::pin_current("ic", q1, 0, false),
            ProbeSpec::pin_current("ib", q1, 1, false),
            ProbeSpec::pin_current("ie", q1, 2, false),
        ];
        let op = engines.run(&fx, &Analysis::Op, &probes);
        let (ic_r, ic_n) = op.assert_op(Gate::Sk5, "ic");
        let (ib_r, ib_n) = op.assert_op(Gate::Sk5, "ib");
        let (ie_r, ie_n) = op.assert_op(Gate::Sk5, "ie");
        assert!(ic_r > 1e-3 && ib_r > 1e-6 && ie_r < -1e-3);
        assert!(
            (ic_r + ib_r + ie_r).abs() < 1e-9,
            "RIS-C KCL mismatch: ic={ic_r}, ib={ib_r}, ie={ie_r}, sum={}",
            ic_r + ib_r + ie_r
        );
        assert!(
            (ic_n + ib_n + ie_n).abs() < 1e-9,
            "ngspice KCL mismatch: ic={ic_n}, ib={ib_n}, ie={ie_n}, sum={}",
            ic_n + ib_n + ie_n
        );
    }
}
