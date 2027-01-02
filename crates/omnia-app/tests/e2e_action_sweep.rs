//! `V1.1` / `VTC1`: Real-Shell action completeness sweep and `xfail` manifest (`VD1`, `VD2`,
//! `VD6`, `VINV1`, `VINV2`, `VINV5`).
//!
//! Drives the real `Shell`, `Workspace`, `SheetCanvas`, `SimController`, and `AgentHost` with
//! no action spies, no fake/stub `SimEngine`, and no `SelfTestOverride`. Every entry in
//! [`ACTIONS`] must declare either an intentionally disabled contract or an enabled production
//! post-condition. Known defects live in [`KNOWN_FAILURES`]; an `xfail` entry that starts
//! passing fails the run (`VINV5`).

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext, px, size};
use omnia_agent::Roots;
use omnia_app::{
    AgentHost, PrefsPath, RecentFilesPath, RecoveryDir, Shell, WindowStatePath, Workspace,
    actions::{
        self, ACTIONS, AnalysisChoice, EngineChoice, InstrumentKind, OpenRecent, PlacePart,
        ScreenKind, SimState,
    },
    approval, keymap,
    persist::{Prefs, RecentFiles},
    shell::Screen,
    sim::SimPhase,
    theme::{ActiveTheme, ThemeChoice},
};
use omnia_canvas::tool::{Tool, ToolState};
use omnia_doc::{Command, Doc, ItemId, Label, Orient, PartId, Pt, Wire};
use omnia_parts::Catalog;
use omnia_symbols::SymbolLibrary;
use tempfile::TempDir;

// ---------------------------------------------------------------------------
// Known-failures (`xfail`) manifest (`VD6`, `VINV5`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct KnownFailure {
    id: &'static str,
    action_id: &'static str,
    expected_reason: &'static str,
    tracking: &'static str,
}

