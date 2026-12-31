//! Integration tests for `omnia-sim-ngspice` + `omnia-ngspice-worker` (`S1.6`, `SD1`, `SD2`,
//! `SD5`, `SD12`, `SD13`, `SK4`, `SK5`, `SK11`, `SINV1`, `SINV5`, `SINV7`, `STC-lin-01`,
//! `STC-ac-01`, `STC-tran-01`).

use std::f64::consts::PI;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use omnia_circuit::Circuit;
use omnia_doc::{
    Command, Doc, ItemId, Label, Orient, PIN_LATTICE_NM, ParamValue, PartId, Pt, Wire, parse_value,
};
use omnia_parts::Catalog;
use omnia_sim::{
    AcSweep, Analysis, CircuitIr, ProbeSpec, Sample, SampleRing, SimEngine, SimError, SimState,
    SolverOptions, Trace, run_erc,
};
use omnia_sim_ngspice::protocol::{
    Request, Response, WorkerErrorKind, read_response, write_request,
};
use omnia_sim_ngspice::{NgspiceConfig, NgspiceEngine, pid_is_alive};
use omnia_symbols::SymbolLibrary;

#[path = "../../omnia-sim/tests/support/catalog_behaviour.rs"]
mod catalog_behaviour;

const G: i32 = PIN_LATTICE_NM;

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
}

fn ensure_worker_bin() -> PathBuf {
    static WORKER: OnceLock<PathBuf> = OnceLock::new();
    WORKER
        .get_or_init(|| {
            if let Some(p) = std::env::var_os("OMNIA_NGSPICE_WORKER") {
                let pb = PathBuf::from(p);
                assert!(
                    pb.is_file(),
                    "OMNIA_NGSPICE_WORKER={} does not exist",
                    pb.display()
                );
                return pb;
            }
            let bin_name = if cfg!(windows) {
                "omnia-ngspice-worker.exe"
            } else {
                "omnia-ngspice-worker"
            };
            let exe = std::env::current_exe().expect("current_exe");
            let target_profile_dir = exe.parent().unwrap().parent().unwrap();
            let candidate = target_profile_dir.join(bin_name);
            if !candidate.is_file() {
                let status = ProcessCommand::new(env!("CARGO"))
                    .current_dir(workspace_root())
                    .args(["build", "--locked", "--bin", "omnia-ngspice-worker"])
                    .status()
                    .expect("build omnia-ngspice-worker");
                assert!(
                    status.success(),
                    "cargo build --bin omnia-ngspice-worker failed"
                );
            }
            assert!(
                candidate.is_file(),
                "expected built worker at {}",
                candidate.display()
            );
            candidate
        })
        .clone()
}

fn require_ngspice_lib() -> Option<PathBuf> {
    for var in ["OMNIA_NGSPICE_LIB", "NGSPICE_LIB"] {
        if let Some(val) = std::env::var_os(var) {
            let pb = PathBuf::from(val);
            assert!(
                pb.is_file(),
                "{var}={} does not point to an existing library file",
                pb.display()
            );
            return Some(pb);
        }
    }
    let worker = ensure_worker_bin();
    let probe_engine = NgspiceEngine::with_config(NgspiceConfig {
        worker_bin: Some(worker),
        ..NgspiceConfig::default()
    })
    .unwrap();
    if let Ok((_, lib)) = probe_engine.resolve_paths() {
        return Some(lib);
    }
    if std::env::var_os("CI").is_some() || std::env::var_os("OMNIA_NGSPICE_REQUIRED").is_some() {
        panic!(
            "CI/required mode set but OMNIA_NGSPICE_LIB is unset and no bundled libngspice was found"
        );
    }
    eprintln!(
        "skipping live libngspice test: set OMNIA_NGSPICE_LIB (run scripts/build-ngspice.sh or .ps1)"
    );
    None
}

fn live_engine(options: SolverOptions) -> Option<NgspiceEngine> {
    let lib = require_ngspice_lib()?;
    let worker = ensure_worker_bin();
    Some(
        NgspiceEngine::with_config(NgspiceConfig {
            worker_bin: Some(worker),
            lib_path: Some(lib),
            options,
            batch_size: 128,
        })
        .expect("valid NgspiceConfig"),
    )
}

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

/// `SINV1`: both `omnia-sim-ngspice` and `omnia-ngspice-worker` have zero GPUI / `omnia-app` /
/// `omnia-agent` / async-runtime dependencies across all edges.
#[test]
fn sinv1_zero_gpui_dependency() {
    for package in ["omnia-sim-ngspice", "omnia-ngspice-worker"] {
        let output = ProcessCommand::new(env!("CARGO"))
            .current_dir(workspace_root())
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
                package,
            ])
            .output()
            .expect("run cargo tree");
        assert!(
            output.status.success(),
            "cargo tree failed for {package}: {}",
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
                "SINV1 violation: {package} depends on {line}"
            );
        }
    }
}

