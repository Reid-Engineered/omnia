//! `S2.2`: Wien bridge oscillator reference verification (`STC-wien-01`, `SB7`, `SK5`, `SINV10`).
//!
//! Builds a separately modelled RON v3 Wien bridge oscillator fixture
//! (`tests/sim/fixtures/wien-oscillator-sim.ron`) matching the topology of the unmodified v2
//! golden `tests/golden/wien-oscillator.ron`, runs `TRAN 0..40 ms` on both `RIS-C` and `ngspice`
//! under `SK2` differential tolerances, and verifies clean oscillation startup, steady-state
//! stabilization near `723.4 Hz`, and `RIS-C`/`ngspice` parity (`<= 0.5%` frequency, `<= 1%` Vpp).

use std::f64::consts::PI;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use omnia_circuit::Circuit;
use omnia_doc::{
    Command, Doc, EmbeddedSimBinding, ItemId, Label, Orient, ParamValue, PartId, PrimitiveKind, Pt,
    Wire, parse_value,
};
use omnia_parts::Catalog;
use omnia_sim::measure;
use omnia_sim::{
    Analysis, CircuitIr, ErcCode, ProbeSpec, Sample, blocks_run, run_erc, validate_probes,
};
use omnia_sim_tests::{Engines, Lowered, real_trace, workspace_root};
use omnia_symbols::SymbolLibrary;

const WIEN_STEP_S: f64 = 20e-6;
const WIEN_STOP_S: f64 = 40e-3;
const STEADY_START_S: f64 = 20e-3;
const EXPECTED_IDEAL_FREQ_HZ: f64 = 1.0 / (2.0 * PI * 10e3 * 22e-9);
// First-order estimate: OPAMP_JFET Rout = 100 ohm in series with R1 = 10k, shifting f0 = 1/(2*pi*sqrt(10.1k*10k)*22n).
const EXPECTED_LOADED_FREQ_HZ: f64 = 1.0 / (2.0 * PI * 10_049.87562112089 * 22e-9);

// Exact LF-normalized length and FNV-1a 64-bit hash of the unmodified v2 golden `tests/golden/wien-oscillator.ron`.
const V2_GOLDEN_LEN: usize = 5841;
const V2_GOLDEN_FNV1A_64: u64 = 0x699b7e67e2ab9f7a;

fn fixture_path() -> PathBuf {
    workspace_root().join("tests/sim/fixtures/wien-oscillator-sim.ron")
}

fn golden_path() -> PathBuf {
    workspace_root().join("tests/golden/wien-oscillator.ron")
}

/// Normalizes CRLF (`\r\n`) line endings to LF (`\n`) so content checks stay exact across
/// Unix LF and Windows CRLF checkouts/serializers without masking bare `\r` or other byte diffs.
fn normalize_crlf_to_lf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            out.push(b'\n');
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

fn pt(x: i32, y: i32) -> Pt {
    Pt::new(x, y).expect("in-bounds schematic point")
}

fn apply_part(doc: &mut Doc, cmd: Command) -> PartId {
    let change = doc.apply(cmd).expect("valid placement command");
    match change.added.as_slice() {
        [ItemId::Part(id)] => *id,
        other => panic!("expected one added part, got {other:?}"),
    }
}