/// Active production defects discovered by the real-Shell action sweep (`VD6`).
/// Every entry still executes in full; an unexpected pass fails the suite (`VINV5`).
const KNOWN_FAILURES: &[KnownFailure] = &[
    KnownFailure {
        id: "xfail.view.zoom_area",
        action_id: "view.zoom_area",
        expected_reason: "ZoomArea is enabled on ready_doc but has no production on_action handler in Shell or Workspace",
        tracking: "VQ2",
    },
    KnownFailure {
        id: "xfail.view.fullscreen",
        action_id: "view.fullscreen",
        expected_reason: "ToggleFullScreen is enabled always but has no production on_action handler in Shell or Workspace",
        tracking: "VQ2",
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EvalOutcome {
    Passed,
    ExpectedFailure(&'static str),
}

fn known_failure_for(action_id: &str) -> Option<&'static KnownFailure> {
    KNOWN_FAILURES.iter().find(|kf| kf.action_id == action_id)
}

/// Enforces `VINV5`: known failures must actually fail, and unlisted failures must fail the suite.
fn evaluate_outcome(action_id: &str, result: Result<(), String>) -> Result<EvalOutcome, String> {
    match (known_failure_for(action_id), result) {
        (None, Ok(())) => Ok(EvalOutcome::Passed),
        (None, Err(err)) => Err(format!("action `{action_id}` failed: {err}")),
        (Some(kf), Err(_)) => Ok(EvalOutcome::ExpectedFailure(kf.id)),
        (Some(kf), Ok(())) => Err(format!(
            "UNEXPECTED PASS (VINV5): `{action_id}` is listed in KNOWN_FAILURES as `{}` ({}) \
             because '{}', but it now passes. Remove the stale xfail entry.",
            kf.id, kf.tracking, kf.expected_reason
        )),
    }
}

// ---------------------------------------------------------------------------
// Exhaustive action contract table (`VD2`, `VINV1`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContractKind {
    IntentionallyDisabled,
    Enabled,
}

#[derive(Clone, Copy, Debug)]
struct ActionContract {
    id: &'static str,
    kind: ContractKind,
}

/// Exhaustive contract table mirroring every entry in [`ACTIONS`] (`VINV1`).
/// Adding a new entry to `ACTIONS` without adding its contract and check here fails `VINV1`.
const ACTION_CONTRACTS: &[ActionContract] = &[
    // File (9)
    ActionContract {
        id: "file.new",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "file.open",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "file.save",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "file.save_as",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "file.print",
        kind: ContractKind::IntentionallyDisabled,
    },
    ActionContract {
        id: "file.close_tab",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "file.home",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "file.preferences",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "file.quit",
        kind: ContractKind::Enabled,
    },
    // Edit (10)
    ActionContract {
        id: "edit.undo",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "edit.redo",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "edit.cut",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "edit.copy",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "edit.paste",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "edit.delete",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "edit.select_all",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "edit.rotate",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "edit.mirror_horizontal",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "edit.mirror_vertical",
        kind: ContractKind::Enabled,
    },
    // View (11)
    ActionContract {
        id: "view.zoom_in",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "view.zoom_out",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "view.zoom_area",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "view.zoom_fit",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "view.fullscreen",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "view.toolbox",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "view.spreadsheet",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "view.results",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "view.theme.graphite",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "view.theme.gray",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "view.theme.system",
        kind: ContractKind::Enabled,
    },
    // Place (3)
    ActionContract {
        id: "place.select",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "place.wire",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "place.net_label",
        kind: ContractKind::IntentionallyDisabled,
    },
    // Simulate (8)
    ActionContract {
        id: "simulate.transient",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "simulate.ac_sweep",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "simulate.dc_sweep",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "simulate.dc_op",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "simulate.engine",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "simulate.run",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "simulate.pause",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "simulate.stop",
        kind: ContractKind::Enabled,
    },
    // Tools / Reports (3)
    ActionContract {
        id: "tools.create_component",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "tools.ask_before_agent_edits",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "reports.unavailable",
        kind: ContractKind::IntentionallyDisabled,
    },
    // Window (17)
    ActionContract {
        id: "window.next_tab",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "window.previous_tab",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "window.instrument.multimeter",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "window.instrument.function_generator",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "window.instrument.wattmeter",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "window.instrument.oscilloscope",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "window.instrument.four_channel_scope",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "window.instrument.bode_plotter",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "window.instrument.frequency_counter",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "window.instrument.word_generator",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "window.instrument.logic_analyzer",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "window.instrument.logic_converter",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "window.instrument.iv_analyzer",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "window.instrument.distortion_analyzer",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "window.instrument.spectrum_analyzer",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "window.instrument.network_analyzer",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "window.instrument.probe",
        kind: ContractKind::Enabled,
    },
    // Help (2)
    ActionContract {
        id: "help.shortcuts",
        kind: ContractKind::Enabled,
    },
    ActionContract {
        id: "help.about",
        kind: ContractKind::Enabled,
    },
];

// ---------------------------------------------------------------------------
// Real-Shell harness helpers (no spies, no fake engines, no SelfTestOverride)
// ---------------------------------------------------------------------------

struct RealShellEnv {
    shell: Entity<Shell>,
    ws: Entity<Workspace>,
    _temp: TempDir,
    temp_root: PathBuf,
}

fn pt(x: i32, y: i32) -> Pt {
    Pt::new(x, y).expect("valid schematic coordinate")
}

fn apply_part(doc: &mut Doc, cmd: Command) -> PartId {
    let change = doc.apply(cmd).expect("valid part command");
    match change.added.as_slice() {
        [ItemId::Part(id)] => *id,
        other => panic!("expected one added part, got {other:?}"),
    }
}

/// Builds a small valid resistor divider (`V1 = 9 V`, `R1 = 1k`, `R2 = 2k`, ground, `OUT` label)
/// strictly through public `Catalog` and `Doc` commands.
fn build_resistor_divider_doc() -> Doc {
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();
    let v1 = apply_part(
        &mut doc,
        catalog
            .place_command_with_value(
                "omnia:vsource-dc",
                pt(0, 0),
                Orient::IDENTITY,
                "V1".into(),
                Some("9"),
            )
            .expect("place V1"),
    );
    let r1 = apply_part(
        &mut doc,
        catalog
            .place_command_with_value(
                "omnia:resistor",
                pt(25_400_000, -10_160_000),
                Orient::IDENTITY,
                "R1".into(),
                Some("1k"),
            )
            .expect("place R1"),
    );
    let r2 = apply_part(
        &mut doc,
        catalog
            .place_command_with_value(
                "omnia:resistor",
                pt(45_720_000, 0),
                Orient::ROT_90,
                "R2".into(),
                Some("2k"),
            )
            .expect("place R2"),
    );
    let gnd = apply_part(
        &mut doc,
        catalog
            .place_command(
                "omnia:ground",
                pt(0, 20_320_000),
                Orient::IDENTITY,
                "".into(),
            )
            .expect("place GND"),
    );

    let pin_world = |doc: &Doc, part_id: PartId, pin_idx: usize| -> Pt {
        doc.pins(part_id).expect("part pins")[pin_idx]
    };

    let v_pos = pin_world(&doc, v1, 0);
    let v_neg = pin_world(&doc, v1, 1);
    let r1_a = pin_world(&doc, r1, 0);
    let r1_b = pin_world(&doc, r1, 1);
    let r2_a = pin_world(&doc, r2, 0);
    let r2_b = pin_world(&doc, r2, 1);
    let gnd_p = pin_world(&doc, gnd, 0);

    let mut wires = Vec::new();
    let mut push_ortho = |a: Pt, b: Pt| {
        if a == b {
            return;
        }
        if a.x == b.x || a.y == b.y {
            wires.push(Wire { a, b });
        } else {
            let corner = pt(a.x, b.y);
            wires.push(Wire { a, b: corner });
            wires.push(Wire { a: corner, b });
        }
    };

    // Connect V1+ -> R1.a
    push_ortho(v_pos, r1_a);

    // Connect R1.b -> R2.a (divider midpoint OUT)
    let corner_mid = pt(r2_a.x, r1_b.y);
    push_ortho(r1_b, corner_mid);
    push_ortho(corner_mid, r2_a);

    // Connect R2.b -> GND and V1- -> GND
    push_ortho(r2_b, gnd_p);
    push_ortho(v_neg, gnd_p);

    doc.apply(Command::AddWires(wires))
        .expect("wire resistor divider");
    doc.apply(Command::AddLabel(Label {
        at: corner_mid,
        text: "OUT".into(),
    }))
    .expect("label OUT");

    doc
}

/// Builds a single-resistor document for clean editing, selection, and transform checks.
fn build_single_resistor_doc() -> Doc {
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();
    apply_part(
        &mut doc,
        catalog
            .place_command_with_value(
                "omnia:resistor",
                pt(0, 0),
                Orient::IDENTITY,
                "R1".into(),
                Some("10k"),
            )
            .expect("place R1"),
    );
    doc
}

fn open_real_shell<'a>(
    doc: Doc,
    name: &str,
    cx: &'a mut TestAppContext,
) -> (RealShellEnv, &'a mut VisualTestContext) {
    let temp = TempDir::new().expect("create temp dir");
    let temp_root = temp.path().to_path_buf();
    let prefs_path = temp_root.join("prefs.ron");
    let recent_path = temp_root.join("recent.ron");
    let window_path = temp_root.join("window.ron");
    let recovery_dir = temp_root.join("recovery");

    cx.update(|cx| {
        ActiveTheme::install(cx);
        let bindings = keymap::default_bindings();
        assert!(keymap::conflicts(&bindings).is_empty(), "UINV4");
        cx.bind_keys(bindings);
        cx.set_global(Prefs::default());
        cx.set_global(RecentFiles::default());
        cx.set_global(PrefsPath(prefs_path));
        cx.set_global(RecentFilesPath(recent_path));
        cx.set_global(WindowStatePath(window_path));
        cx.set_global(RecoveryDir(recovery_dir));
    });

    let (shell, cx) = cx.add_window_view(|window, cx| {
        let workspace = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
        Shell::new(workspace, window, cx)
    });
    cx.simulate_resize(size(px(1440.0), px(900.0)));
    let doc_name = name.to_owned();
    cx.update(|window, cx| {
        window.activate_window();
        let workspace = shell.read(cx).workspace().unwrap().clone();
        let doc_entity = cx.new(|_| doc);
        workspace.update(cx, |ws, cx| {
            ws.open_doc(doc_entity, None, doc_name.into(), window, cx)
                .expect("open doc in empty workspace");
        });
    });
    cx.run_until_parked();
    let ws = cx.update(|_, cx| shell.read(cx).workspace().unwrap().clone());
    (
        RealShellEnv {
            shell,
            ws,
            _temp: temp,
            temp_root,
        },
        cx,
    )
}

fn focus_sheet(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let canvas = ws
            .read(cx)
            .canvas()
            .expect("active canvas")
            .read(cx)
            .focus_handle()
            .clone();
        window.focus(&canvas, cx);
    });
    cx.run_until_parked();
}

fn dispatch_spec(spec_id: &str, cx: &mut VisualTestContext) {
    let spec = actions::action_spec(spec_id)
        .unwrap_or_else(|| panic!("missing ActionSpec for `{spec_id}`"));
    cx.update(|window, cx| window.dispatch_action((spec.build)(), cx));
    cx.run_until_parked();
}

fn assert_spec_enabled(ws: &Entity<Workspace>, spec_id: &str, cx: &mut VisualTestContext) {
    let spec = actions::action_spec(spec_id).unwrap();
    let state = cx.update(|_, cx| *ws.read(cx).command_state().unwrap().read(cx));
    assert!(
        (spec.enabled)(&state),
        "expected `{spec_id}` to be enabled in setup state {state:?}"
    );
}