/// `STC-lin-01`: Resistive divider + Wheatstone bridge (`10 V`, `1k`/`2k`/`3k`/`4k`) on `OP` and
/// single-source `DC` sweep matching closed-form nodal voltages, differential voltage, and branch
/// current to `SK4` (`1e-7`).
#[test]
fn stc_lin_01_op_and_dc_wheatstone_divider() {
    let Some(engine) = live_engine(SolverOptions::DIFFERENTIAL) else {
        return;
    };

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

    // Supply bus at y = -8*G.
    wire_to_ground_pin(&mut doc, v1, 1, gnd);
    label_pin(&mut doc, v1, 0, "vin");
    for r in [r_div_top, r_l1, r_r1] {
        wire_via_y_pins(&mut doc, v1, 0, r, 0, -8);
    }

    // Midpoints + ground bus.
    for (top, bot, label) in [
        (r_div_top, r_div_bot, "vdiv"),
        (r_l1, r_l2, "vleft"),
        (r_r1, r_r2, "vright"),
    ] {
        wire_via_y_pins(&mut doc, top, 1, bot, 0, 6);
        label_pin(&mut doc, top, 1, label);
        wire_to_ground_pin(&mut doc, bot, 1, gnd);
    }

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let probes = vec![
        ProbeSpec::net_voltage("vin", "vin"),
        ProbeSpec::net_voltage("vdiv", "vdiv"),
        ProbeSpec::net_voltage("vleft", "vleft"),
        ProbeSpec::net_voltage("vright", "vright"),
        ProbeSpec::diff_voltage("vbridge", "vleft", "vright"),
        ProbeSpec::branch_current("i_v1", v1),
    ];

    // 1. Operating point (`OP`) through the `SimEngine::start` trait method.
    assert_eq!(engine.kind(), omnia_sim::EngineKind::Ngspice);
    let (ir_op, _sm_op) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &probes).unwrap();
    let res_op = engine
        .start(Arc::new(ir_op), Analysis::Op, vec![], vec![])
        .unwrap()
        .wait()
        .unwrap();

    let op_val = |name: &str| match res_op.trace(name).unwrap() {
        Trace::Real(_, pts) => {
            assert_eq!(pts.len(), 1);
            pts[0].y
        }
        other => panic!("expected real trace for {name}, got {other:?}"),
    };

    assert_sk4_close(op_val("vin"), 10.0, "OP vin");
    assert_sk4_close(op_val("vdiv"), 10.0 * 2.0 / 3.0, "OP vdiv");
    assert_sk4_close(op_val("vleft"), 10.0 * 2.0 / 3.0, "OP vleft");
    assert_sk4_close(op_val("vright"), 10.0 * 4.0 / 7.0, "OP vright");
    assert_sk4_close(
        op_val("vbridge"),
        10.0 * (2.0 / 3.0 - 4.0 / 7.0),
        "OP vbridge",
    );
    // Total load conductance: 1/3k + 1/3k + 1/7k = 17/21000 S; SPICE passive sign convention
    // gives negative current leaving the positive terminal of V1.
    let expected_i = -10.0 * (1.0 / 3000.0 + 1.0 / 3000.0 + 1.0 / 7000.0);
    assert_sk4_close(op_val("i_v1"), expected_i, "OP i_v1");

    // 2. Single-source DC sweep (`0 V..10 V` step `2 V`).
    let dc_analysis = Analysis::Dc {
        source: v1,
        start: 0.0,
        stop: 10.0,
        step: 2.0,
    };
    let (ir_dc, sm_dc) = CircuitIr::lower(&doc, &bindings, &dc_analysis, &probes).unwrap();
    let res_dc = engine
        .start_with_source_map(
            Arc::new(ir_dc),
            Arc::new(sm_dc),
            dc_analysis,
            vec![],
            vec![],
        )
        .unwrap()
        .wait()
        .unwrap();

    let Trace::Real(_, vdiv_pts) = res_dc.trace("vdiv").unwrap() else {
        panic!("expected DC real trace");
    };
    assert_eq!(vdiv_pts.len(), 6);
    for (i, sample) in vdiv_pts.iter().enumerate() {
        let vin = (i as f64) * 2.0;
        assert_sk4_close(sample.t, vin, "DC axis");
        assert_sk4_close(sample.y, vin * 2.0 / 3.0, "DC vdiv");
    }
}