/// Builds the modelled Wien bridge oscillator `Doc` strictly through public `Catalog` and
/// `omnia-doc` commands (`XD1`, `XD3`, `PD11`, `P2.4`).
fn build_wien_doc() -> Doc {
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();

    // U1: dual-JFET op-amp macromodel selected by source id via Catalog::place_command.
    apply_part(
        &mut doc,
        catalog
            .place_command(
                "omnia:opamp-jfet",
                pt(54_610_000, 2_540_000),
                Orient::IDENTITY,
                "U1".into(),
            )
            .expect("place U1"),
    );

    // D1, R4, D2: amplitude-stabilising feedback network across U1 in- .. out.
    apply_part(
        &mut doc,
        catalog
            .place_command(
                "omnia:diode-signal",
                pt(55_880_000, -38_100_000),
                Orient::IDENTITY,
                "D1".into(),
            )
            .expect("place D1"),
    );
    apply_part(
        &mut doc,
        catalog
            .place_command_with_value(
                "omnia:resistor",
                pt(55_880_000, -31_750_000),
                Orient::IDENTITY,
                "R4".into(),
                Some("22k"),
            )
            .expect("place R4"),
    );
    apply_part(
        &mut doc,
        catalog
            .place_command(
                "omnia:diode-signal",
                pt(55_880_000, -25_400_000),
                Orient::ROT_180,
                "D2".into(),
            )
            .expect("place D2"),
    );

    // R3: 20k potentiometer with wiper = 0.5 (10k active leg, 1 + 22k/10k = 3.2x gain) + ground.
    let r3 = apply_part(
        &mut doc,
        catalog
            .place_command_with_value(
                "omnia:potentiometer",
                pt(39_370_000, 24_130_000),
                Orient::ROT_90,
                "R3".into(),
                Some("20k"),
            )
            .expect("place R3"),
    );
    let wiper = parse_value("0.5", Some("ratio")).expect("valid wiper ratio");
    doc.apply(Command::SetParam {
        part: r3,
        name: "wiper".into(),
        value: Some(ParamValue::Real {
            raw: "0.5".into(),
            value: wiper,
        }),
    })
    .expect("set R3 wiper");
    apply_part(
        &mut doc,
        catalog
            .place_command(
                "omnia:ground",
                pt(39_370_000, 29_210_000),
                Orient::IDENTITY,
                "".into(),
            )
            .expect("place ground 1"),
    );

    // Positive-feedback Wien RC bridge: R1/C1 series, R2/C2 parallel to ground.
    apply_part(
        &mut doc,
        catalog
            .place_command_with_value(
                "omnia:resistor",
                pt(11_430_000, 36_830_000),
                Orient::IDENTITY,
                "R1".into(),
                Some("10k"),
            )
            .expect("place R1"),
    );
    apply_part(
        &mut doc,
        catalog
            .place_command_with_value(
                "omnia:capacitor",
                pt(-21_590_000, 36_830_000),
                Orient::IDENTITY,
                "C1".into(),
                Some("22n"),
            )
            .expect("place C1"),
    );
    apply_part(
        &mut doc,
        catalog
            .place_command_with_value(
                "omnia:resistor",
                pt(-57_150_000, 8_890_000),
                Orient::ROT_90,
                "R2".into(),
                Some("10k"),
            )
            .expect("place R2"),
    );
    let c2 = apply_part(
        &mut doc,
        catalog
            .place_command_with_value(
                "omnia:capacitor",
                pt(-45_720_000, 10_922_000),
                Orient::ROT_90,
                "C2".into(),
                Some("22n"),
            )
            .expect("place C2"),
    );
    let ic = parse_value("5m", Some("V")).expect("valid capacitor ic");
    doc.apply(Command::SetParam {
        part: c2,
        name: "ic".into(),
        value: Some(ParamValue::Real {
            raw: "5m".into(),
            value: ic,
        }),
    })
    .expect("set C2 ic");
    apply_part(
        &mut doc,
        catalog
            .place_command(
                "omnia:ground",
                pt(-51_435_000, 24_130_000),
                Orient::IDENTITY,
                "".into(),
            )
            .expect("place ground 2"),
    );

    // ±12 V supply rails directly on U1 pins 8 and 4.
    apply_part(
        &mut doc,
        catalog
            .place_command(
                "omnia:rail-pos-12v",
                pt(54_610_000, -8_890_000),
                Orient::IDENTITY,
                "".into(),
            )
            .expect("place +12V rail"),
    );
    apply_part(
        &mut doc,
        catalog
            .place_command(
                "omnia:rail-neg-12v",
                pt(54_610_000, 13_970_000),
                Orient::IDENTITY,
                "".into(),
            )
            .expect("place -12V rail"),
    );

    // Topology wires matching `tests/golden/wien-oscillator.ron`, plus R3 wiper -> ground.
    let wire = |ax, ay, bx, by| Wire {
        a: pt(ax, ay),
        b: pt(bx, by),
    };
    let wire_cmds = vec![
        wire(-72_390_000, 36_830_000, -72_390_000, -1_270_000),
        wire(-72_390_000, -1_270_000, -57_150_000, -1_270_000),
        wire(-26_670_000, 36_830_000, -72_390_000, 36_830_000),
        wire(-57_150_000, -1_270_000, -57_150_000, 3_810_000),
        wire(-57_150_000, -1_270_000, -45_720_000, -1_270_000),
        wire(-57_150_000, 13_970_000, -57_150_000, 24_130_000),
        wire(-57_150_000, 24_130_000, -51_435_000, 24_130_000),
        wire(-51_435_000, 24_130_000, -45_720_000, 24_130_000),
        wire(-45_720_000, -1_270_000, -45_720_000, 5_842_000),
        wire(-45_720_000, -1_270_000, 43_180_000, -1_270_000),
        wire(-45_720_000, 16_002_000, -45_720_000, 24_130_000),
        wire(6_350_000, 36_830_000, -16_510_000, 36_830_000),
        wire(73_660_000, 36_830_000, 16_510_000, 36_830_000),
        wire(39_370_000, 6_350_000, 39_370_000, -31_750_000),
        wire(39_370_000, -31_750_000, 44_450_000, -31_750_000),
        wire(39_370_000, 6_350_000, 39_370_000, 19_050_000),
        wire(39_370_000, 6_350_000, 43_180_000, 6_350_000),
        wire(44_450_000, -38_100_000, 44_450_000, -31_750_000),
        wire(44_450_000, -38_100_000, 50_800_000, -38_100_000),
        wire(44_450_000, -31_750_000, 44_450_000, -25_400_000),
        wire(44_450_000, -31_750_000, 50_800_000, -31_750_000),
        wire(44_450_000, -25_400_000, 50_800_000, -25_400_000),
        wire(60_960_000, -38_100_000, 67_310_000, -38_100_000),
        wire(60_960_000, -31_750_000, 67_310_000, -31_750_000),
        wire(60_960_000, -25_400_000, 67_310_000, -25_400_000),
        wire(66_040_000, 2_540_000, 73_660_000, 2_540_000),
        wire(67_310_000, -38_100_000, 67_310_000, -31_750_000),
        wire(67_310_000, -31_750_000, 67_310_000, -25_400_000),
        wire(67_310_000, -31_750_000, 73_660_000, -31_750_000),
        wire(73_660_000, -31_750_000, 73_660_000, 2_540_000),
        wire(73_660_000, 2_540_000, 73_660_000, 36_830_000),
        // Tie R3 wiper (34_290_000, 24_130_000) to ground (39_370_000, 29_210_000) as a 10k rheostat.
        wire(34_290_000, 24_130_000, 34_290_000, 29_210_000),
        wire(34_290_000, 29_210_000, 39_370_000, 29_210_000),
    ];
    doc.apply(Command::AddWires(wire_cmds)).expect("add wires");

    // Named nets for headless ProbeSpec observation.
    doc.apply(Command::AddLabel(Label {
        at: pt(-72_390_000, -1_270_000),
        text: "N+".into(),
    }))
    .expect("add N+ label");
    doc.apply(Command::AddLabel(Label {
        at: pt(73_660_000, 2_540_000),
        text: "OUT".into(),
    }))
    .expect("add OUT label");

    doc
}