fn write_temp_omnia(dir: &Path, filename: &str, doc: &Doc) -> PathBuf {
    let path = dir.join(filename);
    let bytes = doc.save_to_bytes().expect("serialize doc to RON");
    fs::write(&path, bytes).expect("write temp .omnia");
    path
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn load_wien_live_doc() -> Doc {
    let path = workspace_root().join("tests/golden/sim/wien-oscillator-live.ron");
    let bytes = fs::read(&path).expect("read wien-oscillator-live.ron");
    Doc::load(bytes.as_slice()).expect("parse wien-oscillator-live.ron")
}

// ---------------------------------------------------------------------------
// Per-action real-Shell verifiers (`VINV2`)
// ---------------------------------------------------------------------------

fn settle_camera_animation(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(250));
    cx.run_until_parked();
    let _ = cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
}

fn verify_enabled_action(spec_id: &str, cx: &mut TestAppContext) -> Result<(), String> {
    match spec_id {
        "file.new" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Base", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            let before = cx.update(|_, cx| env.ws.read(cx).documents().len());
            dispatch_spec(spec_id, cx);
            let after = cx.update(|_, cx| env.ws.read(cx).documents().len());
            if after != before + 1 {
                return Err(format!(
                    "expected tab count {} -> {}, got {after}",
                    before,
                    before + 1
                ));
            }
            Ok(())
        }
        "file.open" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Base", cx);
            let saved = write_temp_omnia(
                &env.temp_root,
                "opened.omnia",
                &build_resistor_divider_doc(),
            );
            assert_spec_enabled(&env.ws, spec_id, cx);
            let before_tabs = cx.update(|_, cx| env.ws.read(cx).documents().len());
            dispatch_spec(spec_id, cx);
            if !cx.did_prompt_for_paths() {
                return Err("file.open did not trigger OS open-file prompt".into());
            }
            let pick = saved.clone();
            cx.simulate_path_prompt_response(move |_| Some(vec![pick]));
            cx.run_until_parked();
            let (after_tabs, active_parts) = cx.update(|_, cx| {
                let ws = env.ws.read(cx);
                let parts = ws.active_counts().map(|(p, _)| p);
                (ws.documents().len(), parts)
            });
            if after_tabs != before_tabs + 1 || active_parts != Some(4) {
                return Err(format!(
                    "expected {} tabs with 4 parts, got tabs={after_tabs} parts={active_parts:?}",
                    before_tabs + 1
                ));
            }
            Ok(())
        }
        "file.save" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Untitled 1", cx);
            let target = env.temp_root.join("saved.omnia");
            assert_spec_enabled(&env.ws, spec_id, cx);
            dispatch_spec(spec_id, cx);
            if !cx.did_prompt_for_new_path() {
                return Err("file.save on untitled doc did not prompt for save path".into());
            }
            let pick = target.clone();
            cx.simulate_new_path_selection(move |_| Some(pick));
            cx.run_until_parked();
            if !target.exists() {
                return Err(format!("file.save did not write {}", target.display()));
            }
            let bytes = fs::read(&target).map_err(|e| format!("read saved file: {e}"))?;
            let loaded =
                Doc::load(bytes.as_slice()).map_err(|e| format!("parse saved RON: {e}"))?;
            if loaded.part_count() != 1 {
                return Err(format!(
                    "saved file part_count={}, expected 1",
                    loaded.part_count()
                ));
            }
            let state = cx.update(|_, cx| *env.ws.read(cx).command_state().unwrap().read(cx));
            if state.untitled || state.modified {
                return Err(format!(
                    "post-save state still untitled/modified: {state:?}"
                ));
            }
            Ok(())
        }
        "file.save_as" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Untitled 1", cx);
            let target = env.temp_root.join("saved-as.omnia");
            assert_spec_enabled(&env.ws, spec_id, cx);
            dispatch_spec(spec_id, cx);
            if !cx.did_prompt_for_new_path() {
                return Err("file.save_as did not prompt for new path".into());
            }
            let pick = target.clone();
            cx.simulate_new_path_selection(move |_| Some(pick));
            cx.run_until_parked();
            if !target.exists() {
                return Err(format!("file.save_as did not write {}", target.display()));
            }
            let bytes = fs::read(&target).map_err(|e| format!("read save-as file: {e}"))?;
            let loaded =
                Doc::load(bytes.as_slice()).map_err(|e| format!("parse save-as RON: {e}"))?;
            if loaded.part_count() != 1 {
                return Err(format!(
                    "save-as part_count={}, expected 1",
                    loaded.part_count()
                ));
            }
            Ok(())
        }
        "file.close_tab" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Tab 1", cx);
            dispatch_spec("file.new", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            let before = cx.update(|_, cx| env.ws.read(cx).documents().len());
            dispatch_spec(spec_id, cx);
            let after = cx.update(|_, cx| env.ws.read(cx).documents().len());
            if after != before - 1 {
                return Err(format!(
                    "expected tabs {} -> {}, got {after}",
                    before,
                    before - 1
                ));
            }
            Ok(())
        }
        "file.home" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Tab 1", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            dispatch_spec(spec_id, cx);
            let (is_home_screen, state_screen) = cx.update(|_, cx| {
                (
                    matches!(env.shell.read(cx).screen(), Screen::Home(_)),
                    env.ws.read(cx).command_state().unwrap().read(cx).screen,
                )
            });
            if !is_home_screen || state_screen != ScreenKind::Home {
                return Err(format!(
                    "file.home did not switch to Home: is_home={is_home_screen}, state={state_screen:?}"
                ));
            }
            Ok(())
        }
        "file.preferences" | "tools.create_component" | "help.shortcuts" | "help.about" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Tab 1", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            let before = cx.update(|_, cx| env.shell.read(cx).has_open_modal(cx));
            dispatch_spec(spec_id, cx);
            let after = cx.update(|_, cx| env.shell.read(cx).has_open_modal(cx));
            if before || !after {
                return Err(format!(
                    "expected modal to open: before={before}, after={after}"
                ));
            }
            Ok(())
        }
        "file.quit" => {
            // Make the active document dirty through a real command so Quit triggers the
            // production UD7 QuitDirty modal flow without tearing down the test window.
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Dirty", cx);
            cx.update(|_, cx| {
                let canvas = env.ws.read(cx).canvas().unwrap().clone();
                let cmd = Catalog::builtin()
                    .place_command_with_value(
                        "omnia:resistor",
                        pt(25_400_000, 0),
                        Orient::IDENTITY,
                        "R2".into(),
                        Some("4.7k"),
                    )
                    .unwrap();
                canvas.update(cx, |c, cx| {
                    let _ = c.apply_command(cmd, cx);
                });
            });
            cx.run_until_parked();
            assert_spec_enabled(&env.ws, spec_id, cx);
            dispatch_spec(spec_id, cx);
            let (pending_quit, modal_open) = cx.update(|_, cx| {
                (
                    env.ws.read(cx).pending_quit(),
                    env.shell.read(cx).has_open_modal(cx),
                )
            });
            if !pending_quit || !modal_open {
                return Err(format!(
                    "file.quit on dirty doc expected pending_quit & modal: pending_quit={pending_quit}, modal={modal_open}"
                ));
            }
            Ok(())
        }
        "edit.undo" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Edit", cx);
            cx.update(|_, cx| {
                let canvas = env.ws.read(cx).canvas().unwrap().clone();
                let cmd = Catalog::builtin()
                    .place_command_with_value(
                        "omnia:resistor",
                        pt(25_400_000, 0),
                        Orient::IDENTITY,
                        "R2".into(),
                        Some("2.2k"),
                    )
                    .unwrap();
                canvas.update(cx, |c, cx| {
                    let _ = c.apply_command(cmd, cx);
                });
            });
            cx.run_until_parked();
            assert_spec_enabled(&env.ws, spec_id, cx);
            dispatch_spec(spec_id, cx);
            let (parts, can_redo) = cx.update(|_, cx| {
                (
                    env.ws.read(cx).active_counts().unwrap().0,
                    env.ws.read(cx).command_state().unwrap().read(cx).can_redo,
                )
            });
            if parts != 1 || !can_redo {
                return Err(format!(
                    "edit.undo expected parts=1 & can_redo=true, got parts={parts} can_redo={can_redo}"
                ));
            }
            Ok(())
        }
        "edit.redo" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Edit", cx);
            cx.update(|_, cx| {
                let canvas = env.ws.read(cx).canvas().unwrap().clone();
                let cmd = Catalog::builtin()
                    .place_command_with_value(
                        "omnia:resistor",
                        pt(25_400_000, 0),
                        Orient::IDENTITY,
                        "R2".into(),
                        Some("2.2k"),
                    )
                    .unwrap();
                canvas.update(cx, |c, cx| {
                    let _ = c.apply_command(cmd, cx);
                });
            });
            cx.run_until_parked();
            dispatch_spec("edit.undo", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            dispatch_spec(spec_id, cx);
            let parts = cx.update(|_, cx| env.ws.read(cx).active_counts().unwrap().0);
            if parts != 2 {
                return Err(format!("edit.redo expected parts=2, got {parts}"));
            }
            Ok(())
        }
        "edit.select_all" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Sel", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            let before = cx.update(|_, cx| {
                env.ws
                    .read(cx)
                    .command_state()
                    .unwrap()
                    .read(cx)
                    .has_selection
            });
            dispatch_spec(spec_id, cx);
            let after = cx.update(|_, cx| {
                env.ws
                    .read(cx)
                    .command_state()
                    .unwrap()
                    .read(cx)
                    .has_selection
            });
            if before || !after {
                return Err(format!(
                    "edit.select_all expected has_selection false -> true, got {before} -> {after}"
                ));
            }
            Ok(())
        }
        "edit.copy" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Copy", cx);
            dispatch_spec("edit.select_all", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            dispatch_spec(spec_id, cx);
            let (parts, has_clip) = cx.update(|_, cx| {
                (
                    env.ws.read(cx).active_counts().unwrap().0,
                    env.ws.read(cx).command_state().unwrap().read(cx).has_clip,
                )
            });
            if parts != 1 || !has_clip {
                return Err(format!(
                    "edit.copy expected parts=1 & has_clip=true, got parts={parts} has_clip={has_clip}"
                ));
            }
            Ok(())
        }
        "edit.cut" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Cut", cx);
            dispatch_spec("edit.select_all", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            dispatch_spec(spec_id, cx);
            let (parts, has_clip) = cx.update(|_, cx| {
                (
                    env.ws.read(cx).active_counts().unwrap().0,
                    env.ws.read(cx).command_state().unwrap().read(cx).has_clip,
                )
            });
            if parts != 0 || !has_clip {
                return Err(format!(
                    "edit.cut expected parts=0 & has_clip=true, got parts={parts} has_clip={has_clip}"
                ));
            }
            Ok(())
        }
        "edit.paste" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Paste", cx);
            dispatch_spec("edit.select_all", cx);
            dispatch_spec("edit.copy", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            dispatch_spec(spec_id, cx);
            let pasting = cx.update(|_, cx| {
                matches!(
                    env.ws.read(cx).canvas().unwrap().read(cx).tool_state(cx),
                    ToolState::Pasting(_)
                )
            });
            if !pasting {
                return Err("edit.paste did not enter ToolState::Pasting".into());
            }
            Ok(())
        }
        "edit.delete" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Del", cx);
            dispatch_spec("edit.select_all", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            dispatch_spec(spec_id, cx);
            let parts = cx.update(|_, cx| env.ws.read(cx).active_counts().unwrap().0);
            if parts != 0 {
                return Err(format!("edit.delete expected parts=0, got {parts}"));
            }
            Ok(())
        }
        "edit.rotate" | "edit.mirror_horizontal" | "edit.mirror_vertical" => {
            let expected_orient = match spec_id {
                "edit.rotate" => Orient::ROT_90,
                "edit.mirror_horizontal" => Orient::FLIP_X,
                "edit.mirror_vertical" => Orient::FLIP_Y,
                _ => unreachable!(),
            };
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Orient", cx);
            focus_sheet(&env.ws, cx);
            dispatch_spec("edit.select_all", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            let before_rev = cx.update(|_, cx| {
                env.ws
                    .read(cx)
                    .active_document()
                    .unwrap()
                    .read(cx)
                    .doc()
                    .read(cx)
                    .revision()
            });
            dispatch_spec(spec_id, cx);
            let (after_rev, after_orient) = cx.update(|_, cx| {
                let doc = env
                    .ws
                    .read(cx)
                    .active_document()
                    .unwrap()
                    .read(cx)
                    .doc()
                    .read(cx);
                let orient = doc.parts().next().map(|(_, p)| p.orient);
                (doc.revision(), orient)
            });
            if after_rev <= before_rev || after_orient != Some(expected_orient) {
                return Err(format!(
                    "{spec_id} expected rev > {before_rev} & orient {expected_orient:?}, got rev={after_rev} orient={after_orient:?}"
                ));
            }
            Ok(())
        }
        "view.zoom_in" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Zoom", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            let before =
                cx.update(|_, cx| env.ws.read(cx).canvas().unwrap().read(cx).camera().zoom());
            dispatch_spec(spec_id, cx);
            settle_camera_animation(cx);
            let after =
                cx.update(|_, cx| env.ws.read(cx).canvas().unwrap().read(cx).camera().zoom());
            if after.partial_cmp(&before) != Some(std::cmp::Ordering::Greater) {
                return Err(format!(
                    "view.zoom_in expected zoom > {before}, got {after}"
                ));
            }
            Ok(())
        }
        "view.zoom_out" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Zoom", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            let before =
                cx.update(|_, cx| env.ws.read(cx).canvas().unwrap().read(cx).camera().zoom());
            dispatch_spec(spec_id, cx);
            settle_camera_animation(cx);
            let after =
                cx.update(|_, cx| env.ws.read(cx).canvas().unwrap().read(cx).camera().zoom());
            if after.partial_cmp(&before) != Some(std::cmp::Ordering::Less) {
                return Err(format!(
                    "view.zoom_out expected zoom < {before}, got {after}"
                ));
            }
            Ok(())
        }
        "view.zoom_area" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "ZoomArea", cx);
            focus_sheet(&env.ws, cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            dispatch_spec(spec_id, cx);
            let tool = cx.update(|_, cx| env.ws.read(cx).canvas().unwrap().read(cx).tool(cx));
            if tool != Tool::ZoomArea {
                return Err(format!(
                    "view.zoom_area dispatched on real Shell left active tool at {tool:?} instead of Tool::ZoomArea"
                ));
            }
            Ok(())
        }
        "view.zoom_fit" => {
            let (env, cx) = open_real_shell(build_resistor_divider_doc(), "Fit", cx);
            dispatch_spec("view.zoom_in", cx);
            settle_camera_animation(cx);
            dispatch_spec("view.zoom_in", cx);
            settle_camera_animation(cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            let before = cx.update(|_, cx| {
                let cam = env.ws.read(cx).canvas().unwrap().read(cx).camera();
                (cam.zoom(), cam.world_to_screen(Pt::ZERO))
            });
            dispatch_spec(spec_id, cx);
            settle_camera_animation(cx);
            let after = cx.update(|_, cx| {
                let cam = env.ws.read(cx).canvas().unwrap().read(cx).camera();
                (cam.zoom(), cam.world_to_screen(Pt::ZERO))
            });
            if (after.0 - before.0).abs() < 1e-6 && after.1 == before.1 {
                return Err(format!(
                    "view.zoom_fit did not change camera: before={before:?}, after={after:?}"
                ));
            }
            Ok(())
        }
        "view.fullscreen" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Fullscreen", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            let (before_state, before_win) = cx.update(|window, cx| {
                (
                    env.ws
                        .read(cx)
                        .command_state()
                        .unwrap()
                        .read(cx)
                        .full_screen,
                    window.is_fullscreen(),
                )
            });
            dispatch_spec(spec_id, cx);
            let (after_state, after_win) = cx.update(|window, cx| {
                (
                    env.ws
                        .read(cx)
                        .command_state()
                        .unwrap()
                        .read(cx)
                        .full_screen,
                    window.is_fullscreen(),
                )
            });
            if after_state == before_state && after_win == before_win {
                return Err(format!(
                    "view.fullscreen dispatched on real Shell changed neither CommandState::full_screen ({before_state}) nor window.is_fullscreen() ({before_win})"
                ));
            }
            Ok(())
        }
        "view.toolbox" | "view.spreadsheet" | "view.results" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Dock", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            let read_flag = |cx: &mut VisualTestContext| {
                cx.update(|_, cx| {
                    let s = env.ws.read(cx).command_state().unwrap().read(cx);
                    match spec_id {
                        "view.toolbox" => s.toolbox,
                        "view.spreadsheet" => s.spreadsheet,
                        "view.results" => s.results,
                        _ => unreachable!(),
                    }
                })
            };
            let before = read_flag(cx);
            dispatch_spec(spec_id, cx);
            let after = read_flag(cx);
            if after == before {
                return Err(format!(
                    "{spec_id} did not toggle dock visibility (stayed {before})"
                ));
            }
            Ok(())
        }
        "view.theme.graphite" | "view.theme.gray" | "view.theme.system" => {
            let target = match spec_id {
                "view.theme.graphite" => ThemeChoice::Graphite,
                "view.theme.gray" => ThemeChoice::Gray,
                "view.theme.system" => ThemeChoice::System,
                _ => unreachable!(),
            };
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Theme", cx);
            // Ensure we start from a different theme so switching causes an observable change.
            if target == ThemeChoice::Graphite {
                dispatch_spec("view.theme.gray", cx);
            }
            assert_spec_enabled(&env.ws, spec_id, cx);
            let before = cx.update(|_, cx| env.ws.read(cx).command_state().unwrap().read(cx).theme);
            dispatch_spec(spec_id, cx);
            let after = cx.update(|_, cx| env.ws.read(cx).command_state().unwrap().read(cx).theme);
            if before == target || after != target {
                return Err(format!(
                    "{spec_id} expected theme {before:?} -> {target:?}, got {after:?}"
                ));
            }
            Ok(())
        }
        "place.wire" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Wire", cx);
            focus_sheet(&env.ws, cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            dispatch_spec(spec_id, cx);
            let tool = cx.update(|_, cx| env.ws.read(cx).canvas().unwrap().read(cx).tool(cx));
            if tool != Tool::Wire {
                return Err(format!("place.wire expected Tool::Wire, got {tool:?}"));
            }
            Ok(())
        }
        "place.select" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Select", cx);
            focus_sheet(&env.ws, cx);
            dispatch_spec("place.wire", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            dispatch_spec(spec_id, cx);
            let tool = cx.update(|_, cx| env.ws.read(cx).canvas().unwrap().read(cx).tool(cx));
            if tool != Tool::Select {
                return Err(format!("place.select expected Tool::Select, got {tool:?}"));
            }
            Ok(())
        }
        "simulate.transient" | "simulate.ac_sweep" | "simulate.dc_sweep" | "simulate.dc_op" => {
            let target = match spec_id {
                "simulate.transient" => AnalysisChoice::Transient,
                "simulate.ac_sweep" => AnalysisChoice::AcSweep,
                "simulate.dc_sweep" => AnalysisChoice::DcSweep,
                "simulate.dc_op" => AnalysisChoice::DcOp,
                _ => unreachable!(),
            };
            let (env, cx) = open_real_shell(build_resistor_divider_doc(), "Sim", cx);
            if target == AnalysisChoice::Transient {
                dispatch_spec("simulate.dc_op", cx);
            }
            assert_spec_enabled(&env.ws, spec_id, cx);
            let before = cx.update(|_, cx| {
                env.ws
                    .read(cx)
                    .sim_controller()
                    .unwrap()
                    .read(cx)
                    .analysis()
            });
            dispatch_spec(spec_id, cx);
            let (ctrl_analysis, state_analysis) = cx.update(|_, cx| {
                (
                    env.ws
                        .read(cx)
                        .sim_controller()
                        .unwrap()
                        .read(cx)
                        .analysis(),
                    env.ws.read(cx).command_state().unwrap().read(cx).analysis,
                )
            });
            if before == target || ctrl_analysis != target || state_analysis != target {
                return Err(format!(
                    "{spec_id} expected analysis {before:?} -> {target:?}, got ctrl={ctrl_analysis:?} state={state_analysis:?}"
                ));
            }
            Ok(())
        }
        "simulate.engine" => {
            let (env, cx) = open_real_shell(build_resistor_divider_doc(), "Engine", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            let before =
                cx.update(|_, cx| env.ws.read(cx).sim_controller().unwrap().read(cx).engine());
            let expected = before.toggled();
            dispatch_spec(spec_id, cx);
            let (ctrl_engine, state_engine) = cx.update(|_, cx| {
                (
                    env.ws.read(cx).sim_controller().unwrap().read(cx).engine(),
                    env.ws.read(cx).command_state().unwrap().read(cx).engine,
                )
            });
            if ctrl_engine != expected || state_engine != expected {
                return Err(format!(
                    "simulate.engine expected {expected:?}, got ctrl={ctrl_engine:?} state={state_engine:?}"
                ));
            }
            Ok(())
        }
        "simulate.run" => {
            // Run real RIS-C DC OP on the resistor divider and wait for a real SimResult.
            let (env, cx) = open_real_shell(build_resistor_divider_doc(), "Divider", cx);
            // Switch to bundled RIS-C preview via the real action so no external DLL is required.
            let engine =
                cx.update(|_, cx| env.ws.read(cx).sim_controller().unwrap().read(cx).engine());
            if engine != EngineChoice::RiscPreview {
                dispatch_spec("simulate.engine", cx);
            }
            dispatch_spec("simulate.dc_op", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            let before_gen =
                cx.update(|_, cx| env.ws.read(cx).sim_controller().unwrap().read(cx).run_gen());
            dispatch_spec(spec_id, cx);

            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let done = cx.update(|_, cx| {
                    let ctrl = env.ws.read(cx).sim_controller().unwrap().read(cx);
                    match ctrl.phase() {
                        SimPhase::Completed { .. } => Ok(ctrl.last_result().is_some()),
                        SimPhase::Failed(f) => Err(format!("real RIS-C DC OP failed: {f:?}")),
                        _ => Ok(false),
                    }
                })?;
                if done {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err("simulate.run timed out waiting for real RIS-C DC OP".into());
                }
                std::thread::sleep(Duration::from_millis(10));
                cx.executor().advance_clock(Duration::from_millis(20));
                cx.run_until_parked();
            }

            let after_gen =
                cx.update(|_, cx| env.ws.read(cx).sim_controller().unwrap().read(cx).run_gen());
            if after_gen <= before_gen {
                return Err(format!(
                    "run_gen did not increment: {before_gen} -> {after_gen}"
                ));
            }
            Ok(())
        }
        "simulate.pause" => {
            // Start a real RIS-C Transient run on wien-oscillator-live.ron and dispatch Pause
            // immediately while Running (`SimController::pause` latches a pending pause until
            // the worker handle starts, so it transitions deterministically to Paused).
            let (env, cx) = open_real_shell(load_wien_live_doc(), "Wien", cx);
            let engine =
                cx.update(|_, cx| env.ws.read(cx).sim_controller().unwrap().read(cx).engine());
            if engine != EngineChoice::RiscPreview {
                dispatch_spec("simulate.engine", cx);
            }
            dispatch_spec("simulate.transient", cx);

            let run_spec = actions::action_spec("simulate.run").unwrap();
            let pause_spec = actions::action_spec("simulate.pause").unwrap();
            cx.update(|window, cx| {
                window.dispatch_action((run_spec.build)(), cx);
            });
            // Do not sleep before pausing: `sim_controller.run` enters SimState::Running
            // synchronously, making `simulate.pause` enabled immediately.
            let enabled_now = cx.update(|_, cx| {
                let s = *env.ws.read(cx).command_state().unwrap().read(cx);
                (pause_spec.enabled)(&s)
            });
            if !enabled_now {
                return Err("simulate.pause was not enabled while run was active".into());
            }
            cx.update(|window, cx| {
                window.dispatch_action((pause_spec.build)(), cx);
            });

            let deadline = Instant::now() + Duration::from_secs(10);
            let mut saw_paused = false;
            while Instant::now() < deadline {
                cx.run_until_parked();
                let phase = cx.update(|_, cx| {
                    env.ws
                        .read(cx)
                        .sim_controller()
                        .unwrap()
                        .read(cx)
                        .phase()
                        .clone()
                });
                match phase {
                    SimPhase::Paused { .. } => {
                        saw_paused = true;
                        break;
                    }
                    SimPhase::Failed(f) => return Err(format!("real RIS-C Wien failed: {f:?}")),
                    SimPhase::Completed { .. } => {
                        return Err("real RIS-C Wien finished before pause could engage".into());
                    }
                    _ => {}
                }
                std::thread::sleep(Duration::from_millis(5));
                cx.executor().advance_clock(Duration::from_millis(10));
            }
            // Clean up the paused worker thread so background tasks don't linger.
            dispatch_spec("simulate.stop", cx);
            if !saw_paused {
                return Err("simulate.pause did not reach SimPhase::Paused".into());
            }
            Ok(())
        }
        "simulate.stop" => {
            let (env, cx) = open_real_shell(load_wien_live_doc(), "WienStop", cx);
            let engine =
                cx.update(|_, cx| env.ws.read(cx).sim_controller().unwrap().read(cx).engine());
            if engine != EngineChoice::RiscPreview {
                dispatch_spec("simulate.engine", cx);
            }
            dispatch_spec("simulate.transient", cx);

            let run_spec = actions::action_spec("simulate.run").unwrap();
            let stop_spec = actions::action_spec("simulate.stop").unwrap();
            cx.update(|window, cx| {
                window.dispatch_action((run_spec.build)(), cx);
            });
            let enabled_now = cx.update(|_, cx| {
                let s = *env.ws.read(cx).command_state().unwrap().read(cx);
                (stop_spec.enabled)(&s)
            });
            if !enabled_now {
                return Err("simulate.stop was not enabled while run was active".into());
            }
            cx.update(|window, cx| {
                window.dispatch_action((stop_spec.build)(), cx);
            });
            cx.run_until_parked();
            let (phase, sim_state) = cx.update(|_, cx| {
                (
                    env.ws
                        .read(cx)
                        .sim_controller()
                        .unwrap()
                        .read(cx)
                        .phase()
                        .clone(),
                    env.ws.read(cx).command_state().unwrap().read(cx).sim,
                )
            });
            if !matches!(phase, SimPhase::Idle) || sim_state != SimState::Idle {
                return Err(format!(
                    "simulate.stop expected Idle, got phase={phase:?} state={sim_state:?}"
                ));
            }
            Ok(())
        }
        "tools.ask_before_agent_edits" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Agent", cx);
            let host = cx.update(|window, cx| {
                let host = cx.new(|_| {
                    AgentHost::new(
                        window.window_handle(),
                        env.ws.downgrade(),
                        approval::app_policy(Roots::empty()),
                    )
                });
                let session = host.update(cx, |h, _| h.open_session());
                host.update(cx, |h, cx| {
                    h.set_shell(env.shell.downgrade(), cx);
                    h.set_session_tier1_auto_approve(session, true, cx);
                });
                host
            });
            cx.run_until_parked();
            assert_spec_enabled(&env.ws, spec_id, cx);
            dispatch_spec(spec_id, cx);
            let (state_flag, host_flag) = cx.update(|_, cx| {
                (
                    env.ws
                        .read(cx)
                        .command_state()
                        .unwrap()
                        .read(cx)
                        .agent_auto_approve,
                    host.read(cx).any_tier1_auto_approve(),
                )
            });
            if state_flag || host_flag {
                return Err(format!(
                    "tools.ask_before_agent_edits failed to clear auto-approve: state={state_flag}, host={host_flag}"
                ));
            }
            Ok(())
        }
        "window.next_tab" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Tab 1", cx);
            dispatch_spec("file.new", cx);
            // Activate tab 0 so NextTab moves 0 -> 1.
            cx.update(|window, cx| {
                env.ws.update(cx, |ws, cx| ws.activate(0, window, cx));
            });
            cx.run_until_parked();
            assert_spec_enabled(&env.ws, spec_id, cx);
            dispatch_spec(spec_id, cx);
            let active = cx.update(|_, cx| env.ws.read(cx).active_index());
            if active != Some(1) {
                return Err(format!(
                    "window.next_tab expected active_index Some(1), got {active:?}"
                ));
            }
            Ok(())
        }
        "window.previous_tab" => {
            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Tab 1", cx);
            dispatch_spec("file.new", cx);
            // Active tab is now 1; PreviousTab moves 1 -> 0.
            assert_spec_enabled(&env.ws, spec_id, cx);
            dispatch_spec(spec_id, cx);
            let active = cx.update(|_, cx| env.ws.read(cx).active_index());
            if active != Some(0) {
                return Err(format!(
                    "window.previous_tab expected active_index Some(0), got {active:?}"
                ));
            }
            Ok(())
        }
        id if id.starts_with("window.instrument.") => {
            let (kind, sheet_symbol_name) = match id {
                "window.instrument.multimeter" => {
                    (InstrumentKind::Multimeter, Some("Instrument-Omnia-XMM"))
                }
                "window.instrument.function_generator" => (InstrumentKind::FunctionGenerator, None),
                "window.instrument.wattmeter" => (InstrumentKind::Wattmeter, None),
                "window.instrument.oscilloscope" => {
                    (InstrumentKind::Oscilloscope, Some("Instrument-Omnia-XSC"))
                }
                "window.instrument.four_channel_scope" => (InstrumentKind::FourChannelScope, None),
                "window.instrument.bode_plotter" => {
                    (InstrumentKind::BodePlotter, Some("Instrument-Omnia-XBP"))
                }
                "window.instrument.frequency_counter" => (InstrumentKind::FrequencyCounter, None),
                "window.instrument.word_generator" => (InstrumentKind::WordGenerator, None),
                "window.instrument.logic_analyzer" => (InstrumentKind::LogicAnalyzer, None),
                "window.instrument.logic_converter" => (InstrumentKind::LogicConverter, None),
                "window.instrument.iv_analyzer" => (InstrumentKind::IvAnalyzer, None),
                "window.instrument.distortion_analyzer" => {
                    (InstrumentKind::DistortionAnalyzer, None)
                }
                "window.instrument.spectrum_analyzer" => (InstrumentKind::SpectrumAnalyzer, None),
                "window.instrument.network_analyzer" => (InstrumentKind::NetworkAnalyzer, None),
                "window.instrument.probe" => (InstrumentKind::Probe, None),
                other => return Err(format!("unmapped instrument action `{other}`")),
            };

            let (env, cx) = open_real_shell(build_single_resistor_doc(), "Inst", cx);
            assert_spec_enabled(&env.ws, spec_id, cx);
            dispatch_spec(spec_id, cx);
            if let Some(sym_name) = sheet_symbol_name {
                let expected_sym = SymbolLibrary::builtin()
                    .by_name(sym_name)
                    .ok_or_else(|| format!("missing builtin symbol `{sym_name}`"))?;
                let tool = cx.update(|_, cx| env.ws.read(cx).canvas().unwrap().read(cx).tool(cx));
                if tool != Tool::Place(expected_sym) {
                    return Err(format!(
                        "{spec_id} on sheet without placed instrument expected Tool::Place({expected_sym:?}), got {tool:?}"
                    ));
                }
            } else {
                let open = cx.update(|_, cx| {
                    env.ws
                        .read(cx)
                        .instrument_layer()
                        .unwrap()
                        .read(cx)
                        .is_open(kind)
                });
                if !open {
                    return Err(format!(
                        "{spec_id} did not open floating frame for {kind:?}"
                    ));
                }
            }
            Ok(())
        }
        other => Err(format!("no real-Shell verifier implemented for `{other}`")),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// `VINV1`: every `ActionSpec` in `ACTIONS` has a unique contract, no stale contracts exist,