/// `STC-ac-01`: First-order RC low-pass (`10 kΩ`, `10 nF`, `f_c ≈ 1591.55 Hz`) and RLC bandpass
/// on `AC` (`dec 50 10 1Meg`), checking `-3.01 dB` / `-45°` within `0.05 dB` and `0.5°`.
#[test]
fn stc_ac_01_rc_lowpass() {
    let Some(engine) = live_engine(SolverOptions::DIFFERENTIAL) else {
        return;
    };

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
        None,
    );
    set_real_param(&mut doc, vin, "ac_mag", "1", Some("V"));
    set_real_param(&mut doc, vin, "ac_phase", "0", Some("deg"));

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
    label_pin(&mut doc, r1, 1, "vout");

    let ac = Analysis::Ac {
        sweep: AcSweep::Dec,
        points: 50,
        f_start_hz: 10.0,
        f_stop_hz: 1e6,
    };
    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let probes = vec![ProbeSpec::net_voltage("vout", "vout")];
    let (ir, sm) = CircuitIr::lower(&doc, &bindings, &ac, &probes).unwrap();

    let res = engine
        .start_with_source_map(Arc::new(ir), Arc::new(sm), ac, vec![], vec![])
        .unwrap()
        .wait()
        .unwrap();

    let Trace::Ac(pts) = res.trace("vout").unwrap() else {
        panic!("expected AC trace");
    };
    assert!(
        pts.len() >= 250,
        "expected >= 250 AC points, got {}",
        pts.len()
    );

    let fc = 1.0 / (2.0 * PI * 10e3 * 10e-9);
    let nearest = pts
        .iter()
        .min_by(|a, b| (a.hz - fc).abs().total_cmp(&(b.hz - fc).abs()))
        .unwrap();
    let expected_h_mag = 1.0 / (1.0 + (nearest.hz / fc).powi(2)).sqrt();
    let expected_db = 20.0 * expected_h_mag.log10();
    let actual_db = 20.0 * nearest.magnitude.log10();
    let expected_phase = -(nearest.hz / fc).atan().to_degrees();

    assert!(
        (actual_db - expected_db).abs() <= 0.05,
        "AC mag mismatch at {} Hz: actual={actual_db} dB, expected={expected_db} dB",
        nearest.hz
    );
    assert!(
        (nearest.phase_deg - expected_phase).abs() <= 0.5,
        "AC phase mismatch at {} Hz: actual={} deg, expected={expected_phase} deg",
        nearest.hz,
        nearest.phase_deg
    );

    // 2. Series RLC bandpass: V1 -> L1 (10 mH) -> C1 (100 nF) -> R1 (100 ohm) -> GND.
    // Resonance f_0 = 1 / (2*pi*sqrt(10m * 100n)) ≈ 5032.921 Hz -> 0 dB, 0 deg across R1.
    let mut bp_doc = Doc::new();
    let bp_v = place_builtin(
        &mut bp_doc,
        &catalog,
        "omnia:vsource-ac",
        pt(0, 0),
        Orient::IDENTITY,
        "V1",
        Some("0"),
    );
    set_real_param(&mut bp_doc, bp_v, "ac_mag", "1", Some("V"));
    let bp_l = place_builtin(
        &mut bp_doc,
        &catalog,
        "omnia:inductor",
        pt(16, 0),
        Orient::IDENTITY,
        "L1",
        Some("10m"),
    );
    let bp_c = place_builtin(
        &mut bp_doc,
        &catalog,
        "omnia:capacitor",
        pt(32, 0),
        Orient::IDENTITY,
        "C1",
        Some("100n"),
    );
    let bp_r = place_builtin(
        &mut bp_doc,
        &catalog,
        "omnia:resistor",
        pt(48, 0),
        Orient::IDENTITY,
        "R1",
        Some("100"),
    );
    let bp_gnd = place_builtin(
        &mut bp_doc,
        &catalog,
        "omnia:ground",
        pt(0, 36),
        Orient::IDENTITY,
        "",
        None,
    );
    wire_to_ground_pin(&mut bp_doc, bp_v, 1, bp_gnd);
    wire_via_y_pins(&mut bp_doc, bp_v, 0, bp_l, 0, -8);
    wire_chain(&mut bp_doc, bp_l, 1, bp_c, 0);
    wire_chain(&mut bp_doc, bp_c, 1, bp_r, 0);
    wire_to_ground_pin(&mut bp_doc, bp_r, 1, bp_gnd);
    label_pin(&mut bp_doc, bp_c, 1, "vr");

    let f0 = 1.0 / (2.0 * PI * (10e-3_f64 * 100e-9_f64).sqrt());
    let ac_f0 = Analysis::Ac {
        sweep: AcSweep::Lin,
        points: 1,
        f_start_hz: f0,
        f_stop_hz: f0,
    };
    let bp_circuit = Circuit::build(&bp_doc, &symbols);
    let bp_bindings = bp_circuit.bindings(&bp_doc).unwrap();
    let bp_probes = vec![ProbeSpec::net_voltage("vr", "vr")];
    let (bp_ir, bp_sm) = CircuitIr::lower(&bp_doc, &bp_bindings, &ac_f0, &bp_probes).unwrap();
    let bp_res = engine
        .start_with_source_map(Arc::new(bp_ir), Arc::new(bp_sm), ac_f0, vec![], vec![])
        .unwrap()
        .wait()
        .unwrap();
    let Trace::Ac(bp_pts) = bp_res.trace("vr").unwrap() else {
        panic!("expected AC trace for RLC bandpass");
    };
    assert_eq!(bp_pts.len(), 1);
    let bp_db = 20.0 * bp_pts[0].magnitude.log10();
    assert!(bp_db.abs() <= 0.05, "RLC resonance gain {bp_db} dB != 0 dB");
    assert!(
        bp_pts[0].phase_deg.abs() <= 0.5,
        "RLC resonance phase {} deg != 0 deg",
        bp_pts[0].phase_deg
    );
}

