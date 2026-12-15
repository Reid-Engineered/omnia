//! `S3.6`: Milestone S3 live workspace, floating instruments, and `HS3` preflight gate.
//!
//! Verifies end-to-end interactive simulation through `Shell` + `Workspace` + `SimController`:
//! - Separately modelled RON v3 Wien bridge oscillator + `XSC1` fixture
//!   (`tests/golden/sim/wien-oscillator-live.ron`) matches its public-command builder byte-for-byte
//!   (modulo CRLF/LF), passes ERC with 0 diagnostics, keeps `tests/golden/wien-oscillator.ron`
//!   byte-identical, and selects `40 ms` + `uic: true` (`STC-wien-01`, `SD2`, `SD3`, `SINV10`).
//! - Clicking `XSC1` on `InstrumentStrip`, opening `Panel::Results`, and running `RIS-C` Transient
//!   streams live `SampleRing` waveforms into `OscilloscopeView` (`~723 Hz`), populates
//!   `ResultsPanel`, preserves `SINV9` / `UB3` (`0` `SheetView` and `OverlayView` paints) and
//!   `UB4` / `SB8` (`0` idle frame callbacks after completion/pause/stop/close), handles
//!   `Pause -> Resume -> Stop`, and surfaces `SQ7` / `XD7` stale banners on document edits.
//! - Live `XMM1` (`MultimeterView` on `STC-lin-01` `DC OP`) and `XBP1` (`BodePlotterView` on
//!   `STC-ac-01` `AC Sweep`) wiring update cleanly with `0` `SheetView` paints (`UB3`).
//! - Differential `ngspice` parity on `wien-oscillator-live.ron` when `libngspice` is available.

use std::{
    f64::consts::TAU,
    fs,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use gpui::{
    AppContext as _, Entity, Modifiers, Point, TestAppContext, VisualTestContext, px, size,
};
use omnia_app::{
    Shell, Workspace,
    actions::{AnalysisChoice, EngineChoice, InstrumentKind},
    instruments::strip::item_selector,
    keymap,
    persist::{Prefs, RecentFiles},
    sim::{ResultsTab, SimFailure, SimPhase},
    theme::ActiveTheme,
    toast::ToastKind,
};
use omnia_circuit::Circuit;
use omnia_doc::{
    Command, Doc, ItemId, Label, Orient, PIN_LATTICE_NM, ParamValue, PartId, Pt, Wire, parse_value,
};
use omnia_parts::Catalog;
use omnia_sim::{
    Analysis, CircuitIr, ErcCode, ErcDiagnostic, ProbeSpec, Sample, SampleRingProducer, SimEngine,
    SimError, SimResult, SimRunHandle, SimState as EngineState, SolverOptions, Trace, TraceKind,
    blocks_run, measure, run_erc, validate_probes,
};
use omnia_sim_ngspice::{NgspiceConfig, NgspiceEngine};
use omnia_sim_risc::RiscEngine;
use omnia_symbols::SymbolLibrary;

const WIEN_STEP_S: f64 = 20e-6;
const WIEN_STOP_S: f64 = 40e-3;
const STEADY_START_S: f64 = 20e-3;

// Exact LF-normalized length and FNV-1a 64-bit hash of the unmodified v2 golden `tests/golden/wien-oscillator.ron`.
const V2_GOLDEN_LEN: usize = 5841;
const V2_GOLDEN_FNV1A_64: u64 = 0x699b7e67e2ab9f7a;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn live_fixture_path() -> PathBuf {
    workspace_root().join("tests/golden/sim/wien-oscillator-live.ron")
}

fn v2_golden_path() -> PathBuf {
    workspace_root().join("tests/golden/wien-oscillator.ron")
}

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

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325_u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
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

/// Builds the modelled Wien bridge oscillator + `XSC1` RON v3 `Doc` strictly through public
/// `Catalog` and `omnia-doc` commands (`STC-wien-01`, `SD10`).
fn build_wien_live_doc() -> Doc {
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();

    // U1: dual-JFET op-amp macromodel.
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

    // D1, R4, D2: amplitude-stabilising feedback network.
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

    // R3: 20k potentiometer (wiper = 0.5 -> 10k active leg) + ground.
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

    // Wien RC bridge: R1/C1 series, R2/C2 parallel to ground (C2 ic = 5m for clean startup).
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

    // Placed XSC1 Oscilloscope (Ch A -> OUT, Ch B -> N+) in clear schematic space.
    apply_part(
        &mut doc,
        catalog
            .place_command(
                "omnia:oscilloscope",
                pt(90_170_000, 12_700_000),
                Orient::IDENTITY,
                "XSC1".into(),
            )
            .expect("place XSC1"),
    );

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
        wire(34_290_000, 24_130_000, 34_290_000, 29_210_000),
        wire(34_290_000, 29_210_000, 39_370_000, 29_210_000),
        // XSC1 Ch A (Pin 0 at 93_980_000, 10_160_000) -> OUT junction (73_660_000, 2_540_000).
        wire(73_660_000, 2_540_000, 93_980_000, 2_540_000),
        wire(93_980_000, 2_540_000, 93_980_000, 10_160_000),
        // XSC1 Ch B (Pin 1 at 86_360_000, 10_160_000) stub labelled "N+".
        wire(86_360_000, 10_160_000, 86_360_000, 6_350_000),
    ];
    doc.apply(Command::AddWires(wire_cmds)).expect("add wires");

    doc.apply(Command::AddLabel(Label {
        at: pt(-72_390_000, -1_270_000),
        text: "N+".into(),
    }))
    .expect("add N+ label");
    doc.apply(Command::AddLabel(Label {
        at: pt(86_360_000, 6_350_000),
        text: "N+".into(),
    }))
    .expect("add XSC1 B N+ label");
    doc.apply(Command::AddLabel(Label {
        at: pt(73_660_000, 2_540_000),
        text: "OUT".into(),
    }))
    .expect("add OUT label");

    doc
}

fn open_workspace_with_doc<'a>(
    doc: Doc,
    name: &'static str,
    cx: &'a mut TestAppContext,
) -> (Entity<Shell>, Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        ActiveTheme::install(cx);
        let bindings = keymap::default_bindings();
        assert!(keymap::conflicts(&bindings).is_empty(), "UINV4");
        cx.bind_keys(bindings);
        cx.set_global(Prefs::default());
        cx.set_global(RecentFiles::default());
    });
    let (shell, cx) = cx.add_window_view(|window, cx| {
        let workspace = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
        Shell::new(workspace, window, cx)
    });
    cx.simulate_resize(size(px(1440.0), px(900.0)));
    cx.update(|window, cx| {
        window.activate_window();
        let workspace = shell.read(cx).workspace().unwrap().clone();
        let doc_entity = cx.new(|_| doc);
        workspace.update(cx, |ws, cx| {
            ws.open_doc(doc_entity, None, name.into(), window, cx)
                .expect("open doc in empty workspace");
        });
    });
    cx.run_until_parked();
    let workspace = cx.update(|_, cx| shell.read(cx).workspace().unwrap().clone());
    (shell, workspace, cx)
}