/// and every `KNOWN_FAILURES` entry refers to a real action.
#[test]
fn v1_1_vinv1_every_action_in_registry_has_contract() {
    let registry_ids: BTreeSet<&str> = ACTIONS.iter().map(|s| s.id).collect();
    assert_eq!(
        registry_ids.len(),
        ACTIONS.len(),
        "ACTIONS registry contains duplicate ids"
    );

    let mut contract_ids = BTreeSet::new();
    for c in ACTION_CONTRACTS {
        assert!(
            contract_ids.insert(c.id),
            "duplicate contract entry for `{}`",
            c.id
        );
    }

    let missing: Vec<&str> = registry_ids.difference(&contract_ids).copied().collect();
    let stale: Vec<&str> = contract_ids.difference(&registry_ids).copied().collect();
    assert!(
        missing.is_empty(),
        "VINV1 violated: new ACTIONS missing from ACTION_CONTRACTS: {missing:?}"
    );
    assert!(
        stale.is_empty(),
        "VINV1 violated: stale entries in ACTION_CONTRACTS not in ACTIONS: {stale:?}"
    );

    let mut kf_ids = BTreeSet::new();
    for kf in KNOWN_FAILURES {
        assert!(
            kf_ids.insert(kf.id),
            "duplicate KNOWN_FAILURES id `{}`",
            kf.id
        );
        assert!(
            registry_ids.contains(kf.action_id),
            "KNOWN_FAILURES `{}` names unknown action `{}`",
            kf.id,
            kf.action_id
        );
    }
}