/// `STC-tran-01`: RC step response (`PULSE 0 5 1m 1u 1u 10m 20m`, `10 kΩ`, `100 nF`, `TRAN 0..15 ms`)
/// verifying live `SampleRing` streaming and analytical charging/discharging curve within `SK5`.
#[test]
fn stc_tran_01_rc_step_response_and_live_ring_stream() {
    let Some(engine) = live_engine(SolverOptions::DIFFERENTIAL) else {
        return;
    };

    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();

    let vin = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-dc",
        pt(0, 0),
        Orient::IDENTITY,
        "V1",
        Some("0"),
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
    label_pin(&mut doc, r1, 1, "vout");

    let tran = Analysis::Tran {
        step_s: 20e-6,
        stop_s: 15e-3,
        start_s: 0.0,
        max_step_s: Some(20e-6),
        uic: false,
    };
    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let probes = vec![ProbeSpec::net_voltage("vout", "vout")];
    let (ir, sm) = CircuitIr::lower(&doc, &bindings, &tran, &probes).unwrap();

    let (prod, mut cons) = SampleRing::split();
    let res = engine
        .start_with_source_map(Arc::new(ir), Arc::new(sm), tran, vec![], vec![prod])
        .unwrap()
        .wait()
        .unwrap();

    let Trace::Real(_, pts) = res.trace("vout").unwrap() else {
        panic!("expected transient real trace");
    };
    assert!(
        pts.len() >= 100,
        "expected >= 100 tran points, got {}",
        pts.len()
    );

    // Verify SampleRing received streamed samples matching SimResult.
    let mut ring_pts = Vec::new();
    while let Some(s) = cons.pop() {
        ring_pts.push(s);
    }
    assert_eq!(ring_pts.len(), pts.len());
    assert_eq!(cons.dropped_count(), 0);
    assert_eq!(ring_pts.last().copied(), pts.last().copied());

    // Analytical checks: tau = R*C = 10k * 100n = 1 ms.
    let interp = |target_t: f64| -> f64 {
        let idx = pts.partition_point(|s| s.t < target_t);
        assert!(idx > 0 && idx < pts.len(), "t={target_t} out of range");
        let a = pts[idx - 1];
        let b = pts[idx];
        let frac = (target_t - a.t) / (b.t - a.t);
        a.y + frac * (b.y - a.y)
    };

    // Before pulse (0.5 ms): ~0 V.
    assert!(interp(0.5e-3).abs() < 1e-4, "pre-pulse voltage should be 0");
    // 1 tau after rise (t = 2 ms): 5 * (1 - e^-1) ≈ 3.1606 V.
    let expected_2ms = 5.0 * (1.0 - (-1.0_f64).exp());
    let actual_2ms = interp(2.0e-3);
    assert!(
        (actual_2ms - expected_2ms).abs() <= 5e-3,
        "charging at 2 ms: actual={actual_2ms}, expected={expected_2ms}"
    );
    // Near end of pulse (t = 10.5 ms): ~5.0 V.
    assert_sk5_close(
        interp(10.5e-3),
        5.0 * (1.0 - (-9.5_f64).exp()),
        "TRAN 10.5 ms",
    );
    // 1 tau into decay (t = 12 ms, pulse falls at 11 ms + 1 us): ~5 * e^-1 ≈ 1.8394 V.
    let v_at_fall = 5.0 * (1.0 - (-10.0_f64).exp());
    let expected_12ms = v_at_fall * (-1.0_f64).exp();
    let actual_12ms = interp(12.0e-3);
    assert!(
        (actual_12ms - expected_12ms).abs() <= 5e-3,
        "decay at 12 ms: actual={actual_12ms}, expected={expected_12ms}"
    );
}