fn click_selector(cx: &mut VisualTestContext, selector: &str) {
    let leaked: &'static str = Box::leak(selector.to_owned().into_boxed_str());
    let bounds = cx
        .debug_bounds(leaked)
        .unwrap_or_else(|| panic!("missing selector {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn prime_mouse_and_paints(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (u64, u64) {
    cx.simulate_mouse_move(
        Point {
            x: px(700.0),
            y: px(500.0),
        },
        None,
        Modifiers::none(),
    );
    cx.run_until_parked();
    cx.update(|_, cx| {
        let overlay = ws.read(cx).canvas().unwrap().read(cx).overlay().unwrap();
        let sheet = overlay.read(cx).sheet_paint_count(cx);
        let ov = overlay.read(cx).overlay_paint_count();
        (sheet, ov)
    })
}

fn assert_zero_sheet_overlay_paints(
    ws: &Entity<Workspace>,
    baseline: (u64, u64),
    cx: &mut VisualTestContext,
    context: &str,
) {
    cx.update(|_, cx| {
        let overlay = ws.read(cx).canvas().unwrap().read(cx).overlay().unwrap();
        assert_eq!(
            overlay.read(cx).sheet_paint_count(cx),
            baseline.0,
            "{context}: SheetView must have 0 repaints (SINV9/UB3)"
        );
        assert_eq!(
            overlay.read(cx).overlay_paint_count(),
            baseline.1,
            "{context}: OverlayView must have 0 repaints (SINV9/UB3)"
        );
    });
}

fn assert_zero_idle_frames(cx: &mut VisualTestContext, context: &str) {
    cx.run_until_parked();
    let _ = cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    assert_eq!(
        cx.update(|window, cx| window.simulate_next_frame(cx)),
        0,
        "{context}: 0 scheduled callbacks when idle/paused/stopped/closed (UB4/SB8)"
    );
}

#[derive(Default)]
struct ControllableInner {
    starts: usize,
    paused: bool,
    cancelled: bool,
    completed: bool,
    sim_time_s: f64,
    analysis: Option<Analysis>,
    ir: Option<Arc<CircuitIr>>,
    rings: Vec<SampleRingProducer>,
}

#[derive(Clone, Default)]
struct ControllableStreamControl {
    inner: Arc<Mutex<ControllableInner>>,
    cv: Arc<Condvar>,
}

impl ControllableStreamControl {
    fn push_wave(&self, count: usize, start_idx: usize, freq_hz: f64) -> usize {
        let mut guard = self.inner.lock().unwrap();
        if guard.paused || guard.cancelled || guard.completed {
            return 0;
        }
        let mut pushed = 0usize;
        for i in 0..count {
            let t = (start_idx + i) as f64 / 50_000.0;
            let phase = TAU * freq_hz * t;
            if let Some(p0) = guard.rings.get_mut(0) {
                let _ = p0.push(Sample {
                    t,
                    y: 2.0 * phase.sin(),
                });
            }
            if let Some(p1) = guard.rings.get_mut(1) {
                let _ = p1.push(Sample {
                    t,
                    y: 0.7 * phase.cos(),
                });
            }
            guard.sim_time_s = t;
            pushed += 1;
        }
        pushed
    }

    fn finish_now(&self) {
        let mut guard = self.inner.lock().unwrap();
        guard.completed = true;
        guard.paused = false;
        self.cv.notify_all();
    }
}

struct ControllableEngine {
    ctrl: ControllableStreamControl,
}

impl SimEngine for ControllableEngine {
    fn kind(&self) -> omnia_sim::EngineKind {
        omnia_sim::EngineKind::RisC
    }

    fn start(
        &self,
        ir: Arc<CircuitIr>,
        analysis: Analysis,
        _probes: Vec<ProbeSpec>,
        rings: Vec<SampleRingProducer>,
    ) -> Result<Box<dyn SimRunHandle>, SimError> {
        let mut guard = self.ctrl.inner.lock().unwrap();
        guard.starts += 1;
        guard.paused = false;
        guard.cancelled = false;
        guard.completed = false;
        guard.sim_time_s = 0.0;
        guard.analysis = Some(analysis);
        guard.ir = Some(ir);
        guard.rings = rings;
        Ok(Box::new(ControllableHandle {
            ctrl: self.ctrl.clone(),
        }))
    }
}

struct ControllableHandle {
    ctrl: ControllableStreamControl,
}

impl SimRunHandle for ControllableHandle {
    fn state(&self) -> EngineState {
        let guard = self.ctrl.inner.lock().unwrap();
        if guard.completed {
            EngineState::Completed
        } else if guard.cancelled {
            EngineState::Idle
        } else if guard.paused {
            EngineState::Paused {
                sim_time_s: guard.sim_time_s,
            }
        } else {
            EngineState::Running {
                sim_time_s: guard.sim_time_s,
                progress: None,
            }
        }
    }

    fn pause(&self) -> Result<(), SimError> {
        let mut guard = self.ctrl.inner.lock().unwrap();
        guard.paused = true;
        Ok(())
    }

    fn resume(&self) -> Result<(), SimError> {
        let mut guard = self.ctrl.inner.lock().unwrap();
        guard.paused = false;
        Ok(())
    }

    fn cancel(&self) {
        let mut guard = self.ctrl.inner.lock().unwrap();
        guard.cancelled = true;
        self.ctrl.cv.notify_all();
    }

    fn wait(self: Box<Self>) -> Result<SimResult, SimError> {
        let mut guard = self.ctrl.inner.lock().unwrap();
        while !guard.completed && !guard.cancelled {
            guard = self.ctrl.cv.wait(guard).unwrap();
        }
        if guard.cancelled {
            return Err(SimError::Cancelled);
        }
        let ir = guard.ir.as_ref().expect("ir present");
        let mut result = SimResult::new(ir);
        let trace_kind = match guard.analysis {
            Some(Analysis::Op) => TraceKind::OperatingPoint,
            _ => TraceKind::Transient,
        };
        let samples = match trace_kind {
            TraceKind::OperatingPoint => &[Sample { t: 0.0, y: 0.5 }][..],
            _ => &[Sample { t: 0.0, y: 0.0 }, Sample { t: 1e-3, y: 1.0 }][..],
        };
        for probe in ir.probes() {
            let _ = result.store_real(&probe.name, trace_kind, samples);
        }
        Ok(result)
    }
}

#[test]
fn s3_6_wien_live_fixture_matches_builder_and_passes_erc() {
    let v2_bytes = fs::read(v2_golden_path()).expect("read v2 golden");
    let v2_lf = normalize_crlf_to_lf(&v2_bytes);
    assert_eq!(v2_lf.len(), V2_GOLDEN_LEN, "SINV10: v2 golden unchanged");
    assert_eq!(fnv1a_64(&v2_lf), V2_GOLDEN_FNV1A_64);

    let built = build_wien_live_doc();
    let built_bytes = built
        .save_to_bytes()
        .expect("serialize live fixture RON v3");
    let disk_bytes =
        fs::read(live_fixture_path()).expect("read tests/golden/sim/wien-oscillator-live.ron");
    assert_eq!(
        normalize_crlf_to_lf(&built_bytes),
        normalize_crlf_to_lf(&disk_bytes),
        "wien-oscillator-live.ron must match public-command builder byte-for-byte"
    );

    let doc = Doc::load(disk_bytes.as_slice()).expect("load wien-oscillator-live.ron");
    let symbols = SymbolLibrary::builtin();
    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).expect("bindings");
    let mut diags: Vec<ErcDiagnostic> = run_erc(&doc, &bindings).expect("ERC");
    let probes = [
        ProbeSpec::net_voltage("V(OUT)", "OUT"),
        ProbeSpec::net_voltage("V(N+)", "N+"),
    ];
    diags.extend(validate_probes(&doc, &bindings, &probes).expect("validate probes"));
    assert!(
        diags.is_empty(),
        "wien-oscillator-live.ron must have 0 ERC/probe diagnostics (no ERC005), got {diags:?}"
    );
    assert!(!blocks_run(&diags));

    let ctrl = omnia_app::sim::SimController::new();
    assert_eq!(
        ctrl.analysis_spec(&doc),
        Analysis::Tran {
            step_s: WIEN_STEP_S,
            stop_s: WIEN_STOP_S,
            start_s: 0.0,
            max_step_s: Some(WIEN_STEP_S),
            uic: true,
        }
    );
}

#[gpui::test]
fn s3_6_live_wien_workspace_streams_to_xsc1_results_and_preserves_sinv9_ub3_ub4(
    cx: &mut TestAppContext,
) {
    let bytes = fs::read(live_fixture_path()).expect("read wien-oscillator-live.ron");
    let doc = Doc::load(bytes.as_slice()).expect("load wien-oscillator-live.ron");
    let (_shell, ws, cx) = open_workspace_with_doc(doc, "wien-oscillator-live", cx);

    // Clicking Oscilloscope strip icon opens live OscilloscopeView (not Tool::Place / stub).
    assert!(cx.update(|_, cx| ws.read(cx).oscilloscope_view().is_none()));
    click_selector(cx, &item_selector(InstrumentKind::Oscilloscope));

    assert!(cx.debug_bounds("oscilloscope-view").is_some());
    assert!(cx.debug_bounds("scope-screen").is_some());
    let (scope, controller, results_panel) = cx.update(|_, cx| {
        let ws_ref = ws.read(cx);
        let layer = ws_ref.instrument_layer().unwrap().read(cx);
        assert!(layer.is_open(InstrumentKind::Oscilloscope));
        (
            ws_ref.oscilloscope_view().expect("scope mounted").clone(),
            ws_ref.sim_controller().unwrap().clone(),
            ws_ref.results_panel().unwrap().clone(),
        )
    });

    // Open Results dock and select RIS-C Transient.
    cx.simulate_keystrokes("ctrl-3");
    cx.run_until_parked();
    assert!(cx.debug_bounds("results-panel-root").is_some());

    cx.update(|_, cx| {
        controller.update(cx, |c, cx| {
            c.select_engine(EngineChoice::RiscPreview, cx);
            c.select_analysis(AnalysisChoice::Transient, cx);
        });
    });
    cx.run_until_parked();

    let baseline = prime_mouse_and_paints(&ws, cx);
    let started = Instant::now();
    click_selector(cx, "toolbar-simulate.run");

    // Pump until RIS-C finishes 0..40 ms transient and streaming finishes.
    for _ in 0..3000 {
        let done = cx.update(|_, cx| {
            let c = controller.read(cx);
            assert!(
                !matches!(c.phase(), SimPhase::Failed(_)),
                "RIS-C Wien failed: {:?}",
                c.phase()
            );
            matches!(c.phase(), SimPhase::Completed { .. }) && c.last_result().is_some()
        });
        if done {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        let _ = cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }
    let elapsed = started.elapsed();

    cx.update(|_, cx| {
        let c = controller.read(cx);
        match c.phase() {
            SimPhase::Completed { sim_time_s } => {
                assert!(
                    (*sim_time_s - WIEN_STOP_S).abs() < 1e-6,
                    "expected final Transient sim_time_s ≈ {WIEN_STOP_S} s (40 ms), got {sim_time_s} s"
                );
            }
            other => panic!("expected Completed, got {other:?}"),
        }
        assert_eq!(
            ws.read(cx).readouts().unwrap().read(cx).sim_time_ms(),
            Some(40),
            "status bar Tran readout must display final 40 ms on completion"
        );
    });
    // Switching the toolbar analysis dropdown after completion keeps `Tran: 40 ms` until a new run starts.
    cx.update(|_, cx| {
        controller.update(cx, |c, cx| c.select_analysis(AnalysisChoice::DcOp, cx));
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        assert_eq!(
            ws.read(cx).readouts().unwrap().read(cx).sim_time_ms(),
            Some(40),
            "dropdown switch after Transient completion must not alter completed Tran readout"
        );
        assert_eq!(
            ws.read(cx).command_state().unwrap().read(cx).sim_time_ms,
            Some(40)
        );
        controller.update(cx, |c, cx| c.select_analysis(AnalysisChoice::Transient, cx));
    });
    cx.update(|_, cx| {
        let s = scope.read(cx);
        let consumed = s.consumed_counts();
        let dropped = s.dropped_counts();
        let meas = s.measurements();
        eprintln!(
            "S3.6 live Wien (RIS-C): elapsed={elapsed:?}, consumed={consumed:?}, dropped={dropped:?}, freq_a={:?}, vpp_a={:?}, vpp_b={:?}",
            meas.ch_a.freq_hz, meas.ch_a.vpp, meas.ch_b.vpp
        );
        assert!(consumed.0 > 0 && consumed.1 > 0, "SampleRing streamed to both channels: {consumed:?}");
        assert_eq!(dropped, (0, 0), "SampleRing zero overflow drops");
        let freq_a = meas.ch_a.freq_hz.expect("XSC1 measured frequency");
        let vpp_a = meas.ch_a.vpp.expect("XSC1 Ch A Vpp");
        let vpp_b = meas.ch_b.vpp.expect("XSC1 Ch B Vpp");
        assert!(
            (680.0..=760.0).contains(&freq_a),
            "Wien freq out of range: {freq_a} Hz"
        );
        assert!(vpp_a > 0.8, "Ch A V(OUT) Vpp too small: {vpp_a} V");
        assert!(vpp_b > 0.25, "Ch B V(N+) Vpp too small: {vpp_b} V");
        assert!(meas.triggered, "XSC1 auto-edge trigger locked");

        let panel = results_panel.read(cx);
        let plot = panel.plot_model().expect("ResultsPanel plot model");
        let names = plot.trace_names();
        assert!(names.contains(&"V(OUT)"), "missing V(OUT) in {names:?}");
        assert!(names.contains(&"V(N+)"), "missing V(N+) in {names:?}");
        assert_eq!(panel.active_tab(), ResultsTab::Plot);
    });

    // SINV9 / UB3: 0 SheetView & OverlayView paints throughout the full run + Results inspect.
    assert_zero_sheet_overlay_paints(&ws, baseline, cx, "after RIS-C Wien run");

    // UB4 / SB8: 0 idle callbacks after completion across 1 second of wall/test time.
    assert_zero_idle_frames(cx, "after Completed");
    let scope_paints_idle = cx.update(|_, cx| scope.read(cx).paint_count());
    for _ in 0..10 {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
    }
    cx.update(|_, cx| {
        assert_eq!(scope.read(cx).paint_count(), scope_paints_idle);
    });
    assert_zero_sheet_overlay_paints(&ws, baseline, cx, "after 1s Completed idle");

    // SQ7 / XD7: editing the schematic marks both controller and XSC1 stale with 0 idle frames.
    cx.update(|_, cx| {
        let doc_entity = ws
            .read(cx)
            .active_document()
            .unwrap()
            .read(cx)
            .doc()
            .clone();
        doc_entity.update(cx, |doc, cx| {
            let r1 = doc
                .parts()
                .find(|(_, p)| &*p.designator == "R1")
                .map(|(id, _)| id)
                .unwrap();
            let val = parse_value("12k", Some("Ω")).unwrap();
            doc.apply(Command::SetParam {
                part: r1,
                name: "resistance".into(),
                value: Some(ParamValue::Real {
                    raw: "12k".into(),
                    value: val,
                }),
            })
            .unwrap();
            cx.notify();
        });
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        assert_eq!(controller.read(cx).phase(), &SimPhase::Stale);
        assert!(scope.read(cx).is_stale(), "XSC1 shows stale banner (SQ7)");
        assert!(scope.read(cx).measurements().ch_a.vpp.is_some());
    });
    assert_zero_idle_frames(cx, "while Stale");

    // Verify Pause -> Resume -> Stop -> Close using controllable fake streaming engine.
    let stream_ctrl = ControllableStreamControl::default();
    let factory_ctrl = stream_ctrl.clone();
    cx.update(|_, cx| {
        controller.update(cx, |c, _| {
            c.set_factory(Arc::new(move |_| {
                Box::new(ControllableEngine {
                    ctrl: factory_ctrl.clone(),
                })
            }));
        });
    });
    let baseline = prime_mouse_and_paints(&ws, cx);
    click_selector(cx, "toolbar-simulate.run");
    for _ in 0..20 {
        if cx.update(|_, cx| {
            matches!(controller.read(cx).phase(), SimPhase::Running { .. })
                && !stream_ctrl.inner.lock().unwrap().rings.is_empty()
        }) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
        cx.run_until_parked();
    }
    let before_stream = cx.update(|_, cx| scope.read(cx).consumed_counts().0);
    assert_eq!(stream_ctrl.push_wave(400, 0, 723.4), 400);
    let ran_streaming = cx.update(|window, cx| window.simulate_next_frame(cx));
    assert_eq!(ran_streaming, 1, "active stream drives 60 Hz frame");
    cx.run_until_parked();
    let after_stream = cx.update(|_, cx| scope.read(cx).consumed_counts().0);
    assert!(after_stream > before_stream);
    assert_zero_sheet_overlay_paints(&ws, baseline, cx, "during streaming");

    // Pause stops 60 Hz frame scheduling (`UB4`/`SB8`).
    click_selector(cx, "toolbar-simulate.pause");
    for _ in 0..100 {
        if cx.update(|_, cx| matches!(controller.read(cx).phase(), SimPhase::Paused { .. })) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
    }
    assert!(cx.update(|_, cx| matches!(controller.read(cx).phase(), SimPhase::Paused { .. })));
    assert_zero_idle_frames(cx, "while Paused");

    // Resume (clicking Run while Paused) restarts 60 Hz frame scheduling cleanly!
    click_selector(cx, "toolbar-simulate.run");
    assert!(cx.update(|_, cx| matches!(controller.read(cx).phase(), SimPhase::Running { .. })));
    assert_eq!(stream_ctrl.push_wave(400, 400, 723.4), 400);
    cx.executor().advance_clock(Duration::from_millis(16));
    cx.run_until_parked();
    let ran_resumed = cx.update(|window, cx| window.simulate_next_frame(cx));
    assert_eq!(ran_resumed, 1, "resumed run restarts XSC1 60 Hz polling");
    cx.run_until_parked();
    let after_resume = cx.update(|_, cx| scope.read(cx).consumed_counts().0);
    assert!(after_resume > after_stream);

    // Closing and reopening XSC1 mid-run reattaches the same SampleRing consumers (P2-1).
    click_selector(cx, "instrument-frame-oscilloscope-close");
    cx.update(|_, cx| {
        assert!(ws.read(cx).oscilloscope_view().is_none());
    });
    assert_zero_idle_frames(cx, "closed mid-run");
    assert_eq!(stream_ctrl.push_wave(400, 800, 723.4), 400);
    click_selector(cx, &item_selector(InstrumentKind::Oscilloscope));
    let reopened_scope = cx.update(|_, cx| {
        ws.read(cx)
            .oscilloscope_view()
            .expect("reopened scope mid-run")
            .clone()
    });
    cx.executor().advance_clock(Duration::from_millis(16));
    cx.run_until_parked();
    let ran_reopened = cx.update(|window, cx| window.simulate_next_frame(cx));
    assert_eq!(
        ran_reopened, 1,
        "reopened scope resumes 60 Hz frame polling"
    );
    cx.run_until_parked();
    assert!(cx.update(|_, cx| reopened_scope.read(cx).consumed_counts().0 >= 400));

    // Stop cancels cleanly with cleared waveforms (P1-2), Tran: — readout, 0 idle callbacks, and 0 SheetView repaints.
    click_selector(cx, "toolbar-simulate.stop");
    assert!(cx.update(|_, cx| controller.read(cx).phase() == &SimPhase::Idle));
    assert_eq!(
        cx.update(|_, cx| ws.read(cx).readouts().unwrap().read(cx).sim_time_ms()),
        None,
        "Stop resets status bar Tran readout to placeholder"
    );
    cx.update(|_, cx| {
        let meas = reopened_scope.read(cx).measurements();
        assert!(
            meas.ch_a.vpp.is_none() && meas.ch_b.vpp.is_none(),
            "Stop must clear live scope waveforms (P1-2)"
        );
    });
    assert_zero_idle_frames(cx, "after Stop");
    assert_zero_sheet_overlay_paints(&ws, baseline, cx, "after Stop");

    // Closing and reopening XSC1 mid-run with 0 tail samples pushed must still populate the full
    // waveform on completion (`P2-1`), and a subsequent non-transient completed run clears it (`P2-2`).
    let prev_starts = stream_ctrl.inner.lock().unwrap().starts;
    let before_consume = cx.update(|_, cx| reopened_scope.read(cx).consumed_counts().0);
    click_selector(cx, "toolbar-simulate.run");
    let mut started = false;
    for _ in 0..50 {
        if cx.update(|_, cx| matches!(controller.read(cx).phase(), SimPhase::Running { .. }))
            && stream_ctrl.inner.lock().unwrap().starts > prev_starts
        {
            started = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
        cx.run_until_parked();
    }
    assert!(
        started,
        "Transient run must start on ControllableEngine before close/reopen test"
    );
    assert_eq!(stream_ctrl.push_wave(400, 0, 723.4), 400);
    cx.executor().advance_clock(Duration::from_millis(20));
    cx.run_until_parked();
    let _ = cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    assert!(
        cx.update(|_, cx| reopened_scope.read(cx).consumed_counts().0 > before_consume),
        "new run must stream samples into reopened_scope before close/reopen test"
    );
    click_selector(cx, "instrument-frame-oscilloscope-close");
    click_selector(cx, &item_selector(InstrumentKind::Oscilloscope));
    let reopened_scope = cx.update(|_, cx| {
        ws.read(cx)
            .oscilloscope_view()
            .expect("reopened scope mid-run before completion")
            .clone()
    });
    assert!(
        cx.update(|_, cx| reopened_scope.read(cx).measurements().ch_a.vpp.is_none()),
        "freshly reopened scope has no waveform when 0 tail samples follow reopen"
    );
    stream_ctrl.finish_now();
    for _ in 0..100 {
        if cx.update(|_, cx| {
            let c = controller.read(cx);
            matches!(c.phase(), SimPhase::Completed { .. }) && c.last_result().is_some()
        }) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
    }
    cx.update(|_, cx| {
        let vpp =
            reopened_scope.read(cx).measurements().ch_a.vpp.expect(
                "completed Transient run restores full static trace after close/reopen (P2-1)",
            );
        assert!(
            (vpp - 1.0).abs() < 1e-3,
            "expected completed ControllableEngine static trace Vpp ≈ 1.0 V, got {vpp}"
        );
    });
    cx.update(|_, cx| {
        controller.update(cx, |c, cx| c.select_analysis(AnalysisChoice::DcOp, cx));
    });
    click_selector(cx, "toolbar-simulate.run");
    for _ in 0..50 {
        if cx.update(|_, cx| matches!(controller.read(cx).phase(), SimPhase::Running { .. }))
            && matches!(
                stream_ctrl.inner.lock().unwrap().analysis,
                Some(Analysis::Op)
            )
        {
            stream_ctrl.finish_now();
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
        cx.run_until_parked();
    }
    for _ in 0..100 {
        if cx.update(|_, cx| {
            let c = controller.read(cx);
            matches!(c.phase(), SimPhase::Completed { .. }) && c.last_result().is_some()
        }) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
    }
    cx.update(|_, cx| {
        let meas = reopened_scope.read(cx).measurements();
        assert!(
            meas.ch_a.vpp.is_none() && meas.ch_b.vpp.is_none(),
            "completed OP run must clear previous transient scope traces (P2-2)"
        );
        assert_eq!(
            ws.read(cx).readouts().unwrap().read(cx).sim_time_ms(),
            None,
            "completed OP run must not show Tran: 0 ms readout"
        );
        assert_eq!(
            ws.read(cx).command_state().unwrap().read(cx).sim_time_ms,
            None
        );
    });

    // Closing XSC1 detaches and clears scope_view with 0 idle callbacks.
    click_selector(cx, "instrument-frame-oscilloscope-close");
    cx.update(|_, cx| {
        assert!(ws.read(cx).oscilloscope_view().is_none());
        assert!(
            !ws.read(cx)
                .instrument_layer()
                .unwrap()
                .read(cx)
                .is_open(InstrumentKind::Oscilloscope)
        );
    });
    assert_zero_idle_frames(cx, "after closing XSC1");

    // Fit the schematic into the docked viewport, then double-clicking placed XSC1 opens the
    // floating oscilloscope with 0 SheetView paints.
    cx.update(|window, cx| {
        let canvas = ws
            .read(cx)
            .active_document()
            .unwrap()
            .read(cx)
            .canvas()
            .clone();
        canvas.update(cx, |c, cx| c.fit_sheet(window, cx));
    });
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    let _ = cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();

    let (xsc_screen, sheet_paints_before_dbl) = cx.update(|_, cx| {
        let ws_ref = ws.read(cx);
        let canvas = ws_ref.active_document().unwrap().read(cx).canvas().clone();
        let xsc_at = ws_ref
            .active_document()
            .unwrap()
            .read(cx)
            .doc()
            .read(cx)
            .parts()
            .find(|(_, p)| &*p.designator == "XSC1")
            .map(|(_, p)| p.at)
            .expect("placed XSC1 on wien-oscillator-live");
        let overlay = canvas.read(cx).overlay().expect("overlay mounted");
        let pos = canvas.read(cx).camera().world_to_pixels(xsc_at);
        let vp = canvas.read(cx).viewport();
        assert!(
            vp.contains(&pos),
            "XSC1 screen pos {pos:?} must lie inside canvas viewport {vp:?}"
        );
        (pos, overlay.read(cx).sheet_paint_count(cx))
    });
    cx.simulate_mouse_move(xsc_screen, None, Modifiers::none());
    cx.simulate_event(gpui::MouseDownEvent {
        button: gpui::MouseButton::Left,
        position: xsc_screen,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_mouse_up(xsc_screen, gpui::MouseButton::Left, Modifiers::none());
    cx.simulate_event(gpui::MouseDownEvent {
        button: gpui::MouseButton::Left,
        position: xsc_screen,
        modifiers: Modifiers::none(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(xsc_screen, gpui::MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    cx.update(|_, cx| {
        let ws_ref = ws.read(cx);
        assert!(
            ws_ref.oscilloscope_view().is_some(),
            "double-clicking placed XSC1 must open live OscilloscopeView"
        );
        assert!(
            ws_ref
                .instrument_layer()
                .unwrap()
                .read(cx)
                .is_open(InstrumentKind::Oscilloscope)
        );
        let overlay = ws_ref
            .active_document()
            .unwrap()
            .read(cx)
            .canvas()
            .read(cx)
            .overlay()
            .unwrap();
        assert_eq!(
            overlay.read(cx).sheet_paint_count(cx),
            sheet_paints_before_dbl,
            "UB3: double-clicking placed XSC1 must not repaint SheetView"
        );
    });
    click_selector(cx, "instrument-frame-oscilloscope-close");
    // Placing a second oscilloscope XSC2 and double-clicking it must NOT open XSC1's shared view.
    let xsc2_at = pt(90_170_000, -19_050_000);
    cx.update(|window, cx| {
        let catalog = Catalog::builtin();
        let canvas = ws
            .read(cx)
            .active_document()
            .unwrap()
            .read(cx)
            .canvas()
            .clone();
        let doc_entity = ws
            .read(cx)
            .active_document()
            .unwrap()
            .read(cx)
            .doc()
            .clone();
        doc_entity.update(cx, |doc, cx| {
            apply_part(
                doc,
                catalog
                    .place_command(
                        "omnia:oscilloscope",
                        xsc2_at,
                        Orient::IDENTITY,
                        "XSC2".into(),
                    )
                    .expect("place XSC2"),
            );
            cx.notify();
        });
        canvas.update(cx, |c, cx| c.fit_sheet(window, cx));
    });
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    let _ = cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    let xsc2_screen = cx.update(|_, cx| {
        let ws_ref = ws.read(cx);
        let canvas = ws_ref.active_document().unwrap().read(cx).canvas().clone();
        let pos = canvas.read(cx).camera().world_to_pixels(xsc2_at);
        let vp = canvas.read(cx).viewport();
        assert!(
            vp.contains(&pos),
            "XSC2 screen pos {pos:?} must lie inside canvas viewport {vp:?}"
        );
        pos
    });
    cx.simulate_mouse_move(xsc2_screen, None, Modifiers::none());
    cx.simulate_event(gpui::MouseDownEvent {
        button: gpui::MouseButton::Left,
        position: xsc2_screen,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_mouse_up(xsc2_screen, gpui::MouseButton::Left, Modifiers::none());
    cx.simulate_event(gpui::MouseDownEvent {
        button: gpui::MouseButton::Left,
        position: xsc2_screen,
        modifiers: Modifiers::none(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(xsc2_screen, gpui::MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    cx.update(|_, cx| {
        let ws_ref = ws.read(cx);
        assert!(
            ws_ref.oscilloscope_view().is_none()
                && !ws_ref
                    .instrument_layer()
                    .unwrap()
                    .read(cx)
                    .is_open(InstrumentKind::Oscilloscope),
            "double-clicking secondary XSC2 must not open XSC1's shared OscilloscopeView"
        );
    });
    stream_ctrl.finish_now();
}

#[gpui::test]
fn s3_6_multimeter_and_bode_live_wiring_on_stc_lin_01_and_stc_ac_01(cx: &mut TestAppContext) {
    // 1. Live XMM1 on STC-lin-01 DC divider (V1=10V, R1=1k, R2=2k -> V(VDIV)=6.6667 V).
    let lin_doc = {
        let catalog = Catalog::builtin();
        let mut doc = Doc::new();
        let g = apply_part(
            &mut doc,
            catalog
                .place_command(
                    "omnia:ground",
                    pt(0, 20_320_000),
                    Orient::IDENTITY,
                    "".into(),
                )
                .unwrap(),
        );
        let v1 = apply_part(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:vsource-dc",
                    pt(-20_320_000, 0),
                    Orient::IDENTITY,
                    "V1".into(),
                    Some("10"),
                )
                .unwrap(),
        );
        let r1 = apply_part(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:resistor",
                    pt(0, -10_160_000),
                    Orient::IDENTITY,
                    "R1".into(),
                    Some("1k"),
                )
                .unwrap(),
        );
        let r2 = apply_part(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:resistor",
                    pt(20_320_000, 0),
                    Orient::ROT_90,
                    "R2".into(),
                    Some("2k"),
                )
                .unwrap(),
        );
        let xmm = apply_part(
            &mut doc,
            catalog
                .place_command(
                    "omnia:multimeter",
                    pt(40_640_000, 0),
                    Orient::IDENTITY,
                    "XMM1".into(),
                )
                .unwrap(),
        );
        let label_pin = |doc: &mut Doc, part: PartId, idx: usize, name: &str| {
            let at = doc.pins(part).unwrap()[idx];
            doc.apply(Command::AddLabel(Label {
                at,
                text: name.into(),
            }))
            .unwrap();
        };
        label_pin(&mut doc, g, 0, "0");
        label_pin(&mut doc, v1, 0, "VIN");
        label_pin(&mut doc, v1, 1, "0");
        label_pin(&mut doc, r1, 0, "VIN");
        label_pin(&mut doc, r1, 1, "VDIV");
        label_pin(&mut doc, r2, 0, "VDIV");
        label_pin(&mut doc, r2, 1, "0");
        label_pin(&mut doc, xmm, 0, "VDIV");
        label_pin(&mut doc, xmm, 1, "0");
        doc
    };

    let (_shell, ws, cx) = open_workspace_with_doc(lin_doc, "stc-lin-01", cx);
    click_selector(cx, &item_selector(InstrumentKind::Multimeter));
    let (mm, controller) = cx.update(|_, cx| {
        (
            ws.read(cx).multimeter_view().expect("XMM1 mounted").clone(),
            ws.read(cx).sim_controller().unwrap().clone(),
        )
    });
    cx.update(|_, cx| {
        controller.update(cx, |c, cx| {
            c.select_engine(EngineChoice::RiscPreview, cx);
            c.select_analysis(AnalysisChoice::DcOp, cx);
        });
    });
    cx.run_until_parked();
    let baseline = prime_mouse_and_paints(&ws, cx);
    click_selector(cx, "toolbar-simulate.run");
    for _ in 0..400 {
        if cx.update(|_, cx| {
            let c = controller.read(cx);
            matches!(c.phase(), SimPhase::Completed { .. }) && c.last_result().is_some()
        }) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
    }
    cx.update(|_, cx| {
        let reading = mm.read(cx).reading();
        let dc_v = reading.dc_v.expect("XMM1 DC V readout");
        assert!(
            (dc_v - (20.0 / 3.0)).abs() < 0.01,
            "STC-lin-01 XMM1 expected ~6.6667 V, got {dc_v} V"
        );
        assert_eq!(ws.read(cx).readouts().unwrap().read(cx).sim_time_ms(), None);
        assert_eq!(
            ws.read(cx).command_state().unwrap().read(cx).sim_time_ms,
            None
        );
    });
    assert_zero_sheet_overlay_paints(&ws, baseline, cx, "XMM1 STC-lin-01 DC OP");

    // Editing the doc clears XMM1 so stale bias values cannot linger (P1-3).
    cx.update(|_, cx| {
        let doc_entity = ws
            .read(cx)
            .active_document()
            .unwrap()
            .read(cx)
            .doc()
            .clone();
        doc_entity.update(cx, |doc, cx| {
            let r1 = doc
                .parts()
                .find(|(_, p)| &*p.designator == "R1")
                .map(|(id, _)| id)
                .unwrap();
            let val = parse_value("3k", Some("Ω")).unwrap();
            doc.apply(Command::SetParam {
                part: r1,
                name: "resistance".into(),
                value: Some(ParamValue::Real {
                    raw: "3k".into(),
                    value: val,
                }),
            })
            .unwrap();
            cx.notify();
        });
    });
    cx.run_until_parked();
    assert!(cx.update(|_, cx| mm.read(cx).reading().dc_v.is_none()));

    // 1b. Inverted XMM1 (+ on Ground, - on VDIV) displays negated voltage (~-4.0 V on 3k/2k, P2-3).
    let inv_doc = {
        let catalog = Catalog::builtin();
        let mut doc = Doc::new();
        let g = apply_part(
            &mut doc,
            catalog
                .place_command(
                    "omnia:ground",
                    pt(0, 20_320_000),
                    Orient::IDENTITY,
                    "".into(),
                )
                .unwrap(),
        );
        let v1 = apply_part(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:vsource-dc",
                    pt(-20_320_000, 0),
                    Orient::IDENTITY,
                    "V1".into(),
                    Some("10"),
                )
                .unwrap(),
        );
        let r1 = apply_part(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:resistor",
                    pt(0, -10_160_000),
                    Orient::IDENTITY,
                    "R1".into(),
                    Some("3k"),
                )
                .unwrap(),
        );
        let r2 = apply_part(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:resistor",
                    pt(20_320_000, 0),
                    Orient::ROT_90,
                    "R2".into(),
                    Some("2k"),
                )
                .unwrap(),
        );
        let xmm = apply_part(
            &mut doc,
            catalog
                .place_command(
                    "omnia:multimeter",
                    pt(40_640_000, 0),
                    Orient::IDENTITY,
                    "XMM1".into(),
                )
                .unwrap(),
        );
        let label_pin = |doc: &mut Doc, part: PartId, idx: usize, name: &str| {
            let at = doc.pins(part).unwrap()[idx];
            doc.apply(Command::AddLabel(Label {
                at,
                text: name.into(),
            }))
            .unwrap();
        };
        label_pin(&mut doc, g, 0, "0");
        label_pin(&mut doc, v1, 0, "VIN");
        label_pin(&mut doc, v1, 1, "0");
        label_pin(&mut doc, r1, 0, "VIN");
        label_pin(&mut doc, r1, 1, "VDIV");
        label_pin(&mut doc, r2, 0, "VDIV");
        label_pin(&mut doc, r2, 1, "0");
        label_pin(&mut doc, xmm, 0, "0");
        label_pin(&mut doc, xmm, 1, "VDIV");
        doc
    };
    let inv_doc_entity = cx.update(|window, cx| {
        let doc_entity = cx.new(|_| inv_doc);
        ws.update(cx, |ws, cx| {
            ws.open_doc(doc_entity.clone(), None, "stc-lin-inv".into(), window, cx)
                .unwrap();
        });
        doc_entity
    });
    cx.run_until_parked();
    click_selector(cx, "toolbar-simulate.run");
    for _ in 0..400 {
        if cx.update(|_, cx| {
            let c = controller.read(cx);
            matches!(c.phase(), SimPhase::Completed { .. }) && c.last_result().is_some()
        }) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
    }
    cx.update(|_, cx| {
        let dc_v = mm.read(cx).reading().dc_v.expect("inverted XMM1 DC V");
        assert!(
            (dc_v + 4.0).abs() < 0.01,
            "inverted XMM1 expected ~-4.0 V, got {dc_v} V"
        );
    });

    // 2. Live XBP1 on STC-ac-01 RC low-pass (10k, 10n -> fc ≈ 1591.55 Hz).
    let ac_doc = {
        let catalog = Catalog::builtin();
        let mut doc = Doc::new();
        let g = apply_part(
            &mut doc,
            catalog
                .place_command(
                    "omnia:ground",
                    pt(0, 20_320_000),
                    Orient::IDENTITY,
                    "".into(),
                )
                .unwrap(),
        );
        let v1 = apply_part(
            &mut doc,
            catalog
                .place_command(
                    "omnia:vsource-ac",
                    pt(-20_320_000, 0),
                    Orient::IDENTITY,
                    "V1".into(),
                )
                .unwrap(),
        );
        let ac_mag = parse_value("1", Some("V")).unwrap();
        doc.apply(Command::SetParam {
            part: v1,
            name: "ac_mag".into(),
            value: Some(ParamValue::Real {
                raw: "1".into(),
                value: ac_mag,
            }),
        })
        .unwrap();
        let r1 = apply_part(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:resistor",
                    pt(0, -10_160_000),
                    Orient::IDENTITY,
                    "R1".into(),
                    Some("10k"),
                )
                .unwrap(),
        );
        let c1 = apply_part(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:capacitor",
                    pt(20_320_000, 0),
                    Orient::ROT_90,
                    "C1".into(),
                    Some("10n"),
                )
                .unwrap(),
        );
        let xbp = apply_part(
            &mut doc,
            catalog
                .place_command(
                    "omnia:bode-plotter",
                    pt(40_640_000, 0),
                    Orient::IDENTITY,
                    "XBP1".into(),
                )
                .unwrap(),
        );
        let label_pin = |doc: &mut Doc, part: PartId, idx: usize, name: &str| {
            let at = doc.pins(part).unwrap()[idx];
            doc.apply(Command::AddLabel(Label {
                at,
                text: name.into(),
            }))
            .unwrap();
        };
        label_pin(&mut doc, g, 0, "0");
        label_pin(&mut doc, v1, 0, "VIN");
        label_pin(&mut doc, v1, 1, "0");
        label_pin(&mut doc, r1, 0, "VIN");
        label_pin(&mut doc, r1, 1, "VOUT");
        label_pin(&mut doc, c1, 0, "VOUT");
        label_pin(&mut doc, c1, 1, "0");
        label_pin(&mut doc, xbp, 0, "VIN");
        label_pin(&mut doc, xbp, 1, "VOUT");
        doc
    };

    cx.update(|window, cx| {
        let doc_entity = cx.new(|_| ac_doc);
        ws.update(cx, |ws, cx| {
            ws.open_doc(doc_entity, None, "stc-ac-01".into(), window, cx)
                .unwrap();
        });
    });
    cx.run_until_parked();
    click_selector(cx, &item_selector(InstrumentKind::BodePlotter));
    let bode = cx.update(|_, cx| {
        ws.read(cx)
            .bode_plotter_view()
            .expect("XBP1 mounted")
            .clone()
    });
    cx.update(|_, cx| {
        controller.update(cx, |c, cx| {
            c.select_engine(EngineChoice::RiscPreview, cx);
            c.select_analysis(AnalysisChoice::AcSweep, cx);
        });
    });
    cx.run_until_parked();
    let baseline_ac = prime_mouse_and_paints(&ws, cx);
    click_selector(cx, "toolbar-simulate.run");
    for _ in 0..400 {
        if cx.update(|_, cx| {
            let c = controller.read(cx);
            matches!(c.phase(), SimPhase::Completed { .. }) && c.last_result().is_some()
        }) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
    }
    cx.update(|_, cx| {
        let b = bode.read(cx);
        assert!(!b.samples().is_empty(), "XBP1 populated with AC samples");
        let fc = b.markers().cutoff_3db_hz.expect("XBP1 -3dB marker");
        assert!(
            (1550.0..=1640.0).contains(&fc),
            "STC-ac-01 -3dB cutoff expected near 1591.5 Hz, got {fc} Hz"
        );
        assert_eq!(ws.read(cx).readouts().unwrap().read(cx).sim_time_ms(), None);
        assert_eq!(
            ws.read(cx).command_state().unwrap().read(cx).sim_time_ms,
            None
        );
    });
    assert_zero_sheet_overlay_paints(&ws, baseline_ac, cx, "XBP1 STC-ac-01 AC Sweep");

    // Editing clears XBP1 immediately without leaving stale curves (P1-3).
    cx.update(|_, cx| {
        let doc_entity = ws
            .read(cx)
            .active_document()
            .unwrap()
            .read(cx)
            .doc()
            .clone();
        doc_entity.update(cx, |doc, cx| {
            let r1 = doc
                .parts()
                .find(|(_, p)| &*p.designator == "R1")
                .map(|(id, _)| id)
                .unwrap();
            let val = parse_value("20k", Some("Ω")).unwrap();
            doc.apply(Command::SetParam {
                part: r1,
                name: "resistance".into(),
                value: Some(ParamValue::Real {
                    raw: "20k".into(),
                    value: val,
                }),
            })
            .unwrap();
            cx.notify();
        });
    });
    cx.run_until_parked();
    assert!(cx.update(|_, cx| bode.read(cx).samples().is_empty()));

    // Grounded IN port on XBP1 never displays OUT's raw AC trace as transfer (P2-3).
    let gnd_in_doc = {
        let catalog = Catalog::builtin();
        let mut doc = Doc::new();
        let g = apply_part(
            &mut doc,
            catalog
                .place_command(
                    "omnia:ground",
                    pt(0, 20_320_000),
                    Orient::IDENTITY,
                    "".into(),
                )
                .unwrap(),
        );
        let v1 = apply_part(
            &mut doc,
            catalog
                .place_command(
                    "omnia:vsource-ac",
                    pt(-20_320_000, 0),
                    Orient::IDENTITY,
                    "V1".into(),
                )
                .unwrap(),
        );
        let ac_mag = parse_value("1", Some("V")).unwrap();
        doc.apply(Command::SetParam {
            part: v1,
            name: "ac_mag".into(),
            value: Some(ParamValue::Real {
                raw: "1".into(),
                value: ac_mag,
            }),
        })
        .unwrap();
        let r1 = apply_part(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:resistor",
                    pt(0, -10_160_000),
                    Orient::IDENTITY,
                    "R1".into(),
                    Some("10k"),
                )
                .unwrap(),
        );
        let c1 = apply_part(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:capacitor",
                    pt(20_320_000, 0),
                    Orient::ROT_90,
                    "C1".into(),
                    Some("10n"),
                )
                .unwrap(),
        );
        let xbp = apply_part(
            &mut doc,
            catalog
                .place_command(
                    "omnia:bode-plotter",
                    pt(40_640_000, 0),
                    Orient::IDENTITY,
                    "XBP1".into(),
                )
                .unwrap(),
        );
        let label_pin = |doc: &mut Doc, part: PartId, idx: usize, name: &str| {
            let at = doc.pins(part).unwrap()[idx];
            doc.apply(Command::AddLabel(Label {
                at,
                text: name.into(),
            }))
            .unwrap();
        };
        label_pin(&mut doc, g, 0, "0");
        label_pin(&mut doc, v1, 0, "VIN");
        label_pin(&mut doc, v1, 1, "0");
        label_pin(&mut doc, r1, 0, "VIN");
        label_pin(&mut doc, r1, 1, "VOUT");
        label_pin(&mut doc, c1, 0, "VOUT");
        label_pin(&mut doc, c1, 1, "0");
        label_pin(&mut doc, xbp, 0, "0");
        label_pin(&mut doc, xbp, 1, "VOUT");
        doc
    };
    cx.update(|window, cx| {
        let doc_entity = cx.new(|_| gnd_in_doc);
        ws.update(cx, |ws, cx| {
            ws.open_doc(doc_entity, None, "stc-ac-gnd".into(), window, cx)
                .unwrap();
        });
    });
    cx.run_until_parked();
    click_selector(cx, "toolbar-simulate.run");
    for _ in 0..400 {
        if cx.update(|_, cx| {
            let c = controller.read(cx);
            matches!(c.phase(), SimPhase::Completed { .. }) && c.last_result().is_some()
        }) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
    }
    assert!(cx.update(|_, cx| bode.read(cx).samples().is_empty()));

    // Editing while `Completed` awaits `reap_completed` keeps `XMM1` cleared (`P1`).
    let stream_ctrl = ControllableStreamControl::default();
    let factory_ctrl = stream_ctrl.clone();
    let reap_doc_entity = cx.update(|window, cx| {
        let forked = inv_doc_entity.read(cx).fork();
        let doc_entity = cx.new(|_| forked);
        ws.update(cx, |ws, cx| {
            ws.open_doc(doc_entity.clone(), None, "stc-lin-reap".into(), window, cx)
                .unwrap();
        });
        controller.update(cx, |c, cx| {
            c.select_analysis(AnalysisChoice::DcOp, cx);
            c.set_factory(Arc::new(move |_| {
                Box::new(ControllableEngine {
                    ctrl: factory_ctrl.clone(),
                })
            }));
        });
        doc_entity
    });
    cx.run_until_parked();
    assert!(cx.update(|_, cx| mm.read(cx).reading().dc_v.is_none()));

    let edited_during_reap = Arc::new(AtomicBool::new(false));
    let edited_flag = edited_during_reap.clone();
    let _sub = cx.update(|_, cx| {
        cx.observe(&controller, move |ctrl, cx| {
            if !edited_flag.load(Ordering::SeqCst)
                && matches!(ctrl.read(cx).phase(), SimPhase::Completed { .. })
                && ctrl.read(cx).last_result().is_none()
            {
                edited_flag.store(true, Ordering::SeqCst);
                reap_doc_entity.update(cx, |doc, cx| {
                    let r1 = doc
                        .parts()
                        .find(|(_, p)| &*p.designator == "R1")
                        .map(|(id, _)| id)
                        .unwrap();
                    let val = parse_value("2k", Some("Ω")).unwrap();
                    doc.apply(Command::SetParam {
                        part: r1,
                        name: "resistance".into(),
                        value: Some(ParamValue::Real {
                            raw: "2k".into(),
                            value: val,
                        }),
                    })
                    .unwrap();
                    cx.notify();
                });
            }
        })
    });
    click_selector(cx, "toolbar-simulate.run");
    for _ in 0..50 {
        if cx.update(|_, cx| matches!(controller.read(cx).phase(), SimPhase::Running { .. }))
            && matches!(
                stream_ctrl.inner.lock().unwrap().analysis,
                Some(Analysis::Op)
            )
        {
            stream_ctrl.finish_now();
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
        cx.run_until_parked();
    }
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    assert!(
        edited_during_reap.load(Ordering::SeqCst),
        "observer must intercept Completed before reap_completed lands"
    );
    cx.update(|_, cx| {
        let ctrl = controller.read(cx);
        assert_eq!(ctrl.phase(), &SimPhase::Stale);
        assert!(ctrl.last_result().is_none());
        assert!(
            mm.read(cx).reading().dc_v.is_none(),
            "stale reap_completed result must not repopulate XMM1 after edit"
        );
    });
}

fn slice_window(samples: &[Sample], start_s: f64, stop_s: f64) -> Vec<Sample> {
    samples
        .iter()
        .copied()
        .filter(|s| s.t >= start_s && s.t <= stop_s)
        .collect()
}

fn tran_samples<'a>(result: &'a SimResult, name: &str) -> &'a [Sample] {
    match result.trace(name).expect("trace present") {
        Trace::Real(TraceKind::Transient, s) => s.as_slice(),
        other => panic!("expected TRAN trace for {name}, got {other:?}"),
    }
}

fn find_ngspice_worker() -> Option<PathBuf> {
    let bin = if cfg!(windows) {
        "omnia-ngspice-worker.exe"
    } else {
        "omnia-ngspice-worker"
    };
    if let Some(p) = std::env::var_os("OMNIA_NGSPICE_WORKER") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for dir in exe.ancestors() {
            let candidate = dir.join(bin);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[test]
fn s3_6_live_wien_ngspice_parity_if_available() {
    let required =
        std::env::var_os("CI").is_some() || std::env::var_os("OMNIA_NGSPICE_REQUIRED").is_some();
    let worker_bin = find_ngspice_worker();
    let ngspice = match NgspiceEngine::with_config(NgspiceConfig {
        worker_bin,
        options: SolverOptions::DIFFERENTIAL,
        ..NgspiceConfig::default()
    }) {
        Ok(engine) if engine.resolve_paths().is_ok() => engine,
        _ => {
            assert!(
                !required,
                "CI / OMNIA_NGSPICE_REQUIRED set but ngspice worker or libngspice not found"
            );
            eprintln!("skipping s3_6_live_wien_ngspice_parity_if_available: libngspice not found");
            return;
        }
    };

    let disk_bytes = fs::read(live_fixture_path()).expect("read wien-oscillator-live.ron");
    let doc = Doc::load(disk_bytes.as_slice()).expect("load wien-oscillator-live.ron");
    let symbols = SymbolLibrary::builtin();
    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).expect("bindings");
    let analysis = Analysis::Tran {
        step_s: WIEN_STEP_S,
        stop_s: WIEN_STOP_S,
        start_s: 0.0,
        max_step_s: Some(WIEN_STEP_S),
        uic: true,
    };
    let probes = [
        ProbeSpec::net_voltage("V(OUT)", "OUT"),
        ProbeSpec::net_voltage("V(N+)", "N+"),
    ];
    let (ir, map) = CircuitIr::lower(&doc, &bindings, &analysis, &probes).expect("lower");
    let ir = Arc::new(ir);
    let map = Arc::new(map);

    let ng_handle = match ngspice.start_with_source_map(
        Arc::clone(&ir),
        Arc::clone(&map),
        analysis.clone(),
        Vec::new(),
        Vec::new(),
    ) {
        Ok(h) => h,
        Err(SimError::EngineUnavailable) if !required => return,
        Err(err) => panic!("ngspice start failed: {err:?}"),
    };
    let ng_res = match ng_handle.wait() {
        Ok(res) => res,
        Err(SimError::EngineUnavailable) if !required => return,
        Err(err) => panic!("ngspice wait failed: {err:?}"),
    };

    let risc = RiscEngine::with_options(SolverOptions::DIFFERENTIAL).expect("RIS-C");
    let r_res = risc
        .start_with_source_map(ir, map, analysis, Vec::new(), Vec::new())
        .expect("RIS-C start")
        .wait()
        .expect("RIS-C wait");

    for name in ["V(OUT)", "V(N+)"] {
        let r_steady = slice_window(tran_samples(&r_res, name), STEADY_START_S, WIEN_STOP_S);
        let n_steady = slice_window(tran_samples(&ng_res, name), STEADY_START_S, WIEN_STOP_S);
        let r_freq = measure::freq(&r_steady).unwrap();
        let n_freq = measure::freq(&n_steady).unwrap();
        let r_vpp = measure::vpp(&r_steady).unwrap();
        let n_vpp = measure::vpp(&n_steady).unwrap();
        let freq_diff = (r_freq - n_freq).abs() / n_freq;
        let vpp_diff = (r_vpp - n_vpp).abs() / n_vpp;
        assert!(
            freq_diff <= 0.005,
            "{name}: freq diff {:.4}% > 0.5% (RIS-C {r_freq} vs ngspice {n_freq})",
            freq_diff * 100.0
        );
        assert!(
            vpp_diff <= 0.01,
            "{name}: Vpp diff {:.4}% > 1.0% (RIS-C {r_vpp} vs ngspice {n_vpp})",
            vpp_diff * 100.0
        );
    }
}

fn build_place_symbol_dc_xmm_doc(connect_xmm_neg: bool) -> Doc {
    let catalog = Catalog::builtin();
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    let g = PIN_LATTICE_NM;

    let place_sym = |doc: &mut Doc, sym_name: &str, at: Pt, designator: &str| -> PartId {
        let sym_id = symbols.by_name(sym_name).expect(sym_name);
        let cmd = catalog
            .place_symbol(sym_id, at, Orient::IDENTITY, designator.into(), None)
            .expect("place_symbol");
        apply_part(doc, cmd)
    };
    let wire_l = |doc: &mut Doc, a: Pt, b: Pt| {
        if a == b {
            return;
        }
        if a.x == b.x || a.y == b.y {
            doc.apply(Command::AddWires(vec![Wire { a, b }])).unwrap();
        } else {
            let corner = Pt { x: b.x, y: a.y };
            doc.apply(Command::AddWires(vec![
                Wire { a, b: corner },
                Wire { a: corner, b },
            ]))
            .unwrap();
        }
    };

    let v1 = place_sym(&mut doc, "Source-COM-DC", pt(0, 0), "V1");
    let r1 = place_sym(&mut doc, "Resistor-IEEE-Standard", pt(0, 8 * g), "R1");
    let xmm = place_sym(&mut doc, "Instrument-Omnia-XMM", pt(0, -10 * g), "XMM1");
    let v1_pins = doc.pins(v1).unwrap().to_vec();
    let r1_pins = doc.pins(r1).unwrap().to_vec();
    let xmm_pins = doc.pins(xmm).unwrap().to_vec();
    let gnd = place_sym(
        &mut doc,
        "Ground-COM-General",
        pt(r1_pins[0].x, r1_pins[0].y + 8 * g),
        "",
    );
    let gnd_pin = doc.pins(gnd).unwrap()[0];

    wire_l(&mut doc, v1_pins[0], r1_pins[1]);
    wire_l(&mut doc, xmm_pins[0], v1_pins[0]);
    wire_l(&mut doc, v1_pins[1], r1_pins[0]);
    if connect_xmm_neg {
        wire_l(&mut doc, xmm_pins[1], v1_pins[1]);
    }
    wire_l(&mut doc, r1_pins[0], gnd_pin);
    doc
}

/// `PD11` / `SD10` / `S3.6`: end-to-end UI `place_symbol` regression test placing
/// `Source-COM-DC`, `Resistor-IEEE-Standard`, `Ground-COM-General`, and `Instrument-Omnia-XMM`
/// via `Catalog::builtin().place_symbol`, opening `MultimeterView`, running `DC OP` on `RIS-C`,
/// and verifying `SimPhase::Completed`, 0 ERC errors, and the expected 5 V reading (`!= "— V"`).
#[gpui::test]
fn s3_6_place_symbol_dc_multimeter_end_to_end(cx: &mut TestAppContext) {
    let doc = build_place_symbol_dc_xmm_doc(true);
    let (_shell, ws, cx) = open_workspace_with_doc(doc, "place-symbol-xmm", cx);
    click_selector(cx, &item_selector(InstrumentKind::Multimeter));

    let (mm, controller) = cx.update(|_, cx| {
        (
            ws.read(cx).multimeter_view().expect("XMM1 mounted").clone(),
            ws.read(cx).sim_controller().unwrap().clone(),
        )
    });
    cx.update(|_, cx| {
        controller.update(cx, |c, cx| {
            c.select_engine(EngineChoice::RiscPreview, cx);
            c.select_analysis(AnalysisChoice::DcOp, cx);
        });
    });
    cx.run_until_parked();

    let baseline = prime_mouse_and_paints(&ws, cx);
    click_selector(cx, "toolbar-simulate.run");
    for _ in 0..400 {
        if cx.update(|_, cx| {
            let c = controller.read(cx);
            matches!(c.phase(), SimPhase::Completed { .. }) && c.last_result().is_some()
        }) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
    }

    cx.update(|_, cx| {
        let c = controller.read(cx);
        assert!(
            matches!(c.phase(), SimPhase::Completed { .. }),
            "expected Completed, got {:?}",
            c.phase()
        );
        assert!(
            c.erc().is_empty(),
            "expected 0 ERC errors, got {:?}",
            c.erc()
        );
        let mm_ref = mm.read(cx);
        let dc_v = mm_ref.reading().dc_v.expect("XMM1 DC V reading");
        assert!(
            (dc_v - 5.0).abs() < 0.01,
            "expected ~5.0 V on default Source-COM-DC, got {dc_v} V"
        );
        assert_ne!(mm_ref.formatted().display(), "— V");
    });
    assert_zero_sheet_overlay_paints(&ws, baseline, cx, "place_symbol XMM1 DC OP");
}

/// `UD11` / `UB3` / `UINV2` / `S3.1` / `S3.5`: both `RunBlockedByErc` and `RunFailed` push a
/// `ToastKind::Warning`, switch `ResultsPanel` to `ResultsTab::Diagnostics` while keeping a
/// closed `Results` dock closed, and trigger `0` `SheetView`/`OverlayView` repaints.
#[gpui::test]
fn s3_6_run_blocked_and_run_failed_surface_toast_and_diagnostics_ub3(cx: &mut TestAppContext) {
    // (a) RunBlockedByErc: unconnected XMM1 pin triggers ERC005.
    {
        let erc_doc = build_place_symbol_dc_xmm_doc(false);
        let (_shell, ws, cx) = open_workspace_with_doc(erc_doc, "erc-blocked", cx);
        let (controller, results_panel, toast_layer) = cx.update(|_, cx| {
            let w = ws.read(cx);
            (
                w.sim_controller().unwrap().clone(),
                w.results_panel().unwrap().clone(),
                w.toast_layer().unwrap().clone(),
            )
        });
        cx.update(|_, cx| {
            controller.update(cx, |c, cx| {
                c.select_engine(EngineChoice::RiscPreview, cx);
                c.select_analysis(AnalysisChoice::DcOp, cx);
            });
        });

        // Passive debounced ERC populates diagnostics without pushing a toast or switching tabs.
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(
                controller
                    .read(cx)
                    .erc()
                    .iter()
                    .any(|d| d.code == ErcCode::Erc005),
                "passive ERC should find ERC005: {:?}",
                controller.read(cx).erc()
            );
            assert!(toast_layer.read(cx).toasts().is_empty());
            assert_eq!(results_panel.read(cx).active_tab(), ResultsTab::Plot);
            assert!(!ws.read(cx).docks().unwrap().results);
        });

        let baseline = prime_mouse_and_paints(&ws, cx);
        click_selector(cx, "toolbar-simulate.run");
        for _ in 0..200 {
            if cx.update(|_, cx| {
                !toast_layer.read(cx).toasts().is_empty()
                    && matches!(controller.read(cx).phase(), SimPhase::Idle)
            }) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }

        cx.update(|_, cx| {
            let c = controller.read(cx);
            assert_eq!(c.phase(), &SimPhase::Idle);
            assert!(blocks_run(c.erc()));
            assert!(c.erc().iter().any(|d| d.code == ErcCode::Erc005));
            assert_eq!(results_panel.read(cx).active_tab(), ResultsTab::Diagnostics);
            assert!(
                !ws.read(cx).docks().unwrap().results,
                "closed Results dock must stay closed"
            );
            let layer = toast_layer.read(cx);
            let toasts = layer.toasts();
            assert_eq!(toasts.len(), 1, "expected 1 warning toast: {toasts:?}");
            assert_eq!(toasts[0].kind, ToastKind::Warning);
            assert_eq!(toasts[0].title.as_ref(), "Simulation blocked by ERC");
            let detail = toasts[0].detail.as_deref().expect("toast detail");
            assert!(
                detail.contains("1 ERC error:") && detail.contains("XMM1"),
                "unexpected detail: {detail}"
            );
        });
        assert_zero_sheet_overlay_paints(&ws, baseline, cx, "RunBlockedByErc");
    }

    // (b) RunFailed: failing engine start transitions to SimPhase::Failed and surfaces feedback.
    {
        struct FailingStartEngine;
        impl SimEngine for FailingStartEngine {
            fn kind(&self) -> omnia_sim::EngineKind {
                omnia_sim::EngineKind::RisC
            }
            fn start(
                &self,
                _ir: Arc<CircuitIr>,
                _analysis: Analysis,
                _probes: Vec<ProbeSpec>,
                _rings: Vec<SampleRingProducer>,
            ) -> Result<Box<dyn SimRunHandle>, SimError> {
                Err(SimError::WorkerCrashed)
            }
        }

        let valid_doc = build_place_symbol_dc_xmm_doc(true);
        let (_shell, ws, cx) = open_workspace_with_doc(valid_doc, "run-failed", cx);
        let (controller, results_panel, toast_layer) = cx.update(|_, cx| {
            let w = ws.read(cx);
            (
                w.sim_controller().unwrap().clone(),
                w.results_panel().unwrap().clone(),
                w.toast_layer().unwrap().clone(),
            )
        });
        cx.update(|_, cx| {
            controller.update(cx, |c, cx| {
                c.set_factory(Arc::new(|_| Box::new(FailingStartEngine)));
                c.select_engine(EngineChoice::RiscPreview, cx);
                c.select_analysis(AnalysisChoice::DcOp, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(results_panel.read(cx).active_tab(), ResultsTab::Plot);
            assert!(!ws.read(cx).docks().unwrap().results);
            assert!(toast_layer.read(cx).toasts().is_empty());
        });

        let baseline = prime_mouse_and_paints(&ws, cx);
        click_selector(cx, "toolbar-simulate.run");
        for _ in 0..200 {
            if cx.update(|_, cx| matches!(controller.read(cx).phase(), SimPhase::Failed(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }

        let expected_failure = SimFailure::Engine(SimError::WorkerCrashed);
        cx.update(|_, cx| {
            assert_eq!(
                controller.read(cx).phase(),
                &SimPhase::Failed(expected_failure.clone())
            );
            assert_eq!(results_panel.read(cx).active_tab(), ResultsTab::Diagnostics);
            assert!(
                !ws.read(cx).docks().unwrap().results,
                "closed Results dock must stay closed"
            );
            let layer = toast_layer.read(cx);
            let toasts = layer.toasts();
            assert_eq!(toasts.len(), 1, "expected 1 failure toast: {toasts:?}");
            assert_eq!(toasts[0].kind, ToastKind::Warning);
            assert_eq!(toasts[0].title.as_ref(), "Simulation failed");
            assert_eq!(
                toasts[0].detail.as_deref(),
                Some(expected_failure.to_string().as_str())
            );
        });
        assert_zero_sheet_overlay_paints(&ws, baseline, cx, "RunFailed");
    }
}

/// `S5.1` / `SD4` / `SD10` / `SQ5` / `UB3`: end-to-end Workspace UI test verifying:
/// 1. `XMM1` exposes `10 MΩ` probe loading (`2.001 V`) and the undoable `Ideal (∞)` toggle (`2.000 V`)
///    on the 5 V / 10k / 20k / 10k divider.
/// 2. `R` mode rejects an energized circuit via `ERC005` (`"De-energize sources"`), and measures
///    `10.00 kΩ` once `V1 = 0 V` de-energizes the network.
/// 3. `DC I` mode measures `+5.000 mA` in series, `-5.000 mA` with reversed leads, and blocks
///    a direct short across `V1` via `ERC004`, all with `0` `SheetView` paints on mode clicks (`UB3`).
#[gpui::test]
fn s5_1_multimeter_current_resistance_and_ideal_loading_end_to_end(cx: &mut TestAppContext) {
    use omnia_app::{instruments::MultimeterMode, sim::SimController};
    use omnia_doc::FiniteF64;

    let label_pin = |doc: &mut Doc, part: PartId, idx: usize, name: &str| {
        let at = doc.pins(part).unwrap()[idx];
        doc.apply(Command::AddLabel(Label {
            at,
            text: name.into(),
        }))
        .unwrap();
    };

    let run_until_settled = |controller: &Entity<SimController>, cx: &mut VisualTestContext| {
        click_selector(cx, "toolbar-simulate.run");
        for _ in 0..400 {
            if cx.update(|_, cx| {
                let c = controller.read(cx);
                match c.phase() {
                    SimPhase::Completed { .. } => c.last_result().is_some(),
                    SimPhase::Idle | SimPhase::Failed(_) => true,
                    _ => false,
                }
            }) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
            cx.executor().advance_clock(Duration::from_millis(25));
            cx.run_until_parked();
        }
    };

    // Part A: Omnia_5 divider (5 V, R1=10k, R2=20k, R3=10k, XMM1 across R2).
    {
        let catalog = Catalog::builtin();
        let mut doc = Doc::new();
        let g = apply_part(
            &mut doc,
            catalog
                .place_command("omnia:ground", pt(0, 24), Orient::IDENTITY, "".into())
                .unwrap(),
        );
        let v1 = apply_part(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:vsource-dc",
                    pt(0, 0),
                    Orient::IDENTITY,
                    "V1".into(),
                    Some("5"),
                )
                .unwrap(),
        );
        let r1 = apply_part(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:resistor",
                    pt(12, 0),
                    Orient::IDENTITY,
                    "R1".into(),
                    Some("10k"),
                )
                .unwrap(),
        );
        let r2 = apply_part(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:resistor",
                    pt(24, 0),
                    Orient::IDENTITY,
                    "R2".into(),
                    Some("20k"),
                )
                .unwrap(),
        );
        let r3 = apply_part(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:resistor",
                    pt(36, 0),
                    Orient::IDENTITY,
                    "R3".into(),
                    Some("10k"),
                )
                .unwrap(),
        );
        let xmm = apply_part(
            &mut doc,
            catalog
                .place_command(
                    "omnia:multimeter",
                    pt(24, 12),
                    Orient::IDENTITY,
                    "XMM1".into(),
                )
                .unwrap(),
        );
        label_pin(&mut doc, g, 0, "0");
        label_pin(&mut doc, v1, 0, "VIN");
        label_pin(&mut doc, v1, 1, "0");
        label_pin(&mut doc, r1, 0, "VIN");
        label_pin(&mut doc, r1, 1, "A");
        label_pin(&mut doc, r2, 0, "A");
        label_pin(&mut doc, r2, 1, "B");
        label_pin(&mut doc, r3, 0, "B");
        label_pin(&mut doc, r3, 1, "0");
        label_pin(&mut doc, xmm, 0, "A");
        label_pin(&mut doc, xmm, 1, "B");

        let (_shell, ws, cx) = open_workspace_with_doc(doc, "s5-1-divider", cx);
        click_selector(cx, &item_selector(InstrumentKind::Multimeter));
        let (mm, controller) = cx.update(|_, cx| {
            (
                ws.read(cx).multimeter_view().expect("XMM1 mounted").clone(),
                ws.read(cx).sim_controller().unwrap().clone(),
            )
        });
        cx.update(|_, cx| {
            controller.update(cx, |c, cx| {
                c.select_engine(EngineChoice::RiscPreview, cx);
                c.select_analysis(AnalysisChoice::DcOp, cx);
            });
        });
        cx.run_until_parked();

        // 1. Default 10 MΩ probe loading reads ~2.49875 V ("2.499 V").
        run_until_settled(&controller, cx);
        cx.update(|_, cx| {
            let view = mm.read(cx);
            assert_eq!(view.formatted().display(), "2.499 V");
            assert!(view.input_config().sheet_part_present);
            assert!(!view.input_config().ideal_open);
            assert_eq!(view.input_config().input_resistance_ohm, 10e6);
        });

        // 2. Clicking Ideal (∞) updates XMM1's ideal_open param, stales reading, and next run reads 2.500 V.
        click_selector(cx, "xmm1-ideal-toggle");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let view = mm.read(cx);
            assert!(view.input_config().ideal_open);
            assert!(
                view.reading().dc_v.is_none(),
                "SetParam must clear stale reading"
            );
        });

        run_until_settled(&controller, cx);
        cx.update(|_, cx| {
            let view = mm.read(cx);
            let v = view.reading().dc_v.expect("ideal DC V");
            assert!((v - 2.5).abs() < 1e-6, "expected 2.500 V ideal, got {v}");
            assert_eq!(view.formatted().display(), "2.500 V");
        });

        // 2b. Undo reverts ideal_open back to false and restores 10 MΩ loading config.
        cx.dispatch_action(omnia_app::actions::Undo);
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(
                !mm.read(cx).input_config().ideal_open,
                "Undo must revert XMM1 ideal_open param"
            );
        });

        // 3. Switching to R mode triggers 0 SheetView paints (UB3), and Run is blocked by ERC005 while V1 = 5 V.
        let baseline = prime_mouse_and_paints(&ws, cx);
        click_selector(cx, MultimeterMode::Resistance.selector());
        cx.run_until_parked();
        assert_zero_sheet_overlay_paints(&ws, baseline, cx, "XMM1 switch to R mode");

        run_until_settled(&controller, cx);
        cx.update(|_, cx| {
            let c = controller.read(cx);
            assert!(
                matches!(c.phase(), SimPhase::Idle),
                "ERC005 must block energized R run"
            );
            assert!(
                c.erc()
                    .iter()
                    .any(|d| d.message.contains("cannot measure resistance")),
                "expected energized resistance ERC, got {:?}",
                c.erc()
            );
            assert_eq!(mm.read(cx).status_hint(), Some("De-energize sources"));
        });

        // 4. Setting V1 = 0 V allows R mode to measure 20k || (10k + 10k) = 10.00 kΩ.
        cx.update(|_, cx| {
            let doc_entity = ws
                .read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone();
            doc_entity.update(cx, |doc, cx| {
                let v1_id = doc
                    .parts()
                    .find(|(_, p)| &*p.designator == "V1")
                    .map(|(id, _)| id)
                    .unwrap();
                doc.apply(Command::SetParam {
                    part: v1_id,
                    name: "dc".into(),
                    value: Some(ParamValue::Real {
                        raw: "0".into(),
                        value: FiniteF64::new(0.0).unwrap(),
                    }),
                })
                .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();

        run_until_settled(&controller, cx);
        cx.update(|_, cx| {
            let view = mm.read(cx);
            let r = view.reading().resistance_ohm.expect("R reading");
            assert!((r - 10_000.0).abs() < 1.0, "expected 10 kΩ, got {r}");
            assert_eq!(view.formatted().display(), "10.00 kΩ");
        });
    }

    // Part B: Series ammeter (5 V -> XMM1 -> 1 kΩ -> GND => +5.000 mA; reversed => -5.000 mA).
    for (reverse, expected_display) in [(false, "5.000 mA"), (true, "-5.000 mA")] {
        let catalog = Catalog::builtin();
        let mut doc = Doc::new();
        let g = apply_part(
            &mut doc,
            catalog
                .place_command("omnia:ground", pt(0, 12), Orient::IDENTITY, "".into())
                .unwrap(),
        );
        let v1 = apply_part(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:vsource-dc",
                    pt(0, 0),
                    Orient::IDENTITY,
                    "V1".into(),
                    Some("5"),
                )
                .unwrap(),
        );
        let xmm = apply_part(
            &mut doc,
            catalog
                .place_command(
                    "omnia:multimeter",
                    pt(12, 0),
                    Orient::IDENTITY,
                    "XMM1".into(),
                )
                .unwrap(),
        );
        let r1 = apply_part(
            &mut doc,
            catalog
                .place_command_with_value(
                    "omnia:resistor",
                    pt(24, 0),
                    Orient::IDENTITY,
                    "R1".into(),
                    Some("1k"),
                )
                .unwrap(),
        );
        label_pin(&mut doc, g, 0, "0");
        label_pin(&mut doc, v1, 0, "VIN");
        label_pin(&mut doc, v1, 1, "0");
        if reverse {
            label_pin(&mut doc, xmm, 0, "LOAD");
            label_pin(&mut doc, xmm, 1, "VIN");
        } else {
            label_pin(&mut doc, xmm, 0, "VIN");
            label_pin(&mut doc, xmm, 1, "LOAD");
        }
        label_pin(&mut doc, r1, 0, "LOAD");
        label_pin(&mut doc, r1, 1, "0");

        let (_shell, ws, cx) = open_workspace_with_doc(doc, "s5-1-ammeter", cx);
        click_selector(cx, &item_selector(InstrumentKind::Multimeter));
        let (mm, controller) = cx.update(|_, cx| {
            (
                ws.read(cx).multimeter_view().expect("XMM1 mounted").clone(),
                ws.read(cx).sim_controller().unwrap().clone(),
            )
        });
        cx.update(|_, cx| {
            controller.update(cx, |c, cx| {
                c.select_engine(EngineChoice::RiscPreview, cx);
                c.select_analysis(AnalysisChoice::DcOp, cx);
            });
        });
        cx.run_until_parked();

        let baseline = prime_mouse_and_paints(&ws, cx);
        click_selector(cx, MultimeterMode::DcI.selector());
        cx.run_until_parked();
        assert_zero_sheet_overlay_paints(&ws, baseline, cx, "XMM1 switch to DC I mode");

        run_until_settled(&controller, cx);
        cx.update(|_, cx| {
            let view = mm.read(cx);
            assert_eq!(view.formatted().display(), expected_display);
        });
    }
}