/// `VINV5`: the `xfail` evaluator fails when a known failure starts passing and fails when an
/// unlisted action fails.
#[test]
fn v1_1_vinv5_xfail_guard_rejects_unexpected_pass() {
    let unexpected_pass = evaluate_outcome("view.fullscreen", Ok(()));
    assert!(
        unexpected_pass.is_err(),
        "VINV5: passing xfail entry must fail the run"
    );
    assert!(
        unexpected_pass.unwrap_err().contains("UNEXPECTED PASS"),
        "VINV5: error message must clearly flag unexpected pass"
    );

    assert_eq!(
        evaluate_outcome("view.fullscreen", Err("still dead".into())),
        Ok(EvalOutcome::ExpectedFailure("xfail.view.fullscreen"))
    );
    assert_eq!(
        evaluate_outcome("file.new", Ok(())),
        Ok(EvalOutcome::Passed)
    );
    assert!(evaluate_outcome("file.new", Err("broken".into())).is_err());
}

/// `VTC1` / `VINV2`: Intentionally disabled actions remain disabled across reachable screens
/// and perform zero mutations when dispatched on the real `Shell`.
#[gpui::test]
fn v1_1_intentionally_disabled_actions_stay_disabled_and_noop(cx: &mut TestAppContext) {
    let (env, cx) = open_real_shell(build_single_resistor_doc(), "DisabledCheck", cx);
    let disabled_ids: Vec<&str> = ACTION_CONTRACTS
        .iter()
        .filter(|c| c.kind == ContractKind::IntentionallyDisabled)
        .map(|c| c.id)
        .collect();
    assert!(!disabled_ids.is_empty());

    let state_entity = cx.update(|_, cx| env.ws.read(cx).command_state().unwrap().clone());
    for screen in [
        ScreenKind::Workspace,
        ScreenKind::Home,
        ScreenKind::FirstBoot,
    ] {
        cx.update(|_, cx| {
            state_entity.update(cx, |s, cx| {
                s.screen = screen;
                cx.notify();
            });
        });
        cx.run_until_parked();

        for id in &disabled_ids {
            let spec = actions::action_spec(id).unwrap();
            let before = cx.update(|_, cx| {
                let ws = env.ws.read(cx);
                let doc = ws.active_document().unwrap().read(cx);
                (
                    *state_entity.read(cx),
                    doc.doc().read(cx).revision(),
                    ws.documents().len(),
                    env.shell.read(cx).has_open_modal(cx),
                )
            });
            assert!(
                !(spec.enabled)(&before.0),
                "intentionally disabled action `{id}` was enabled on {screen:?}"
            );
            dispatch_spec(id, cx);
            assert!(!cx.did_prompt_for_paths(), "{id}");
            assert!(!cx.did_prompt_for_new_path(), "{id}");
            let after = cx.update(|_, cx| {
                let ws = env.ws.read(cx);
                let doc = ws.active_document().unwrap().read(cx);
                (
                    *state_entity.read(cx),
                    doc.doc().read(cx).revision(),
                    ws.documents().len(),
                    env.shell.read(cx).has_open_modal(cx),
                )
            });
            assert_eq!(
                after, before,
                "disabled action `{id}` mutated state on {screen:?}"
            );
        }
    }
}