/// Builds a nonlinear RC-diode ladder heavy enough to remain running while pause/resume and
/// `SINV5` cancellation are exercised.
fn build_heavy_ladder_doc() -> (Doc, PartId) {
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();

    let v1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-dc",
        pt(0, 0),
        Orient::IDENTITY,
        "V1",
        Some("0"),
    );
    set_enum_param(&mut doc, v1, "waveform", "pulse");
    set_real_param(&mut doc, v1, "v1", "0", Some("V"));
    set_real_param(&mut doc, v1, "v2", "5", Some("V"));
    set_real_param(&mut doc, v1, "delay", "0", Some("s"));
    set_real_param(&mut doc, v1, "rise", "1u", Some("s"));
    set_real_param(&mut doc, v1, "fall", "1u", Some("s"));
    set_real_param(&mut doc, v1, "width", "50u", Some("s"));
    set_real_param(&mut doc, v1, "period", "100u", Some("s"));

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

    let mut prev_part = v1;
    let mut prev_pin = 0usize;
    let mut last_node_part = v1;

    for stage in 0..16 {
        let gx = 16 + stage * 16;
        let r = place_builtin(
            &mut doc,
            &catalog,
            "omnia:resistor",
            pt(gx, 0),
            Orient::IDENTITY,
            &format!("R{}", stage + 1),
            Some("1k"),
        );
        let c = place_builtin(
            &mut doc,
            &catalog,
            "omnia:capacitor",
            pt(gx + 6, 8),
            Orient::IDENTITY,
            &format!("C{}", stage + 1),
            Some("10n"),
        );
        let d = place_builtin(
            &mut doc,
            &catalog,
            "omnia:diode-signal",
            pt(gx + 10, 8),
            Orient::IDENTITY,
            &format!("D{}", stage + 1),
            None,
        );
        wire_via_y_pins(&mut doc, prev_part, prev_pin, r, 0, -6 - (stage % 2) * 2);
        wire_via_y_pins(&mut doc, r, 1, c, 0, -2);
        wire_via_y_pins(&mut doc, r, 1, d, 0, -4);
        wire_to_ground_pin(&mut doc, c, 1, gnd);
        wire_to_ground_pin(&mut doc, d, 1, gnd);
        prev_part = r;
        prev_pin = 1;
        last_node_part = c;
    }

    label_pin(&mut doc, last_node_part, 0, "vout");
    (doc, v1)
}

