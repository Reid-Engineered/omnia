//! A4.5 app-mode agent-load benchmark (`bench run --sheet 1k --script pan --agent-load`;
//! `mcp-plan.md` §3 `AB3`, §11.6.1 `D8`, `B3`, `B5`, `B9`, `AINV1`, `AINV13`).
//!
//! Mounts the full app-mode stack (`Shell` + `Workspace` + `Document` + `SheetCanvas` +
//! `OverlayView` + `AgentHost` with `approval::app_policy` and session Tier-1 auto-approve)
//! using public APIs only. While the driver continuously pans (or zooms) the sheet on every
//! frame, a foreground task submits one deterministic multi-operation `apply` batch per second
//! through the full wire codec (`Request::from_slice` -> `AgentHost::submit` -> off-thread
//! `Doc::fork()` preview/diff/ghost -> UI-thread `Doc::apply` commit -> `Response::to_json`).

use crate::alloc::AllocCounts;
use crate::driver::Script;
use crate::generate::{StressSheet, generate};
use crate::harness::{RunConfig, RunReportInput, build_run_report, fullscreen_requested, watchdog};
use crate::hover::BenchOverlayScope;
use crate::scene::{STRESS_SEED, Sheet};
use crate::stats::Summary;
use crate::trace::FrameTrace;
use gpui::{
    App, AppContext as _, Bounds, Entity, FrameDurationSnapshot, Modifiers, MouseMoveEvent, Pixels,
    PlatformInput, Point, ScrollDelta, ScrollEvent, Window, WindowBounds, WindowOptions, point, px,
    size,
};
use omnia_agent::{
    Operation, Output, Request, Roots, SessionId,
    schema::{ApplyArgs, DocId, EditOp, ItemRef, Point as WirePoint, TextFieldName},
};
use omnia_app::{
    AgentHost, PrefsPath, RecentFilesPath, Shell, WindowStatePath, Workspace,
    agent_activity::ClientKind,
    approval,
    document::Document,
    persist::{Prefs, RecentFiles},
    recovery::RecoveryDir,
    theme::ActiveTheme,
};
use omnia_doc::{Doc, GRID_NM, ItemId, PartId, Pt, TextField};
use serde_json::{Map, Value, json};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// AB3 agent cadence: one `apply` batch per second.
pub const AGENT_BATCH_INTERVAL: Duration = Duration::from_secs(1);

/// Number of visible parts near the sheet origin moved in each agent batch.
pub const AGENT_BATCH_MOVE_PARTS: usize = 4;

/// Logical pixels the pan script moves the sheet per frame (matches `ui::run_shell`).
const PAN_STEP_PX: f32 = 2.0;

/// Frames per leg of the pan script's back-and-forth pan (matches `ui::run_shell`).
const PAN_LEG: u32 = 60;

/// Frames the zoom script spends zooming in, then out, by one wheel line per frame.
const ZOOM_HALF_PERIOD: u32 = 30;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempStateDir {
    root: PathBuf,
}

impl TempStateDir {
    fn new(tag: &str) -> Result<Self, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "omnia-bench-{tag}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(root.join("recovery"))
            .map_err(|e| format!("create temp state dir {}: {e}", root.display()))?;
        Ok(Self { root })
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn recovery_dir(&self) -> PathBuf {
        self.root.join("recovery")
    }