/// `VTC1` / `VINV2` / `VINV5`: Sweep every enabled `ActionSpec` in `ACTIONS` against the real
/// `Shell`. Every non-xfail action must satisfy its production post-condition, and every xfail
/// entry must still fail until fixed.
#[gpui::test]
fn v1_1_real_shell_enabled_action_sweep(cx: &mut TestAppContext) {
    let mut passed = 0usize;
    let mut xfailed = Vec::new();
    let mut failures = Vec::new();

    for contract in ACTION_CONTRACTS
        .iter()
        .filter(|c| c.kind == ContractKind::Enabled)
    {
        let raw = verify_enabled_action(contract.id, cx);
        match evaluate_outcome(contract.id, raw) {
            Ok(EvalOutcome::Passed) => passed += 1,
            Ok(EvalOutcome::ExpectedFailure(kf_id)) => xfailed.push(kf_id),
            Err(err) => failures.push(err),
        }
    }

    assert!(
        failures.is_empty(),
        "VTC1 real-Shell action sweep failures ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!(
        xfailed.len(),
        KNOWN_FAILURES.len(),
        "every KNOWN_FAILURES entry must be exercised during the sweep"
    );
    assert_eq!(
        passed + xfailed.len(),
        ACTION_CONTRACTS
            .iter()
            .filter(|c| c.kind == ContractKind::Enabled)
            .count()
    );
}