/// `SINV5` & `SK11` / `SB4`: cancelling a running `ngspice` transient terminates within `100 ms`
/// and leaves `0` orphan worker processes; dropping an active handle also leaves `0` orphans.
#[test]
fn sinv5_cancel_and_drop_leave_zero_orphan_workers() {
    let Some(engine) = live_engine(SolverOptions::INTERACTIVE) else {
        return;
    };
    let symbols = SymbolLibrary::builtin();
    let (doc, _) = build_heavy_ladder_doc();
    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let tran = Analysis::Tran {
        step_s: 1e-6,
        stop_s: 5.0,
        start_s: 0.0,
        max_step_s: Some(1e-6),
        uic: false,
    };
    let probes = vec![ProbeSpec::net_voltage("vout", "vout")];
    let (ir, sm) = CircuitIr::lower(&doc, &bindings, &tran, &probes).unwrap();
    let ir = Arc::new(ir);
    let sm = Arc::new(sm);

    // 1. Explicit `cancel()` + `wait()` returns `Err(SimError::Cancelled)` with 0 orphans.
    let (handle, pid) = engine
        .start_with_pid(
            Arc::clone(&ir),
            Some(Arc::clone(&sm)),
            tran.clone(),
            vec![],
            vec![],
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let t0 = Instant::now();
    handle.cancel();
    let err = handle.wait().unwrap_err();
    let elapsed = t0.elapsed();
    assert_eq!(err, SimError::Cancelled);
    assert!(
        elapsed < Duration::from_millis(100),
        "cancel + reap took {:?}, exceeding SB4/SK11 100 ms bound",
        elapsed
    );
    assert!(
        !pid_is_alive(pid).expect("query pid liveness"),
        "SINV5 violation: worker pid {pid} still alive after cancel"
    );

    // 2. Dropping a live handle without calling `wait()` also terminates and reaps the worker.
    let (handle2, pid2) = engine
        .start_with_pid(ir, Some(sm), tran, vec![], vec![])
        .unwrap();
    std::thread::sleep(Duration::from_millis(20));
    drop(handle2);
    assert!(
        !pid_is_alive(pid2).expect("query pid2 liveness"),
        "SINV5 violation: worker pid {pid2} still alive after Drop"
    );
}

/// Verifies `pause()` (`bg_halt`) and `resume()` (`bg_resume`) on a live transient run.
#[test]
fn tran_pause_and_resume_completes() {
    let Some(engine) = live_engine(SolverOptions::INTERACTIVE) else {
        return;
    };
    let symbols = SymbolLibrary::builtin();
    let (doc, _) = build_heavy_ladder_doc();
    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let tran = Analysis::Tran {
        step_s: 1e-6,
        stop_s: 4e-2,
        start_s: 0.0,
        max_step_s: Some(1e-6),
        uic: false,
    };
    let probes = vec![ProbeSpec::net_voltage("vout", "vout")];
    let (ir, sm) = CircuitIr::lower(&doc, &bindings, &tran, &probes).unwrap();

    let handle = engine
        .start_with_source_map(Arc::new(ir), Arc::new(sm), tran, vec![], vec![])
        .unwrap();
    std::thread::sleep(Duration::from_millis(15));
    assert!(
        matches!(handle.state(), SimState::Running { .. }),
        "expected transient to still be running before pause, got {:?}",
        handle.state()
    );
    handle.pause().unwrap();
    assert!(
        matches!(handle.state(), SimState::Paused { .. }),
        "expected Paused state after pause(), got {:?}",
        handle.state()
    );
    std::thread::sleep(Duration::from_millis(20));
    handle.resume().unwrap();
    let res = handle.wait().unwrap();
    let Trace::Real(_, pts) = res.trace("vout").unwrap() else {
        panic!("expected transient real trace");
    };
    assert!(
        pts.last().is_some_and(|s: &Sample| s.t >= 3.9e-2),
        "resumed transient should complete to stop_s, last={:?}",
        pts.last()
    );
}

/// `SINV7`: missing probe vectors return `SimError::MissingSignal` (never `0.0`), both at the
/// `NgspiceEngine` boundary and directly over the `omnia-ngspice-worker` IPC protocol.
#[test]
fn sinv7_missing_signal_never_returns_zero() {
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
    wire_via_y_pins(&mut doc, v1, 0, r1, 0, -10);
    wire_to_ground_pin(&mut doc, v1, 1, gnd);
    wire_to_ground_pin(&mut doc, r1, 1, gnd);
    label_pin(&mut doc, r1, 0, "vin");

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let (ir, sm) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap();
    let engine = NgspiceEngine::new();
    let err = engine
        .start_with_source_map(
            Arc::new(ir),
            Arc::new(sm),
            Analysis::Op,
            vec![ProbeSpec::net_voltage("missing_probe", "nonexistent_net")],
            vec![],
        )
        .err()
        .expect("missing probe must fail");
    assert_eq!(
        err,
        SimError::MissingSignal {
            name: "missing_probe".into()
        }
    );

    // Direct worker IPC test: requesting a nonexistent vector in OP, DC, AC, and TRAN must return
    // `WorkerErrorKind::MissingSignal`, never `0.0`.
    let Some(lib) = require_ngspice_lib() else {
        return;
    };
    let worker = ensure_worker_bin();
    let mut cmd = ProcessCommand::new(&worker);
    cmd.arg("--lib")
        .arg(&lib)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    if let Some(lib_dir) = lib.parent() {
        let mut path_val = std::ffi::OsString::from(lib_dir.as_os_str());
        if let Some(existing) = std::env::var_os("PATH") {
            path_val.push(";");
            path_val.push(existing);
        }
        cmd.env("PATH", path_val);
    }
    let mut child = cmd.spawn().expect("spawn worker");
    let mut stdin = BufWriter::new(child.stdin.take().unwrap());
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut buf = Vec::new();
    assert_eq!(
        read_response(&mut stdout, &mut buf).unwrap(),
        Some(Response::Ready)
    );

    let op_netlist: Vec<String> = ["* sinv7 op", "V1 n1 0 DC 5", "R1 n1 0 1000", ".op", ".end"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    write_request(
        &mut stdin,
        &Request::RunOp {
            probes: vec!["n999".into()],
            netlist: op_netlist,
        },
    )
    .unwrap();
    match read_response(&mut stdout, &mut buf).unwrap() {
        Some(Response::Error {
            kind: WorkerErrorKind::MissingSignal,
            ..
        }) => {}
        other => panic!("expected MissingSignal on OP, got {other:?}"),
    }

    let dc_netlist: Vec<String> = [
        "* sinv7 dc",
        "V1 n1 0 DC 5",
        "R1 n1 0 1000",
        ".dc V1 0 5 1",
        ".end",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    write_request(
        &mut stdin,
        &Request::RunDc {
            probes: vec!["n999".into()],
            netlist: dc_netlist,
        },
    )
    .unwrap();
    match read_response(&mut stdout, &mut buf).unwrap() {
        Some(Response::Error {
            kind: WorkerErrorKind::MissingSignal,
            ..
        }) => {}
        other => panic!("expected MissingSignal on DC, got {other:?}"),
    }

    let ac_netlist: Vec<String> = [
        "* sinv7 ac",
        "V1 n1 0 DC 0 AC 1 0",
        "R1 n1 0 1000",
        ".ac dec 5 100 1000",
        ".end",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    write_request(
        &mut stdin,
        &Request::RunAc {
            probes: vec!["n999".into()],
            netlist: ac_netlist,
        },
    )
    .unwrap();
    match read_response(&mut stdout, &mut buf).unwrap() {
        Some(Response::Error {
            kind: WorkerErrorKind::MissingSignal,
            ..
        }) => {}
        other => panic!("expected MissingSignal on AC, got {other:?}"),
    }

    let tran_netlist: Vec<String> = [
        "* sinv7 tran",
        "V1 n1 0 DC 5",
        "R1 n1 0 1000",
        ".tran 1e-4 1e-3",
        ".end",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    write_request(
        &mut stdin,
        &Request::RunTran {
            probes: vec!["n999".into()],
            netlist: tran_netlist,
            batch_size: 16,
        },
    )
    .unwrap();
    match read_response(&mut stdout, &mut buf).unwrap() {
        Some(Response::Error {
            kind: WorkerErrorKind::MissingSignal,
            ..
        }) => {}
        other => panic!("expected MissingSignal on TRAN, got {other:?}"),
    }

    let _ = write_request(&mut stdin, &Request::Shutdown);
    let _ = child.wait();
}

/// `SD13`: Engine unavailable with invalid library path, and genuinely singular voltage-source
/// loop mapped through `SourceMap` to structured `SimError::SingularMatrix`.
#[test]
fn sd13_engine_unavailable_and_singular_matrix_mapping() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();

    // Two conflicting ideal voltage sources in parallel (V1 = 5 V, V2 = 10 V across `shorted` -> 0):
    // algebraically singular regardless of gmin stepping.
    let v1 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-dc",
        pt(0, 0),
        Orient::IDENTITY,
        "V1",
        Some("5"),
    );
    let v2 = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-dc",
        pt(16, 0),
        Orient::IDENTITY,
        "V2",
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
    wire_to_ground_pin(&mut doc, v1, 1, gnd);
    wire_to_ground_pin(&mut doc, v2, 1, gnd);
    wire_via_y_pins(&mut doc, v1, 0, v2, 0, -8);
    label_pin(&mut doc, v1, 0, "shorted");

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let probes = vec![ProbeSpec::net_voltage("shorted", "shorted")];
    let (ir, sm) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &probes).unwrap();
    let ir = Arc::new(ir);
    let sm = Arc::new(sm);

    // 1. Missing library path returns `SimError::EngineUnavailable`.
    let bad_engine = NgspiceEngine::with_paths(
        ensure_worker_bin(),
        PathBuf::from("/nonexistent/path/to/libngspice.so"),
    );
    assert_eq!(
        bad_engine
            .start_with_source_map(
                Arc::clone(&ir),
                Arc::clone(&sm),
                Analysis::Op,
                vec![],
                vec![]
            )
            .err(),
        Some(SimError::EngineUnavailable)
    );

    // 2. Live singular voltage-source loop returns structured `SimError::SingularMatrix`
    // attributing `V1`/`V2` and `shorted`.
    let Some(engine) = live_engine(SolverOptions::INTERACTIVE) else {
        return;
    };
    let err = engine
        .start_with_source_map(ir, sm, Analysis::Op, vec![], vec![])
        .unwrap()
        .wait()
        .unwrap_err();
    match err {
        SimError::SingularMatrix { nodes } => {
            assert!(
                !nodes.is_empty(),
                "expected SourceMap-attributed nodes for singular matrix"
            );
            assert!(
                nodes
                    .iter()
                    .any(|n| n.parts.contains(&v1) || n.parts.contains(&v2)),
                "expected V1 or V2 attribution, got {nodes:?}"
            );
        }
        other => panic!("expected SimError::SingularMatrix, got {other:?}"),
    }
}

/// `PD11` / `XD3` / `SD3` / `ERC009`: an optocoupler placed by symbol (the picker path) embeds the
/// `optocoupler-npn` default, passes ERC with its LED cathode and emitter on ground, lowers, and
/// transfers LED current to the collector at a CTR near 100 % on ngspice.
#[test]
fn pd11_optocoupler_placed_by_symbol_is_modelled_and_transfers_current() {
    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();

    let v_in = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-dc",
        pt(0, 0),
        Orient::IDENTITY,
        "V1",
        Some("4.5"),
    );
    let r_in = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(12, 0),
        Orient::IDENTITY,
        "R1",
        Some("330"),
    );
    let opto_sym = symbols.by_name("Optocoupler-Omnia-NPN").unwrap();
    let cmd = catalog
        .place_symbol(opto_sym, pt(24, 0), Orient::IDENTITY, "U1".into(), None)
        .unwrap();
    let opto = match doc.apply(cmd).unwrap().added.as_slice() {
        [ItemId::Part(id)] => *id,
        other => panic!("expected one added part, got {other:?}"),
    };
    let r_load = place_builtin(
        &mut doc,
        &catalog,
        "omnia:resistor",
        pt(44, 0),
        Orient::IDENTITY,
        "R2",
        Some("100"),
    );
    let v_cc = place_builtin(
        &mut doc,
        &catalog,
        "omnia:vsource-dc",
        pt(56, 0),
        Orient::IDENTITY,
        "V2",
        Some("5"),
    );
    let gnd = place_builtin(
        &mut doc,
        &catalog,
        "omnia:ground",
        pt(68, 0),
        Orient::IDENTITY,
        "",
        None,
    );

    // Opto stored pins: 0 anode, 1 cathode, 2 emitter, 3 collector.
    for (part, idx, net) in [
        (v_in, 0, "in"),
        (r_in, 0, "in"),
        (r_in, 1, "a"),
        (opto, 0, "a"),
        (opto, 1, "ret"),
        (opto, 2, "ret"),
        (v_in, 1, "ret"),
        (v_cc, 1, "ret"),
        (gnd, 0, "ret"),
        (v_cc, 0, "vcc"),
        (r_load, 0, "vcc"),
        (r_load, 1, "c"),
        (opto, 3, "c"),
    ] {
        label_pin(&mut doc, part, idx, net);
    }

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    let erc = run_erc(&doc, &bindings).unwrap();
    assert!(
        erc.is_empty(),
        "expected clean ERC (no ERC009), got {erc:?}"
    );

    let probes = vec![
        ProbeSpec::net_voltage("a", "a"),
        ProbeSpec::net_voltage("c", "c"),
    ];
    let (ir, _map) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &probes).unwrap();

    let Some(engine) = live_engine(SolverOptions::DIFFERENTIAL) else {
        return;
    };
    let res = engine
        .start(Arc::new(ir), Analysis::Op, vec![], vec![])
        .unwrap()
        .wait()
        .unwrap();
    let op_val = |name: &str| match res.trace(name).unwrap() {
        Trace::Real(_, pts) => pts[0].y,
        other => panic!("expected real trace for {name}, got {other:?}"),
    };
    let v_f = op_val("a");
    let i_f = (4.5 - v_f) / 330.0;
    let i_c = (5.0 - op_val("c")) / 100.0;
    assert!((1.1..1.3).contains(&v_f), "V_F = {v_f}");
    assert!((9e-3..11e-3).contains(&i_f), "I_F = {i_f}");
    let ctr = i_c / i_f;
    assert!((0.8..1.2).contains(&ctr), "CTR = {ctr} (I_C = {i_c})");
}