    fn cleanup(&self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Drop for TempStateDir {
    fn drop(&mut self) {
        self.cleanup();
    }
}

// W5.1: synthetic stubs can face into their own symbol. Move connected
// wires with the part to preserve these legacy shapes without drawing them.
fn move_items(doc: &Doc, parts: &[PartId]) -> Vec<ItemId> {
    let mut wires = Vec::new();
    let mut connected = Vec::new();
    for &part in parts {
        for &pin in doc.pins(part).unwrap_or_default() {
            if let Some(net) = doc.net_at(pin) {
                doc.net_wires(net, &mut connected);
                wires.extend_from_slice(&connected);
            }
        }
    }
    wires.sort_unstable_by_key(|id| id.0);
    wires.dedup();
    parts
        .iter()
        .copied()
        .map(ItemId::Part)
        .chain(wires.into_iter().map(ItemId::Wire))
        .collect()
}

/// Picks up to `limit` movable parts closest to the sheet origin (`Pt::ZERO`),
/// breaking ties by lowest `PartId`. These parts lie inside the initial viewport so
/// `OverlayView::on_doc_change` (`D7`) treats agent edits as visible.
pub fn select_visible_parts(doc: &Doc, limit: usize, invert_follow: bool) -> Vec<PartId> {
    let mut ranked: Vec<(u128, PartId)> = doc
        .parts()
        .map(|(id, part)| {
            let dx = i128::from(part.at.x);
            let dy = i128::from(part.at.y);
            let dist2 = dx
                .saturating_mul(dx)
                .saturating_add(dy.saturating_mul(dy))
                .unsigned_abs();
            (dist2, id)
        })
        .collect();
    ranked.sort_unstable_by_key(|&(dist2, id)| (dist2, id.0));
    // W5.1: the synthetic sheets include inward-facing wire stubs. Select the
    // nearest group that can make the complete round trip under WD4, once at
    // setup. Keep the workload size, cadence, delta and all measured edits fixed.
    let follow = omnia_doc::prefs::WiringPrefs::default().follow_policy(invert_follow);
    let mut parts = Vec::new();
    let mut scratch = doc.fork();
    for (_, id) in ranked {
        if parts.len() == limit {
            break;
        }
        parts.push(id);
        let mut applied = 0;
        for step in [GRID_NM, -GRID_NM] {
            if scratch
                .apply(omnia_doc::Command::Move {
                    items: move_items(&scratch, &parts),
                    delta: Pt { x: step, y: step },
                    follow,
                })
                .is_err()
            {
                break;
            }
            applied += 1;
        }
        for _ in 0..applied {
            scratch.undo().expect("undo setup move");
        }
        if applied != 2 {
            parts.pop();
        }
    }
    parts
}

/// Builds one deterministic multi-operation `apply` batch for `batch_index` and round-trips it
/// through the strict `omnia-agent` JSON wire codec (`Request::from_slice`).
///
/// Even batches move `parts` and their attached wires by `(+GRID_NM, +GRID_NM)`, update the first part's value text,
/// and add a visible label near the origin. Odd batches move `parts` back by
/// `(-GRID_NM, -GRID_NM)`, update the value text, and delete the label added on the previous batch.
pub fn build_batch_request(
    doc_id: DocId,
    doc: &Doc,
    batch_index: u64,
    parts: &[PartId],
    pending_label: Option<ItemRef>,
    invert_follow: bool,
) -> Result<Request, String> {
    if parts.is_empty() {
        return Err("agent-load batch requires at least one part".into());
    }
    let delta = if batch_index.is_multiple_of(2) {
        Pt {
            x: GRID_NM,
            y: GRID_NM,
        }
    } else {
        Pt {
            x: -GRID_NM,
            y: -GRID_NM,
        }
    };
    let expected_revision = doc.revision();
    let mut operations = Vec::with_capacity(3);
    operations.push(EditOp::Move {
        items: move_items(doc, parts).into_iter().map(ItemRef).collect(),
        delta: WirePoint(delta),
        invert_follow,
    });
    operations.push(EditOp::SetText {
        item: ItemRef(ItemId::Part(parts[0])),
        field: TextFieldName(TextField::Value),
        text: format!("{}k", 10 + (batch_index % 10)),
    });
    if batch_index.is_multiple_of(2) {
        operations.push(EditOp::AddLabel {
            at: WirePoint(Pt {
                x: 0,
                y: 2 * GRID_NM,
            }),
            text: format!("AG_{batch_index}"),
        });
    } else if let Some(label) = pending_label {
        operations.push(EditOp::Delete {
            items: vec![label],
            with_wires: false,
        });
    }
    let req = Request::new(
        Operation::Apply(ApplyArgs {
            doc_id,
            expected_revision,
            operations,
            preview_id: None,
            circuit: None,
        }),
        None,
    )
    .map_err(|e| format!("build agent-load apply request: {e}"))?;
    let wire = req.to_json();
    Request::from_slice(wire.as_bytes()).map_err(|e| format!("decode agent-load wire request: {e}"))
}

#[derive(Default)]
struct AgentLoadStats {
    in_measurement: bool,
    stop: bool,
    warmup_submitted: u64,
    warmup_succeeded: u64,
    warmup_failed: u64,
    measured_submitted: u64,
    measured_succeeded: u64,
    measured_failed: u64,
    revision_start: u64,
    revision_end: u64,
    batch_latency_ms: Vec<f64>,
    last_error: Option<String>,
}

type Outcome = Rc<RefCell<Option<Result<Value, String>>>>;

fn install_shell_globals(state: &TempStateDir, cx: &mut App) -> Result<(), String> {
    ActiveTheme::install(cx);
    let prefs = Prefs {
        autosave: false,
        ..Prefs::default()
    };
    cx.set_global(prefs);
    cx.set_global(RecentFiles::default());
    cx.set_global(PrefsPath(state.root().join("prefs.ron")));
    cx.set_global(RecentFilesPath(state.root().join("recent.ron")));
    cx.set_global(WindowStatePath(state.root().join("window.ron")));
    cx.set_global(RecoveryDir(state.recovery_dir()));
    cx.bind_keys(omnia_app::keymap::default_bindings());
    omnia_app::load_fonts(cx).map_err(|e| format!("load bundled fonts: {e}"))?;
    Ok(())
}

fn shell_window_options(size_logical: (f32, f32), cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(size_logical.0), px(size_logical.1)), cx);
    let mut options = omnia_app::chrome::title_bar::window_options(bounds);
    options.window_min_size = Some(size(
        px(size_logical.0.min(960.0)),
        px(size_logical.1.min(600.0)),
    ));
    if fullscreen_requested() {
        options.window_bounds = Some(WindowBounds::Fullscreen(bounds));
        options.window_min_size = None;
    }
    options.inactive_frame_interval = None;
    options.low_power_frame_interval = None;
    options.thermal_frame_interval = None;
    options
}