/// `VTC1` dynamic actions (`PlacePart` and `OpenRecent`) + live sheet-instrument open path
/// (`XSC1` already placed on `wien-oscillator-live.ron`).
#[gpui::test]
fn v1_1_real_shell_dynamic_actions_and_placed_instrument_open(cx: &mut TestAppContext) {
    // 1. PlacePart enters Tool::Place(symbol) on the active canvas.
    let (env, cx) = open_real_shell(build_single_resistor_doc(), "Dynamic", cx);
    let resistor_sym = SymbolLibrary::builtin()
        .by_name("Resistor-IEEE-Standard")
        .expect("builtin Resistor symbol");
    cx.update(|window, cx| {
        window.dispatch_action(
            Box::new(PlacePart {
                symbol: resistor_sym,
            }),
            cx,
        );
    });
    cx.run_until_parked();
    let tool = cx.update(|_, cx| env.ws.read(cx).canvas().unwrap().read(cx).tool(cx));
    assert_eq!(
        tool,
        Tool::Place(resistor_sym),
        "PlacePart must enter Tool::Place(symbol)"
    );

    // 2. OpenRecent opens a previously opened file from RecentFiles into a new tab.
    let saved = write_temp_omnia(
        &env.temp_root,
        "recent-divider.omnia",
        &build_resistor_divider_doc(),
    );
    dispatch_spec("file.open", cx);
    assert!(cx.did_prompt_for_paths());
    let pick = saved.clone();
    cx.simulate_path_prompt_response(move |_| Some(vec![pick]));
    cx.run_until_parked();
    // Close the opened tab so OpenRecent genuinely reloads it from disk.
    dispatch_spec("file.close_tab", cx);
    let tabs_before_recent = cx.update(|_, cx| env.ws.read(cx).documents().len());
    cx.update(|window, cx| {
        window.dispatch_action(Box::new(OpenRecent { index: 0 }), cx);
    });
    cx.run_until_parked();
    let (tabs_after_recent, active_parts) = cx.update(|_, cx| {
        (
            env.ws.read(cx).documents().len(),
            env.ws.read(cx).active_counts().map(|(p, _)| p),
        )
    });
    assert_eq!(tabs_after_recent, tabs_before_recent + 1);
    assert_eq!(
        active_parts,
        Some(4),
        "OpenRecent must load the 4-part divider"
    );

    // 3. Dispatching ToggleInstrument for a sheet instrument already present on the schematic
    // opens its live floating instrument frame instead of entering placement mode.
    let (wien_env, cx) = open_real_shell(load_wien_live_doc(), "WienInst", cx);
    dispatch_spec("window.instrument.oscilloscope", cx);
    let (scope_open, has_scope_view) = cx.update(|_, cx| {
        let ws = wien_env.ws.read(cx);
        (
            ws.instrument_layer()
                .unwrap()
                .read(cx)
                .is_open(InstrumentKind::Oscilloscope),
            ws.oscilloscope_view().is_some(),
        )
    });
    assert!(
        scope_open && has_scope_view,
        "window.instrument.oscilloscope on a sheet with placed XSC1 must open the live OscilloscopeView"
    );
}