// ---------------------------------------------------------------------------------------------
// `SD1`, `PINV3`, `PINV11`: every modelled part in the built-in catalog, with the table and
// limits that `omnia-sim-risc` uses. It is split so that it runs in parallel.
// ---------------------------------------------------------------------------------------------

fn run_catalog(shard: usize) {
    catalog_behaviour::assert_every_modelled_part_has_a_case();
    if let Some(engine) = live_engine(SolverOptions::default()) {
        catalog_behaviour::run(&engine, shard, 4);
    }
}

#[test]
fn sd1_modelled_catalog_parts_behave_in_ngspice_1_of_4() {
    run_catalog(0);
}

#[test]
fn sd1_modelled_catalog_parts_behave_in_ngspice_2_of_4() {
    run_catalog(1);
}

#[test]
fn sd1_modelled_catalog_parts_behave_in_ngspice_3_of_4() {
    run_catalog(2);
}

#[test]
fn sd1_modelled_catalog_parts_behave_in_ngspice_4_of_4() {
    run_catalog(3);
}

/// ngspice reads a node named `gnd` as node 0 even inside a subcircuit, so a model that uses the
/// name for its own ground pin passes every grounded circuit and fails here.
#[test]
fn sd1_catalog_models_measure_from_their_own_ground_pin() {
    if let Some(engine) = live_engine(SolverOptions::default()) {
        catalog_behaviour::run_raised(&engine, 0, 1, 3.0);
    }
}