fn mouse_move(position: Point<Pixels>) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent {
        position,
        pressed_button: None,
        modifiers: Modifiers::none(),
    })
}

struct AgentLoadDriver {
    config: RunConfig,
    scene_details: Value,
    shell: Entity<Shell>,
    doc: Entity<Document>,
    host: Entity<AgentHost>,
    session: SessionId,
    doc_id: DocId,
    target_parts: Vec<PartId>,
    invert_follow: bool,
    stats: Rc<RefCell<AgentLoadStats>>,
    agent_started: bool,
    startup: u32,
    anchor: Option<Point<Pixels>>,
    step: u32,
    draws_before_warmup: u64,
    baseline: Option<FrameDurationSnapshot>,
    sheet_paints_start: u64,
    previous_counts: AllocCounts,
    allocs: Vec<AllocCounts>,
    started: Instant,
    trace: Option<FrameTrace>,
    outcome: Outcome,
}

impl AgentLoadDriver {
    fn sheet_paints(&self, cx: &App) -> u64 {
        self.doc
            .read(cx)
            .canvas()
            .read(cx)
            .overlay()
            .map_or(0, |o| o.read(cx).sheet_paint_count(cx))
    }

    fn start_agent_loop(&mut self, cx: &mut App) {
        if self.agent_started {
            return;
        }
        self.agent_started = true;
        let host = self.host.clone();
        let doc = self.doc.clone();
        let session = self.session;
        let doc_id = self.doc_id;
        let target_parts = self.target_parts.clone();
        let invert_follow = self.invert_follow;
        let stats = self.stats.clone();

        cx.spawn(async move |cx| {
            let mut batch_index = 0u64;
            let mut pending_label: Option<ItemRef> = None;
            let mut next_tick = Instant::now();

            loop {
                let wait = next_tick.saturating_duration_since(Instant::now());
                if !wait.is_zero() {
                    cx.background_executor().timer(wait).await;
                }
                if stats.borrow().stop {
                    break;
                }

                let req = match cx.update(|cx| {
                    build_batch_request(
                        doc_id,
                        doc.read(cx).doc().read(cx),
                        batch_index,
                        &target_parts,
                        pending_label,
                        invert_follow,
                    )
                }) {
                    Ok(req) => req,
                    Err(err) => {
                        let mut s = stats.borrow_mut();
                        if s.in_measurement {
                            s.measured_failed += 1;
                        } else {
                            s.warmup_failed += 1;
                        }
                        s.last_error = Some(err);
                        break;
                    }
                };

                let was_measured = {
                    let mut s = stats.borrow_mut();
                    if s.in_measurement {
                        s.measured_submitted += 1;
                        true
                    } else {
                        s.warmup_submitted += 1;
                        false
                    }
                };

                let submitted_at = Instant::now();
                let task = cx.update(|cx| host.update(cx, |h, cx| h.submit(session, req, cx)));
                let response = task.await;
                let elapsed_ms = submitted_at.elapsed().as_secs_f64() * 1000.0;
                // Exercise canonical wire response serialization on every batch.
                let _wire_response = response.to_json();

                if stats.borrow().stop {
                    break;
                }

                match response.outcome() {
                    Ok(Output::Applied(edit)) => {
                        if batch_index.is_multiple_of(2) {
                            pending_label = edit
                                .change
                                .added
                                .iter()
                                .copied()
                                .find(|r| matches!(r.0, ItemId::Label(_)));
                        } else {
                            pending_label = None;
                        }
                        let mut s = stats.borrow_mut();
                        if was_measured {
                            s.measured_succeeded += 1;
                            s.batch_latency_ms.push(elapsed_ms);
                        } else {
                            s.warmup_succeeded += 1;
                        }
                    }
                    Ok(other) => {
                        let mut s = stats.borrow_mut();
                        if was_measured {
                            s.measured_failed += 1;
                        } else {
                            s.warmup_failed += 1;
                        }
                        s.last_error = Some(format!("unexpected apply outcome: {other:?}"));
                    }
                    Err(err) => {
                        let mut s = stats.borrow_mut();
                        if was_measured {
                            s.measured_failed += 1;
                        } else {
                            s.warmup_failed += 1;
                        }
                        s.last_error = Some(format!("agent apply failed: {err}"));
                    }
                }

                batch_index += 1;
                next_tick += AGENT_BATCH_INTERVAL;
                let now = Instant::now();
                if next_tick < now {
                    // Never burst back-to-back batches if a commit ran past the deadline.
                    next_tick = now + AGENT_BATCH_INTERVAL;
                }
            }
        })
        .detach();
    }