fn lower_doc(doc: &Doc, analysis: &Analysis, probes: &[ProbeSpec]) -> Lowered {
    let symbols = SymbolLibrary::builtin();
    let circuit = Circuit::build(doc, &symbols);
    let bindings = circuit.bindings(doc).expect("fresh bindings");
    let mut diagnostics = run_erc(doc, &bindings).expect("fresh ERC");
    diagnostics.extend(validate_probes(doc, &bindings, probes).expect("fresh probe validation"));
    assert!(
        diagnostics.is_empty(),
        "Wien oscillator fixture should have clean ERC and probe checks, got {diagnostics:?}"
    );
    assert!(!blocks_run(&diagnostics));
    let (ir, source_map) =
        CircuitIr::lower(doc, &bindings, analysis, probes).expect("lowering succeeds");
    Lowered {
        ir: Arc::new(ir),
        source_map: Arc::new(source_map),
    }
}

fn slice_window(samples: &[Sample], start_s: f64, stop_s: f64) -> Vec<Sample> {
    samples
        .iter()
        .copied()
        .filter(|s| s.t >= start_s && s.t <= stop_s)
        .collect()
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325_u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn assert_real_param(doc: &Doc, part: PartId, name: &str, expected: f64) {
    match doc.resolved_param(part, name) {
        Some(ParamValue::Real { value, .. }) => {
            assert!(
                (value.get() - expected).abs() <= 1e-12 * expected.abs().max(1.0),
                "{name}: expected {expected}, got {}",
                value.get()
            );
        }
        other => panic!("{name}: expected Real({expected}), got {other:?}"),
    }
}

fn verify_modelled_parts(doc: &Doc) {
    let by_desig = |desig: &str| -> PartId {
        doc.parts()
            .find(|(_, p)| &*p.designator == desig)
            .map(|(id, _)| id)
            .unwrap_or_else(|| panic!("missing part {desig}"))
    };
    let source_of = |pid: PartId| -> &str {
        let def_id = doc.part_def_id(pid).expect("embedded def id");
        &doc.part_def(def_id).expect("embedded def").source_id
    };

    assert_eq!(source_of(by_desig("U1")), "omnia:opamp-jfet");
    assert_eq!(source_of(by_desig("D1")), "omnia:diode-signal");
    assert_eq!(source_of(by_desig("D2")), "omnia:diode-signal");
    assert_real_param(doc, by_desig("R1"), "resistance", 10e3);
    assert_real_param(doc, by_desig("R2"), "resistance", 10e3);
    assert_real_param(doc, by_desig("R4"), "resistance", 22e3);
    assert_real_param(doc, by_desig("C1"), "capacitance", 22e-9);
    assert_real_param(doc, by_desig("C2"), "capacitance", 22e-9);
    assert_real_param(doc, by_desig("C2"), "ic", 5e-3);
    assert_real_param(doc, by_desig("R3"), "resistance", 20e3);
    assert_real_param(doc, by_desig("R3"), "wiper", 0.5);

    let mut rail_dcs: Vec<f64> = doc
        .parts()
        .filter_map(|(pid, _)| {
            let def_id = doc.part_def_id(pid)?;
            let def = doc.part_def(def_id)?;
            if matches!(
                def.sim,
                EmbeddedSimBinding::Primitive {
                    kind: PrimitiveKind::Rail,
                    ..
                }
            ) {
                match doc.resolved_param(pid, "dc") {
                    Some(ParamValue::Real { value, .. }) => Some(value.get()),
                    other => panic!("rail dc param: {other:?}"),
                }
            } else {
                None
            }
        })
        .collect();
    rail_dcs.sort_by(f64::total_cmp);
    assert_eq!(rail_dcs, vec![-12.0, 12.0]);
}

#[test]
fn stc_wien_01_oscillator_reference_parity() {
    let built = build_wien_doc();
    let built_bytes = built.save_to_bytes().expect("serialize RON v3");
    let disk_bytes = fs::read(fixture_path()).expect("read wien-oscillator-sim.ron");
    assert_eq!(
        normalize_crlf_to_lf(&built_bytes),
        normalize_crlf_to_lf(&disk_bytes),
        "wien-oscillator-sim.ron must match public-command builder byte-for-byte (modulo CRLF/LF)"
    );

    let doc = Doc::load(disk_bytes.as_slice()).expect("load wien-oscillator-sim.ron");
    verify_modelled_parts(&doc);
    let probes = [
        ProbeSpec::net_voltage("out", "OUT"),
        ProbeSpec::net_voltage("n_plus", "N+"),
    ];
    let tran = Analysis::Tran {
        step_s: WIEN_STEP_S,
        stop_s: WIEN_STOP_S,
        start_s: 0.0,
        max_step_s: Some(WIEN_STEP_S),
        uic: true,
    };
    let lowered = lower_doc(&doc, &tran, &probes);

    let Some(engines) = Engines::differential() else {
        return;
    };
    let risc = engines
        .run_risc(&lowered, &tran)
        .expect("RIS-C TRAN succeeds");
    let ngspice = engines
        .run_ngspice(&lowered, &tran)
        .expect("ngspice TRAN succeeds");

    for (trace_name, min_steady_vpp) in [("out", 0.8), ("n_plus", 0.25)] {
        let r_trace = real_trace(&risc, trace_name);
        let n_trace = real_trace(&ngspice, trace_name);

        let r_early = measure::vpp(&slice_window(r_trace, 0.0, 2e-3)).expect("RIS-C early vpp");
        let n_early = measure::vpp(&slice_window(n_trace, 0.0, 2e-3)).expect("ngspice early vpp");

        let r_mid = measure::vpp(&slice_window(r_trace, STEADY_START_S, 30e-3)).unwrap();
        let r_late = measure::vpp(&slice_window(r_trace, 30e-3, WIEN_STOP_S)).unwrap();
        let n_mid = measure::vpp(&slice_window(n_trace, STEADY_START_S, 30e-3)).unwrap();
        let n_late = measure::vpp(&slice_window(n_trace, 30e-3, WIEN_STOP_S)).unwrap();

        let r_steady = slice_window(r_trace, STEADY_START_S, WIEN_STOP_S);
        let n_steady = slice_window(n_trace, STEADY_START_S, WIEN_STOP_S);

        let r_freq = measure::freq(&r_steady).expect("RIS-C steady freq");
        let n_freq = measure::freq(&n_steady).expect("ngspice steady freq");
        let r_vpp = measure::vpp(&r_steady).expect("RIS-C steady vpp");
        let n_vpp = measure::vpp(&n_steady).expect("ngspice steady vpp");
        let r_vavg = measure::vavg(&r_steady).expect("RIS-C steady vavg");
        let n_vavg = measure::vavg(&n_steady).expect("ngspice steady vavg");

        eprintln!(
            "STC-wien-01 [{trace_name}] early_vpp=({r_early:.4}, {n_early:.4}), mid=({r_mid:.4}, {n_mid:.4}), late=({r_late:.4}, {n_late:.4}), vavg=({r_vavg:.5}, {n_vavg:.5})"
        );
        eprintln!(
            "STC-wien-01 [{trace_name}] RIS-C: f={r_freq:.4} Hz, Vpp={r_vpp:.6} V | ngspice: f={n_freq:.4} Hz, Vpp={n_vpp:.6} V | ideal={EXPECTED_IDEAL_FREQ_HZ:.4} Hz, loaded={EXPECTED_LOADED_FREQ_HZ:.4} Hz"
        );

        assert!(
            r_vpp > r_early * 1.5 && n_vpp > n_early * 1.5,
            "{trace_name}: expected amplitude growth from startup (RIS-C {r_early}->{r_vpp}, ngspice {n_early}->{n_vpp})"
        );
        assert!(
            r_vpp >= min_steady_vpp && n_vpp >= min_steady_vpp,
            "{trace_name}: steady-state Vpp too small (RIS-C {r_vpp} V, ngspice {n_vpp} V)"
        );
        // Settled by 20 ms: 20..30 ms and 30..40 ms Vpp agree within 1%.
        assert!(
            (r_mid - r_late).abs() / r_late <= 0.01 && (n_mid - n_late).abs() / n_late <= 0.01,
            "{trace_name}: amplitude not settled by 20 ms"
        );
        assert!(
            r_vavg.abs() < 0.01 && n_vavg.abs() < 0.01,
            "{trace_name}: unexpected DC offset (RIS-C {r_vavg} V, ngspice {n_vavg} V)"
        );

        let freq_diff = (r_freq - n_freq).abs() / n_freq;
        let vpp_diff = (r_vpp - n_vpp).abs() / n_vpp;
        let r_ideal_err = (r_freq - EXPECTED_IDEAL_FREQ_HZ).abs() / EXPECTED_IDEAL_FREQ_HZ;
        let n_ideal_err = (n_freq - EXPECTED_IDEAL_FREQ_HZ).abs() / EXPECTED_IDEAL_FREQ_HZ;
        let r_loaded_err = (r_freq - EXPECTED_LOADED_FREQ_HZ).abs() / EXPECTED_LOADED_FREQ_HZ;
        let n_loaded_err = (n_freq - EXPECTED_LOADED_FREQ_HZ).abs() / EXPECTED_LOADED_FREQ_HZ;

        assert!(
            freq_diff <= 0.005,
            "{trace_name}: frequency diff {:.4}% > 0.5% (RIS-C {r_freq} Hz vs ngspice {n_freq} Hz)",
            freq_diff * 100.0
        );
        assert!(
            r_loaded_err <= 0.005 && n_loaded_err <= 0.005,
            "{trace_name}: steady-state frequency outside 0.5% of loaded target {EXPECTED_LOADED_FREQ_HZ:.2} Hz (RIS-C {r_freq:.2} Hz, ngspice {n_freq:.2} Hz)"
        );
        assert!(
            r_ideal_err <= 0.01 && n_ideal_err <= 0.01,
            "{trace_name}: steady-state frequency outside 1.0% of ideal {EXPECTED_IDEAL_FREQ_HZ:.2} Hz (RIS-C {r_freq:.2} Hz, ngspice {n_freq:.2} Hz)"
        );
        assert!(
            vpp_diff <= 0.01,
            "{trace_name}: Vpp diff {:.4}% > 1.0% (RIS-C {r_vpp} V vs ngspice {n_vpp} V)",
            vpp_diff * 100.0
        );
    }
}

/// `SINV10`: the untouched v2 golden `tests/golden/wien-oscillator.ron` loads cleanly alongside
/// the modelled v3 fixture, its migrated parts are unmodelled (`XD1`), and its bytes on disk are
/// unchanged.
#[test]
fn sinv10_v2_golden_loads_unchanged() {
    let golden_bytes = fs::read(golden_path()).expect("read tests/golden/wien-oscillator.ron");
    let golden_lf = normalize_crlf_to_lf(&golden_bytes);
    assert_eq!(
        golden_lf.len(),
        V2_GOLDEN_LEN,
        "SINV10: v2 golden LF-normalized byte length changed"
    );
    assert_eq!(
        fnv1a_64(&golden_lf),
        V2_GOLDEN_FNV1A_64,
        "SINV10: v2 golden content on disk changed"
    );
    let mut golden_crlf = Vec::with_capacity(golden_lf.len() + 256);
    for &b in &golden_lf {
        if b == b'\n' {
            golden_crlf.extend_from_slice(b"\r\n");
        } else {
            golden_crlf.push(b);
        }
    }
    assert_eq!(
        normalize_crlf_to_lf(&golden_crlf),
        golden_lf,
        "CRLF checkout form must normalize back to identical LF golden"
    );
    assert_eq!(normalize_crlf_to_lf(b"a\rb\r\nc"), b"a\rb\nc");
    let golden_doc =
        Doc::load(golden_bytes.as_slice()).expect("v2 golden loads via strict migration");
    assert_eq!(golden_doc.parts().count(), 11);
    for (pid, _) in golden_doc.parts() {
        let def_id = golden_doc.part_def_id(pid).expect("migrated def id");
        let def = golden_doc.part_def(def_id).expect("migrated def");
        assert!(def.is_unmodelled(), "v2 migrated part must stay unmodelled");
        assert_eq!(def.sim, EmbeddedSimBinding::None);
    }
    let symbols = SymbolLibrary::builtin();
    let golden_circuit = Circuit::build(&golden_doc, &symbols);
    let golden_bindings = golden_circuit.bindings(&golden_doc).expect("v2 bindings");
    let golden_erc = run_erc(&golden_doc, &golden_bindings).expect("v2 ERC");
    assert!(
        golden_erc.iter().any(|d| d.code == ErcCode::Erc009),
        "unmodelled v2 golden raises ERC009 on connected components"
    );

    let sim_bytes =
        fs::read(fixture_path()).expect("read tests/sim/fixtures/wien-oscillator-sim.ron");
    let sim_text = std::str::from_utf8(&sim_bytes).expect("UTF-8 RON");
    assert!(
        sim_text.contains("version: 3,"),
        "modelled fixture must be RON v3"
    );
    let sim_doc = Doc::load(sim_bytes.as_slice()).expect("v3 sim fixture loads");
    assert_eq!(sim_doc.parts().count(), 13);
}