    fn fail(&mut self, error: String, window: &Window) -> bool {
        self.stats.borrow_mut().stop = true;
        *self.outcome.borrow_mut() = Some(Err(error));
        window.on_next_frame(|_, cx| cx.quit());
        false
    }

    fn step(&mut self, window: &mut Window, cx: &mut App) -> bool {
        if self.startup > 0 {
            self.startup -= 1;
            if let Some(ws) = self.shell.read(cx).workspace().cloned() {
                ws.update(cx, |_, cx| cx.notify());
            }
            return true;
        }
        if self.anchor.is_none() {
            let viewport = self.doc.read(cx).canvas().read(cx).viewport();
            if f32::from(viewport.size.width) <= 0.0 {
                return self.fail("the sheet area was not laid out".into(), window);
            }
            if let Some(overlay) = self.doc.read(cx).canvas().read(cx).overlay() {
                overlay.update(cx, |o, _| {
                    o.set_paint_scope(Some(Rc::new(BenchOverlayScope)));
                });
            }
            let centre = point(
                viewport.origin.x + viewport.size.width * 0.5,
                viewport.origin.y + viewport.size.height * 0.5,
            );
            self.anchor = Some(centre);
            window.dispatch_event(mouse_move(centre), cx);
            return true;
        }

        let warmup = self.config.warmup;
        let last = warmup + self.config.frames;
        let step = self.step;

        if step == 0 {
            self.draws_before_warmup = window
                .frame_duration_snapshot()
                .draw_duration_histogram
                .len();
            self.start_agent_loop(cx);
        }

        if step == warmup {
            self.baseline = Some(window.frame_duration_snapshot());
            self.sheet_paints_start = self.sheet_paints(cx);
            self.previous_counts = AllocCounts::now();
            self.started = Instant::now();
            let rev = self.doc.read(cx).doc().read(cx).revision();
            let mut s = self.stats.borrow_mut();
            s.in_measurement = true;
            s.revision_start = rev;
        } else if step > warmup && step <= last {
            let counts = AllocCounts::now();
            self.allocs.push(counts.since(self.previous_counts));
            self.previous_counts = counts;
        }

        if step == last {
            let rev = self.doc.read(cx).doc().read(cx).revision();
            {
                let mut s = self.stats.borrow_mut();
                s.stop = true;
                s.in_measurement = false;
                s.revision_end = rev;
            }
            let session = self.session;
            self.host.update(cx, |host, cx| {
                host.detach_session(session, cx);
            });
            let report = self.report(window, cx);
            *self.outcome.borrow_mut() = Some(report);
            window.on_next_frame(|_, cx| cx.quit());
            return false;
        }

        let anchor = self.anchor.unwrap_or_default();
        match self.config.script {
            Script::Pan => {
                let sign = if (step / PAN_LEG).is_multiple_of(2) {
                    1.0
                } else {
                    -1.0
                };
                let d = px(sign * PAN_STEP_PX);
                window.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position: anchor,
                        delta: ScrollDelta::Pixels(point(d, d * 0.5)),
                        ..Default::default()
                    }),
                    cx,
                );
            }
            Script::Zoom => {
                let inward = (step / ZOOM_HALF_PERIOD).is_multiple_of(2);
                window.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position: anchor,
                        delta: ScrollDelta::Lines(point(0.0, if inward { 1.0 } else { -1.0 })),
                        ..Default::default()
                    }),
                    cx,
                );
            }
            _ => {}
        }

        self.step += 1;
        true
    }

    fn report(&mut self, window: &Window, cx: &App) -> Result<Value, String> {
        let base = self.baseline.as_ref().ok_or("no baseline snapshot")?;
        let sheet_paints = self
            .sheet_paints(cx)
            .saturating_sub(self.sheet_paints_start);
        let wall_s = self.started.elapsed().as_secs_f64();

        let mut extra_metrics = Map::new();
        extra_metrics.insert("sheet_paints".into(), json!(sheet_paints));

        let mut extra_warnings = Vec::new();
        let mut s = self.stats.borrow_mut();
        if s.warmup_failed > 0 || s.measured_failed > 0 {
            extra_warnings.push(format!(
                "agent batches failed (warmup={}, measured={}): {}",
                s.warmup_failed,
                s.measured_failed,
                s.last_error.as_deref().unwrap_or("unknown error")
            ));
        }
        if wall_s >= 1.5 && s.measured_succeeded == 0 {
            extra_warnings.push(format!(
                "no agent batches committed during {wall_s:.2} s measured window"
            ));
        }
        let batch_latency = Summary::from_samples(&mut s.batch_latency_ms)
            .map_or(Value::Null, |summary| summary.to_json());
        let agent_summary = json!({
            "interval_ms": AGENT_BATCH_INTERVAL.as_millis() as u64,
            "moved_parts": self.target_parts.len(),
            "workload": "W5.1-connected-wires",
            "part_ids": self.target_parts.iter().map(|id| id.0).collect::<Vec<_>>(),
            "warmup_submitted": s.warmup_submitted,
            "warmup_succeeded": s.warmup_succeeded,
            "warmup_failed": s.warmup_failed,
            "measured_submitted": s.measured_submitted,
            "measured_succeeded": s.measured_succeeded,
            "measured_failed": s.measured_failed,
            "revision_start": s.revision_start,
            "revision_end": s.revision_end,
            "revision_delta": s.revision_end.saturating_sub(s.revision_start),
            "batch_latency_ms": batch_latency,
            "last_error": s.last_error,
        });
        drop(s);

        let mut report = build_run_report(RunReportInput {
            config: self.config,
            scene_details: Some(self.scene_details.clone()),
            window,
            cx,
            base,
            draws_before_warmup: self.draws_before_warmup,
            allocs: &self.allocs,
            paint_ms: &mut [],
            paint_sampling: "shell-canvas",
            paint_samples: sheet_paints as usize,
            started: self.started,
            trace: self.trace.as_mut(),
            extra_metrics,
            extra_warnings,
        })?;
        report["agent_load"] = agent_summary;
        Ok(report)
    }
}

fn schedule_agent_load_step(window: &Window, driver: Rc<RefCell<AgentLoadDriver>>) {
    window.on_next_frame(move |window, cx| {
        let keep_going = driver.borrow_mut().step(window, cx);
        if keep_going {
            schedule_agent_load_step(window, driver);
        }
    });
}

/// Runs `bench run --sheet <S> --script pan|zoom --agent-load` (`AB3`, `A4.5`).
pub fn run_agent_load(config: RunConfig) -> Result<Value, String> {
    let Sheet::Stress(stress) = config.sheet else {
        return Err(
            "--agent-load needs a generated document (100, 1k, 10k, dense, or text)".into(),
        );
    };
    if !matches!(config.script, Script::Pan | Script::Zoom) {
        return Err("--agent-load supports --script pan or --script zoom".into());
    }
    let tracing = std::env::var_os("OMNIA_BENCH_TRACE").is_some();
    let enabled_trace = tracing && gpui::set_trace_enabled(true);

    watchdog(
        "run --agent-load",
        Duration::from_secs(60) + Duration::from_millis(100) * (config.frames + config.warmup),
    );

    let state = Rc::new(TempStateDir::new("agent-load")?);
    let doc_value = generate(stress, STRESS_SEED);
    let invert_follow = stress == StressSheet::DenseWiring;
    let target_parts = select_visible_parts(&doc_value, AGENT_BATCH_MOVE_PARTS, invert_follow);
    if target_parts.len() != AGENT_BATCH_MOVE_PARTS {
        return Err("stress sheet lacks a complete movable agent-load group".into());
    }
    let (parts, wires) = stress.counts();
    let scene_details = json!({ "seed": STRESS_SEED, "parts": parts, "wires": wires });

    let outcome: Outcome = Rc::new(RefCell::new(None));
    let slot = outcome.clone();
    #[cfg(target_os = "macos")]
    let quit_slot = outcome.clone();
    let state_for_app = state.clone();
    let frames = config.frames as usize;

    omnia_app::application().run(move |cx: &mut App| {
        let cleanup_state = state_for_app.clone();
        cx.on_app_quit(move |_| {
            cleanup_state.cleanup();
            #[cfg(target_os = "macos")]
            crate::harness::flush_macos_outcome("run", &quit_slot);
            async {}
        })
        .detach();

        if let Err(err) = install_shell_globals(&state_for_app, cx) {
            *slot.borrow_mut() = Some(Err(err));
            cx.quit();
            return;
        }

        let options = shell_window_options(config.size, cx);
        let window_slot = slot.clone();
        let opened = cx.open_window(options, move |window, cx| {
            #[cfg(not(target_os = "linux"))]
            window.resize(size(px(config.size.0), px(config.size.1)));
            let trace = tracing.then(|| FrameTrace::new(cx));

            let ws = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
            let shell = cx.new(|cx| Shell::new(ws.clone(), window, cx));
            let doc_entity = cx.new(|_| doc_value);
            let doc_handle = ws
                .update(cx, |ws, cx| {
                    ws.open_doc(doc_entity, None, "Sheet 1".into(), window, cx)
                })
                .expect("workspace mounts the bench document");
            ws.update(cx, |ws, cx| ws.activate(0, window, cx));

            let host = cx.new(|_| {
                AgentHost::new(
                    window.window_handle(),
                    ws.downgrade(),
                    approval::app_policy(Roots::empty()),
                )
            });
            host.update(cx, |host, cx| {
                host.set_shell(shell.downgrade(), cx);
            });
            let (session, attached_docs) = host.update(cx, |host, cx| {
                host.open_attached_session(ClientKind::Mcp, cx)
            });
            let doc_id = attached_docs
                .first()
                .map(|d| d.doc_id)
                .expect("attached session binds the open sheet tab");
            host.update(cx, |host, cx| {
                host.set_session_tier1_auto_approve(session, true, cx);
            });

            let driver = Rc::new(RefCell::new(AgentLoadDriver {
                config,
                scene_details,
                shell: shell.clone(),
                doc: doc_handle,
                host,
                session,
                doc_id,
                target_parts,
                invert_follow,
                stats: Rc::new(RefCell::new(AgentLoadStats::default())),
                agent_started: false,
                startup: 3,
                anchor: None,
                step: 0,
                draws_before_warmup: 0,
                baseline: None,
                sheet_paints_start: 0,
                previous_counts: AllocCounts::now(),
                allocs: Vec::with_capacity(frames),
                started: Instant::now(),
                trace,
                outcome: window_slot,
            }));
            schedule_agent_load_step(window, driver);
            shell
        });

        match opened {
            Ok(_) => cx.activate(true),
            Err(error) => {
                *slot.borrow_mut() = Some(Err(format!("open agent-load shell window: {error}")));
                cx.quit();
            }
        }
    });

    drop(state);
    if enabled_trace {
        gpui::set_trace_enabled(false);
    }
    outcome
        .borrow_mut()
        .take()
        .unwrap_or_else(|| Err("bench run --agent-load: the app quit without a result".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use omnia_agent::{AgentService, DocHost};

    #[test]
    fn select_visible_parts_is_deterministic_and_near_origin() {
        let doc = generate(StressSheet::Parts1k, STRESS_SEED);
        let a = select_visible_parts(&doc, AGENT_BATCH_MOVE_PARTS, false);
        let b = select_visible_parts(&doc, AGENT_BATCH_MOVE_PARTS, false);
        assert_eq!(a, b);
        assert_eq!(a.len(), AGENT_BATCH_MOVE_PARTS);
        for id in &a {
            let part = doc.part(*id).expect("selected part exists");
            assert!(
                part.at.x.abs() <= 40 * GRID_NM && part.at.y.abs() <= 40 * GRID_NM,
                "part {id:?} at {:?} should be near origin",
                part.at
            );
        }
    }

    #[test]
    fn ab3_batch_sequence_applies_cleanly_across_stress_sheets() {
        for sheet in [
            StressSheet::Parts100,
            StressSheet::Parts1k,
            StressSheet::DenseWiring,
            StressSheet::TextHeavy,
        ] {
            let doc = generate(sheet, STRESS_SEED);
            let parts = select_visible_parts(
                &doc,
                AGENT_BATCH_MOVE_PARTS,
                sheet == StressSheet::DenseWiring,
            );
            assert_eq!(parts.len(), AGENT_BATCH_MOVE_PARTS);

            let initial_rev = doc.revision();
            let mut service = AgentService::headless();
            let session = service.open_session();
            let handle = service
                .host_mut()
                .insert(doc)
                .expect("insert generated stress doc");
            let doc_id = service
                .bind_doc(session, handle, None, initial_rev)
                .expect("bind stress doc");

            let invert_follow = sheet == StressSheet::DenseWiring;
            let mut pending_label = None;
            let mut rev = initial_rev;
            for batch_index in 0..20u64 {
                let req = build_batch_request(
                    doc_id,
                    service.document(session, doc_id).unwrap(),
                    batch_index,
                    &parts,
                    pending_label,
                    invert_follow,
                )
                .expect("build batch request");
                let resp = service.handle(session, &req);
                match resp.outcome() {
                    Ok(Output::Applied(edit)) => {
                        assert_eq!(resp.revision(), Some(rev + 1));
                        rev += 1;
                        if batch_index.is_multiple_of(2) {
                            let added_label = edit
                                .change
                                .added
                                .iter()
                                .copied()
                                .find(|r| matches!(r.0, ItemId::Label(_)));
                            assert!(
                                added_label.is_some(),
                                "even batch {batch_index} on {sheet:?} should add a label"
                            );
                            pending_label = added_label;
                        } else {
                            assert!(
                                edit.change
                                    .removed
                                    .iter()
                                    .any(|r| matches!(r.0, ItemId::Label(_))),
                                "odd batch {batch_index} on {sheet:?} should remove the label"
                            );
                            pending_label = None;
                        }
                    }
                    other => panic!("batch {batch_index} on {sheet:?} failed: {other:?}"),
                }
            }
            assert_eq!(rev, initial_rev + 20);
        }
    }
}
