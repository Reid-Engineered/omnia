//! `U5.5` full-shell animated-instrument harness (`T7.3` + `U4.1`, `UB3`, `B4`, `B5`, `B8`,
//! `B9`, `B10`, `INV11`, `UINV2`, `UG19`).
//!
//! Uses `omnia-app` and `omnia-canvas` public APIs only: mounts the real [`Shell`] + [`Workspace`]
//! over a `1k` sheet, opens a `576x468` [`FloatingFrame`] via `ToggleInstrument` on a non-placed
//! instrument (`InstrumentKind::FourChannelScope`), attaches a scoped [`InstrumentStub`] via
//! [`InstrumentLayer::set_content`] (`BenchInstrumentScope`) while holding only a `WeakEntity`
//! handle, animates at 60 Hz (`InstrumentRate::Hz60`), closes the frame via
//! [`InstrumentLayer::close`], and verifies zero post-close frames, renders, or live callbacks.

use crate::alloc::AllocCounts;
use crate::compare::SCHEMA;
use crate::harness::{BenchInstrumentScope, environment, memory_metrics, watchdog};
use crate::hover::BenchOverlayScope;
use crate::stats::round;
use crate::trace::FrameTrace;
use crate::ui::{
    FrameAccumulator, MountedShell, Outcome, ShellRenderSnapshot, TempStateDir, UiConfig, UiScript,
    build_doc, install_shell_globals, mouse_move, recovery_dir_is_empty, run_shell_app,
    schedule_driver, shell_window_options,
};
use gpui::{App, AppContext, Entity, FrameDurationSnapshot, WeakEntity, Window, point};
use omnia_app::actions::{InstrumentKind, ToggleInstrument};
use omnia_app::document::Document;
use omnia_app::instruments::layer::InstrumentLayer;
use omnia_app::theme;
use omnia_app::{Shell, Workspace};
use omnia_canvas::{DEFAULT_INSTRUMENT_SIZE, InstrumentRate, InstrumentStub, frame_stride};
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Non-placed instrument whose [`FloatingFrame`] uses `UK10` / `DEFAULT_INSTRUMENT_SIZE` (`576x468`).
pub const ANIM_INSTRUMENT_KIND: InstrumentKind = InstrumentKind::FourChannelScope;
const CLOSE_SETTLE: Duration = Duration::from_millis(150);
const CLOSE_IDLE: Duration = Duration::from_secs(1);

enum InstrumentAnimPhase {
    Startup(u32),
    AttachScope,
    WaitErc {
        deadline: Instant,
    },
    Measuring,
    CloseSettle {
        remaining: u32,
        report: Option<Value>,
    },
    Done,
}

/// Sums renders across every cached sibling chrome view outside [`InstrumentLayer`] (`UINV2`/`UG19`).
pub(crate) fn sibling_chrome_renders(
    renders: &ShellRenderSnapshot,
    erc_bar: u64,
    results_panel: u64,
) -> u64 {
    renders.modal
        + renders.title_bar
        + renders.menu_bar
        + renders.toolbar
        + renders.tab_strip
        + renders.status_bar
        + renders.readouts
        + renders.toast_layer
        + renders.instrument_strip
        + renders.panels
        + renders.canvases
        + erc_bar
        + results_panel
}

struct InstrumentAnimDriver {
    config: UiConfig,
    kind: InstrumentKind,
    rate: InstrumentRate,
    close_settle: Duration,
    close_idle: Duration,
    shell: Entity<Shell>,
    ws: Entity<Workspace>,
    docs: Vec<Entity<Document>>,
    recovery_dir: PathBuf,
    stub: Option<WeakEntity<InstrumentStub>>,
    phase: InstrumentAnimPhase,
    draws_before_warmup: u64,
    prev_stub_paints: u64,
    step: u32,
    total_steps: u32,
    draws_start: u64,
    baseline: Option<Box<FrameDurationSnapshot>>,
    sheet_paints_start: u64,
    overlay_paints_start: u64,
    renders_start: ShellRenderSnapshot,
    erc_bar_renders_start: u64,
    results_panel_renders_start: u64,
    inst_layer_renders_start: u64,
    stub_ticks_start: u64,
    stub_paints_start: u64,
    stub_renders_start: u64,
    modality_switches: u64,
    previous_counts: AllocCounts,
    allocs: Vec<AllocCounts>,
    multi_draw_steps: u64,
    started: Instant,
    trace: Option<FrameTrace>,
    outcome: Outcome,
}

impl InstrumentAnimDriver {
    fn new(
        config: UiConfig,
        rate: InstrumentRate,
        mounted: MountedShell,
        trace: Option<FrameTrace>,
        outcome: Outcome,
    ) -> Self {
        let total_steps = config.warmup.saturating_add(config.iterations);
        Self {
            config,
            kind: ANIM_INSTRUMENT_KIND,
            rate,
            close_settle: CLOSE_SETTLE,
            close_idle: CLOSE_IDLE,
            shell: mounted.shell,
            ws: mounted.ws,
            docs: mounted.docs,
            recovery_dir: mounted.recovery_dir,
            stub: None,
            phase: InstrumentAnimPhase::Startup(3),
            draws_before_warmup: 0,
            prev_stub_paints: 0,
            step: 0,
            total_steps,
            draws_start: 0,
            baseline: None,
            sheet_paints_start: 0,
            overlay_paints_start: 0,
            renders_start: ShellRenderSnapshot::default(),
            erc_bar_renders_start: 0,
            results_panel_renders_start: 0,
            inst_layer_renders_start: 0,
            stub_ticks_start: 0,
            stub_paints_start: 0,
            stub_renders_start: 0,
            modality_switches: 0,
            previous_counts: AllocCounts::now(),
            allocs: Vec::with_capacity(config.iterations as usize),
            multi_draw_steps: 0,
            started: Instant::now(),
            trace,
            outcome,
        }
    }

    fn total_sheet_paints(&self, cx: &App) -> u64 {
        self.docs
            .iter()
            .filter_map(|d| d.read(cx).canvas().read(cx).overlay())
            .map(|o| o.read(cx).sheet_paint_count(cx))
            .sum()
    }

    fn total_overlay_paints(&self, cx: &App) -> u64 {
        self.docs
            .iter()
            .filter_map(|d| d.read(cx).canvas().read(cx).overlay())
            .map(|o| o.read(cx).overlay_paint_count())
            .sum()
    }

    fn instrument_layer(&self, cx: &App) -> Option<Entity<InstrumentLayer>> {
        self.ws.read(cx).instrument_layer().cloned()
    }

    fn erc_bar_renders(&self, cx: &App) -> u64 {
        self.ws
            .read(cx)
            .erc_bar()
            .map_or(0, |bar| bar.read(cx).render_count())
    }

    fn results_panel_renders(&self, cx: &App) -> u64 {
        self.ws
            .read(cx)
            .results_panel()
            .map_or(0, |panel| panel.read(cx).render_count())
    }

    fn fail(&mut self, error: String, window: &Window) -> bool {
        *self.outcome.borrow_mut() = Some(Err(error));
        window.on_next_frame(|_, cx| cx.quit());
        false
    }

    fn step(&mut self, window: &mut Window, cx: &mut App) -> bool {
        match std::mem::replace(&mut self.phase, InstrumentAnimPhase::Done) {
            InstrumentAnimPhase::Startup(remaining) => {
                if remaining > 0 {
                    self.ws.update(cx, |_, cx| cx.notify());
                    self.phase = InstrumentAnimPhase::Startup(remaining - 1);
                    return true;
                }
                let Some(doc) = self.docs.first().cloned() else {
                    return self.fail("no bench document".into(), window);
                };
                let viewport = doc.read(cx).canvas().read(cx).viewport();
                if f32::from(viewport.size.width) <= 0.0 || f32::from(viewport.size.height) <= 0.0 {
                    return self.fail("the sheet area was not laid out".into(), window);
                }
                if let Some(overlay) = doc.read(cx).canvas().read(cx).overlay() {
                    overlay.update(cx, |o, _| {
                        o.set_paint_scope(Some(Rc::new(BenchOverlayScope)));
                    });
                }
                let centre = point(
                    viewport.origin.x + viewport.size.width * 0.5,
                    viewport.origin.y + viewport.size.height * 0.5,
                );
                window.dispatch_event(mouse_move(centre, None), cx);
                // Open the floating frame via the real ToggleInstrument action on a non-placed
                // 576x468 instrument (`FourChannelScope`), exercising U4.1 + U5.5 end-to-end.
                window.dispatch_action(Box::new(ToggleInstrument { kind: self.kind }), cx);
                self.ws.update(cx, |_, cx| cx.notify());
                self.phase = InstrumentAnimPhase::AttachScope;
                true
            }
            InstrumentAnimPhase::AttachScope => {
                let Some(layer) = self.instrument_layer(cx) else {
                    return self.fail("the workspace has no instrument layer".into(), window);
                };
                if !layer.read(cx).is_open(self.kind) || layer.read(cx).open_count() != 1 {
                    return self.fail(
                        format!("{:?} floating frame failed to open", self.kind),
                        window,
                    );
                }
                let current_theme = theme::theme(cx);
                let stub = cx.new(|_| {
                    InstrumentStub::new(current_theme)
                        .with_rate(self.rate)
                        .with_paint_scope(Rc::new(BenchInstrumentScope))
                });
                self.stub = Some(stub.downgrade());
                layer.update(cx, |layer, cx| {
                    layer.set_content(self.kind, stub.into(), cx);
                });
                self.phase = InstrumentAnimPhase::WaitErc {
                    deadline: Instant::now() + Duration::from_secs(10),
                };
                true
            }
            InstrumentAnimPhase::WaitErc { deadline } => {
                if Instant::now() > deadline {
                    return self.fail(
                        "instrument-anim timed out waiting for initial debounced ERC and first stub paint"
                            .into(),
                        window,
                    );
                }
                let doc_pair = self.ws.read(cx).active_document().map(|d| {
                    let raw = d.read(cx).doc().read(cx);
                    (raw.lineage(), raw.revision())
                });
                let erc_ready = self.ws.read(cx).sim_controller().is_some_and(|sc| {
                    let pair = sc.read(cx).erc_pair();
                    pair.is_some() && pair == doc_pair
                });
                let stub_paints = self
                    .stub
                    .as_ref()
                    .and_then(WeakEntity::upgrade)
                    .map_or(0, |stub| stub.read(cx).paint_count());
                if !(erc_ready && stub_paints > 0) {
                    self.phase = InstrumentAnimPhase::WaitErc { deadline };
                    return true;
                }
                self.draws_before_warmup = window
                    .frame_duration_snapshot()
                    .draw_duration_histogram
                    .len();
                self.prev_stub_paints = stub_paints;
                self.step = 0;
                self.phase = InstrumentAnimPhase::Measuring;
                true
            }
            InstrumentAnimPhase::Measuring => {
                let Some(layer) = self.instrument_layer(cx) else {
                    return self.fail("instrument layer disappeared".into(), window);
                };
                let (open_count, is_open) = {
                    let layer_ref = layer.read(cx);
                    (layer_ref.open_count(), layer_ref.is_open(self.kind))
                };
                if open_count != 1 || !is_open {
                    return self.fail(
                        format!(
                            "expected only {:?} open during measurement (open_count={open_count}, is_open={is_open})",
                            self.kind
                        ),
                        window,
                    );
                }
                let Some(stub_entity) = self.stub.as_ref().and_then(WeakEntity::upgrade) else {
                    return self.fail("hosted InstrumentStub disappeared".into(), window);
                };
                let paints_now = stub_entity.read(cx).paint_count();
                if paints_now > self.prev_stub_paints {
                    let delta = (paints_now - self.prev_stub_paints) as u32;
                    if delta > 1 {
                        self.multi_draw_steps += 1;
                    }
                    self.prev_stub_paints = paints_now;
                    if self.step < self.config.warmup {
                        self.step = self.step.saturating_add(delta);
                        if self.step >= self.config.warmup {
                            let snapshot = window.frame_duration_snapshot();
                            self.draws_start = snapshot.draw_duration_histogram.len();
                            self.baseline = Some(Box::new(snapshot));
                            self.sheet_paints_start = self.total_sheet_paints(cx);
                            self.overlay_paints_start = self.total_overlay_paints(cx);
                            self.renders_start = ShellRenderSnapshot::capture(&self.shell, cx);
                            self.erc_bar_renders_start = self.erc_bar_renders(cx);
                            self.results_panel_renders_start = self.results_panel_renders(cx);
                            self.inst_layer_renders_start = layer.read(cx).render_count();
                            let stub = stub_entity.read(cx);
                            self.stub_ticks_start = stub.tick_count();
                            self.stub_paints_start = stub.paint_count();
                            self.stub_renders_start = stub.render_count();
                            self.modality_switches = 0;
                            self.previous_counts = AllocCounts::now();
                            self.started = Instant::now();
                        }
                    } else {
                        let counts = AllocCounts::now();
                        self.allocs.push(counts.since(self.previous_counts));
                        self.previous_counts = counts;
                        self.step = self.step.saturating_add(delta);
                        if self.step >= self.total_steps {
                            let report = match self.build_measured_report(window, cx) {
                                Ok(report) => report,
                                Err(err) => return self.fail(err, window),
                            };
                            layer.update(cx, |layer, cx| layer.close(self.kind, window, cx));
                            self.phase = InstrumentAnimPhase::CloseSettle {
                                remaining: 2,
                                report: Some(report),
                            };
                            return true;
                        }
                    }
                }
                self.phase = InstrumentAnimPhase::Measuring;
                true
            }
            InstrumentAnimPhase::CloseSettle { remaining, report } => {
                if remaining > 0 {
                    self.phase = InstrumentAnimPhase::CloseSettle {
                        remaining: remaining - 1,
                        report,
                    };
                    return true;
                }
                let Some(report) = report else {
                    return self.fail("missing measured report before close idle".into(), window);
                };
                let handle = window.window_handle();
                let shell = self.shell.clone();
                let ws = self.ws.clone();
                let kind = self.kind;
                let stub_weak = self.stub.clone();
                let recovery_dir = self.recovery_dir.clone();
                let close_settle = self.close_settle;
                let close_idle = self.close_idle;
                let outcome = self.outcome.clone();
                cx.spawn(async move |cx| {
                    if !close_settle.is_zero() {
                        cx.background_executor().timer(close_settle).await;
                    }
                    let start_draws = match cx.update_window(handle, |_, window, _| {
                        window
                            .frame_duration_snapshot()
                            .draw_duration_histogram
                            .len()
                    }) {
                        Ok(draws) => draws,
                        Err(err) => {
                            *outcome.borrow_mut() = Some(Err(format!(
                                "instrument-anim window unavailable before post-close idle: {err}"
                            )));
                            cx.update(|cx| cx.quit());
                            return;
                        }
                    };
                    let (start_snap, start_layer, start_erc, start_results) = cx.update(|cx| {
                        let ws_ref = ws.read(cx);
                        (
                            ShellRenderSnapshot::capture(&shell, cx),
                            ws_ref
                                .instrument_layer()
                                .map_or(0, |l| l.read(cx).render_count()),
                            ws_ref.erc_bar().map_or(0, |b| b.read(cx).render_count()),
                            ws_ref
                                .results_panel()
                                .map_or(0, |r| r.read(cx).render_count()),
                        )
                    });

                    if !close_idle.is_zero() {
                        cx.background_executor().timer(close_idle).await;
                    }

                    let end_draws = match cx.update_window(handle, |_, window, _| {
                        window
                            .frame_duration_snapshot()
                            .draw_duration_histogram
                            .len()
                    }) {
                        Ok(draws) => draws,
                        Err(err) => {
                            *outcome.borrow_mut() = Some(Err(format!(
                                "instrument-anim window unavailable after post-close idle: {err}"
                            )));
                            cx.update(|cx| cx.quit());
                            return;
                        }
                    };
                    let (end_snap, end_layer, end_erc, end_results, open_count, is_open, stub_alive) =
                        cx.update(|cx| {
                            let ws_ref = ws.read(cx);
                            let layer = ws_ref.instrument_layer().map(|l| l.read(cx));
                            (
                                ShellRenderSnapshot::capture(&shell, cx),
                                layer.map_or(0, |l| l.render_count()),
                                ws_ref.erc_bar().map_or(0, |b| b.read(cx).render_count()),
                                ws_ref
                                    .results_panel()
                                    .map_or(0, |r| r.read(cx).render_count()),
                                layer.map_or(0, |l| l.open_count()),
                                layer.is_some_and(|l| l.is_open(kind)),
                                stub_weak.as_ref().is_some_and(|w| w.upgrade().is_some()),
                            )
                        });

                    let Some(post_close_frames) = end_draws.checked_sub(start_draws) else {
                        *outcome.borrow_mut() = Some(Err(format!(
                            "post-close draw count regressed ({end_draws} < {start_draws})"
                        )));
                        cx.update(|cx| cx.quit());
                        return;
                    };
                    let post_close_delta = end_snap.delta(&start_snap);
                    let post_close_layer_renders = end_layer.saturating_sub(start_layer);
                    let post_close_erc_renders = end_erc.saturating_sub(start_erc);
                    let post_close_results_renders = end_results.saturating_sub(start_results);
                    let post_close_renders = post_close_delta.total_view_renders()
                        + post_close_layer_renders
                        + post_close_erc_renders
                        + post_close_results_renders;

                    let mut final_report = report;
                    final_report["metrics"]["post_close_frames"] = json!(post_close_frames);
                    final_report["metrics"]["post_close_renders"] = json!(post_close_renders);
                    final_report["post_close"] = json!({
                        "settle_ms": close_settle.as_millis() as u64,
                        "idle_s": round(close_idle.as_secs_f64()),
                        "frames": post_close_frames,
                        "renders": post_close_renders,
                        "layer_renders": post_close_layer_renders,
                        "sheet_paints": post_close_delta.sheet_paints,
                        "open_count": open_count,
                        "frame_open": is_open,
                        "stub_alive": stub_alive,
                        "view_renders": post_close_delta.to_json(),
                    });
                    if let Some(warnings) = final_report["warnings"].as_array_mut() {
                        if post_close_frames > 0 {
                            warnings.push(json!(format!(
                                "post-close idle drew {post_close_frames} frames (expected 0)"
                            )));
                        }
                        if post_close_renders > 0 {
                            warnings.push(json!(format!(
                                "post-close idle had {post_close_renders} view renders (expected 0)"
                            )));
                        }
                        if open_count > 0 || is_open {
                            warnings.push(json!(format!(
                                "instrument frame remained open after close (open_count={open_count})"
                            )));
                        }
                        if stub_alive {
                            warnings.push(json!(
                                "hosted InstrumentStub remained alive after closing floating frame"
                            ));
                        }
                        if !recovery_dir_is_empty(&recovery_dir) {
                            warnings.push(json!(
                                "unexpected recovery files written during instrument-anim"
                            ));
                        }
                    }

                    *outcome.borrow_mut() = Some(Ok(final_report));
                    cx.update(|cx| cx.quit());
                })
                .detach();
                false
            }
            InstrumentAnimPhase::Done => false,
        }
    }

    fn build_measured_report(&mut self, window: &Window, cx: &App) -> Result<Value, String> {
        let base = self.baseline.as_deref().ok_or("no baseline snapshot")?;
        let end = window.frame_duration_snapshot();
        let warmup_draws = base
            .draw_duration_histogram
            .len()
            .checked_sub(self.draws_before_warmup)
            .ok_or("draw count regressed during warm-up")?;

        let mut acc = FrameAccumulator::new();
        acc.record_span(base, &end)?;
        let drawn = end
            .draw_duration_histogram
            .len()
            .saturating_sub(self.draws_start);

        let sheet_paints = self
            .total_sheet_paints(cx)
            .saturating_sub(self.sheet_paints_start);
        let overlay_paints = self
            .total_overlay_paints(cx)
            .saturating_sub(self.overlay_paints_start);
        let renders = ShellRenderSnapshot::capture(&self.shell, cx).delta(&self.renders_start);
        let erc_bar_renders = self
            .erc_bar_renders(cx)
            .saturating_sub(self.erc_bar_renders_start);
        let results_panel_renders = self
            .results_panel_renders(cx)
            .saturating_sub(self.results_panel_renders_start);
        let sibling_renders =
            sibling_chrome_renders(&renders, erc_bar_renders, results_panel_renders);

        let layer = self
            .instrument_layer(cx)
            .ok_or("missing instrument layer during report")?;
        let inst_layer_renders = layer
            .read(cx)
            .render_count()
            .saturating_sub(self.inst_layer_renders_start);
        let frame_origin = layer.read(cx).frame_origin(self.kind).map(|p| {
            [
                round(f64::from(f32::from(p.x))),
                round(f64::from(f32::from(p.y))),
            ]
        });

        let stub_entity = self
            .stub
            .as_ref()
            .and_then(WeakEntity::upgrade)
            .ok_or("hosted InstrumentStub missing during report")?;
        let stub = stub_entity.read(cx);
        let stub_ticks = stub.tick_count().saturating_sub(self.stub_ticks_start);
        let stub_paints = stub.paint_count().saturating_sub(self.stub_paints_start);
        let stub_renders = stub.render_count().saturating_sub(self.stub_renders_start);

        let mut metrics = Map::new();
        let mut warnings = acc.write_metrics(&mut metrics, window, cx, 0.0);
        let mut ours: Vec<f64> = self.allocs.iter().map(|a| a.ours_allocs as f64).collect();
        let mut total: Vec<f64> = self.allocs.iter().map(|a| a.total_allocs as f64).collect();
        let mut ours_bytes: Vec<f64> = self.allocs.iter().map(|a| a.ours_bytes as f64).collect();
        let mut total_bytes: Vec<f64> = self.allocs.iter().map(|a| a.total_bytes as f64).collect();
        let summary = |samples: &mut Vec<f64>| {
            crate::stats::Summary::from_samples(samples).map_or(Value::Null, |s| s.to_json())
        };
        metrics.insert(
            "allocs_per_frame".into(),
            json!({ "ours": summary(&mut ours), "total": summary(&mut total) }),
        );
        metrics.insert(
            "alloc_bytes_per_frame".into(),
            json!({ "ours": summary(&mut ours_bytes), "total": summary(&mut total_bytes) }),
        );
        metrics.insert("sheet_paints".into(), json!(sheet_paints));
        metrics.insert("overlay_paints".into(), json!(overlay_paints));
        metrics.insert("sibling_chrome_renders".into(), json!(sibling_renders));
        memory_metrics(&mut metrics);

        let stride = frame_stride(window.refresh_interval(cx), self.rate);
        if warmup_draws != u64::from(self.config.warmup) {
            warnings.push(format!(
                "baseline snapshot covers {warmup_draws} warm-up draws, expected {}",
                self.config.warmup
            ));
        }
        if drawn != u64::from(self.config.iterations) {
            warnings.push(format!(
                "GPUI drew {drawn} frames, expected {}",
                self.config.iterations
            ));
        }
        if self.allocs.len() != self.config.iterations as usize {
            warnings.push(format!("sampled {} frames", self.allocs.len()));
        }
        if self.multi_draw_steps > 0 {
            warnings.push(format!(
                "observed {} steps spanning multiple draws",
                self.multi_draw_steps
            ));
        }
        if stub_ticks < drawn {
            warnings.push(format!(
                "InstrumentStub ticked only {stub_ticks} times in {drawn} drawn frames"
            ));
        }
        if stub_paints < drawn {
            warnings.push(format!(
                "InstrumentStub painted only {stub_paints} times in {drawn} drawn frames"
            ));
        }
        if stub_renders < drawn {
            warnings.push(format!(
                "InstrumentStub rendered only {stub_renders} times in {drawn} drawn frames"
            ));
        }

        let diagnostic_trace = self.trace.as_mut().map(FrameTrace::collect);
        let mut cfg = self.config.to_json();
        cfg["ours_scope"] = json!("overlay+stub");
        cfg["instrument_hz"] = json!(self.rate.hz());
        if diagnostic_trace.is_some() {
            cfg["diagnostic_trace"] = json!(true);
        }

        let (stub_w, stub_h) = DEFAULT_INSTRUMENT_SIZE;
        let mut view_renders = renders.to_json();
        if let Some(obj) = view_renders.as_object_mut() {
            obj.insert("instrument_layer".into(), json!(inst_layer_renders));
            obj.insert("erc_bar".into(), json!(erc_bar_renders));
            obj.insert("results_panel".into(), json!(results_panel_renders));
            obj.insert("overlay_paints".into(), json!(overlay_paints));
        }

        Ok(json!({
            "schema": SCHEMA,
            "kind": "ui",
            "config": cfg,
            "environment": environment(window, cx),
            "frames": {
                "startup_draws": self.draws_before_warmup,
                "drawn": drawn,
                "on_time": acc.on_time,
                "late": acc.late,
                "unmeasured": acc.unmeasured,
                "wall_s": round(self.started.elapsed().as_secs_f64()),
            },
            "instrument": {
                "kind": format!("{:?}", self.kind),
                "hz": self.rate.hz(),
                "stride": stride,
                "ticks": stub_ticks,
                "paints": stub_paints,
                "renders": stub_renders,
                "layer_renders": inst_layer_renders,
                "frame_origin_logical": frame_origin,
                "size_logical": [stub_w, stub_h],
            },
            "details": {
                "modality_switches": self.modality_switches,
                "refresh_interval_ms": window
                    .refresh_interval(cx)
                    .map(|r| round(r.as_secs_f64() * 1000.0)),
                "view_renders": view_renders,
            },
            "warnings": warnings,
            "metrics": metrics,
            "diagnostic_trace": diagnostic_trace,
        }))
    }
}

/// Runs `bench ui --sheet 1k --script instrument-anim` (`U5.5` / `T7.3` + `U4.1`).
pub(crate) fn run_instrument_anim(config: UiConfig) -> Result<Value, String> {
    if config.script != UiScript::InstrumentAnim {
        return Err(format!(
            "run_instrument_anim requires script `instrument-anim`, got `{}`",
            config.script.name()
        ));
    }
    let config = config.validate()?;
    let total_steps = config
        .iterations
        .checked_add(config.warmup)
        .ok_or_else(|| "--iterations + --warmup exceeds u32::MAX".to_string())?;
    let state = Rc::new(TempStateDir::new("ui-instrument-anim")?);
    let doc_value = build_doc(config.sheet, 0)?;
    let recovery_dir = state.recovery_dir();
    let state_for_app = state.clone();

    let tracing = std::env::var_os("OMNIA_BENCH_TRACE").is_some();
    let enabled_trace = tracing && gpui::set_trace_enabled(true);

    watchdog(
        "ui-instrument-anim",
        Duration::from_secs(120 + u64::from(total_steps) / 5),
    );
    let result = run_shell_app("ui-instrument-anim", state.clone(), move |cx, outcome| {
        install_shell_globals(&state_for_app, false, cx)?;
        let options = shell_window_options(config.size, cx, true);
        cx.open_window(options, move |window, cx| {
            #[cfg(not(target_os = "linux"))]
            window.resize(gpui::size(gpui::px(config.size.0), gpui::px(config.size.1)));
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
            let driver = Rc::new(RefCell::new(InstrumentAnimDriver::new(
                config,
                InstrumentRate::Hz60,
                MountedShell {
                    shell: shell.clone(),
                    ws,
                    docs: vec![doc_handle],
                    recovery_dir,
                },
                trace,
                outcome,
            )));
            schedule_driver(window, driver, InstrumentAnimDriver::step);
            shell
        })
        .map_err(|e| format!("open shell window: {e}"))?;
        cx.activate(true);
        Ok(())
    });

    drop(state);
    if enabled_trace {
        gpui::set_trace_enabled(false);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generate::StressSheet;
    use crate::scene::Sheet;
    use crate::ui::{SHELL_WINDOW, shell_pan_anchor_outside_frame, shell_pan_anchor_valid};
    use gpui::{px, size};

    #[test]
    fn u5_5_instrument_anim_script_parses_and_validates() {
        let script = UiScript::parse("instrument-anim").expect("instrument-anim parses");
        assert_eq!(script, UiScript::InstrumentAnim);
        assert_eq!(script.name(), "instrument-anim");
        assert!(!script.is_chrome());
        assert_eq!(script.default_docs(), 1);
        assert_eq!(script.default_iterations(), 600);
        assert_eq!(script.default_warmup(), 60);

        let ok = UiConfig {
            sheet: Sheet::Stress(StressSheet::Parts1k),
            script,
            docs: 1,
            iterations: 600,
            warmup: 60,
            size: SHELL_WINDOW,
            engine: None,
        };
        assert!(ok.validate().is_ok());
        assert!(UiConfig { docs: 2, ..ok }.validate().is_err());
        assert!(UiConfig { warmup: 0, ..ok }.validate().is_err());
        assert!(
            UiConfig {
                iterations: 8,
                warmup: u32::MAX - 5,
                ..ok
            }
            .validate()
            .is_err()
        );
        assert!(
            UiConfig {
                engine: Some(omnia_sim::EngineKind::RisC),
                ..ok
            }
            .validate()
            .is_err()
        );
        assert!(
            run_instrument_anim(UiConfig {
                script: UiScript::Open,
                ..ok
            })
            .is_err()
        );
    }

    #[test]
    fn u5_5_sibling_chrome_renders_excludes_workspace_and_shell_and_counts_all_siblings() {
        let base = ShellRenderSnapshot::default();
        assert_eq!(sibling_chrome_renders(&base, 0, 0), 0);

        let uncached_only = ShellRenderSnapshot {
            shell: 10,
            workspace: 10,
            ..base.clone()
        };
        assert_eq!(sibling_chrome_renders(&uncached_only, 0, 0), 0);

        let all_siblings = ShellRenderSnapshot {
            modal: 1,
            title_bar: 1,
            menu_bar: 1,
            toolbar: 1,
            tab_strip: 1,
            status_bar: 1,
            readouts: 1,
            toast_layer: 1,
            instrument_strip: 1,
            panels: 1,
            canvases: 1,
            ..base
        };
        assert_eq!(sibling_chrome_renders(&all_siblings, 1, 1), 13);
    }

    #[test]
    fn u5_5_shell_run_instrument_config_validation() {
        let ok = crate::ui::ShellRunConfig {
            sheet: Sheet::Stress(StressSheet::Parts10k),
            script: crate::driver::Script::Pan,
            frames: 600,
            warmup: 60,
            size: SHELL_WINDOW,
            instrument: Some(InstrumentRate::Hz60),
        };
        assert!(ok.validate().is_ok());
        assert!(
            crate::ui::ShellRunConfig {
                instrument: Some(InstrumentRate::Hz30),
                ..ok
            }
            .validate()
            .is_ok()
        );
        assert!(
            crate::ui::ShellRunConfig {
                script: crate::driver::Script::Zoom,
                ..ok
            }
            .validate()
            .is_err()
        );
        assert!(
            crate::ui::ShellRunConfig {
                frames: 8,
                warmup: u32::MAX - 5,
                ..ok
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn u5_5_shell_pan_anchor_validation_rejects_covered_or_out_of_bounds_anchor() {
        let viewport = gpui::Bounds::new(point(px(0.0), px(0.0)), size(px(1536.0), px(864.0)));
        let anchor = shell_pan_anchor_outside_frame(viewport, Some(point(px(24.0), px(24.0))))
            .expect("initial anchor outside default frame");
        assert!(
            shell_pan_anchor_valid(anchor, viewport, Some(point(px(24.0), px(24.0))), 1).is_ok(),
            "unchanged frame must keep initial anchor valid"
        );
        // Dragging the 576 px wide frame 120 px right places [144..720] over anchor x=632.
        assert!(
            shell_pan_anchor_valid(anchor, viewport, Some(point(px(144.0), px(24.0))), 1).is_err(),
            "moving frame over the pan anchor must fail validation"
        );
        assert!(
            shell_pan_anchor_valid(anchor, viewport, None, 1).is_err(),
            "closing the frame must fail anchor validation"
        );
        assert!(
            shell_pan_anchor_valid(anchor, viewport, Some(point(px(24.0), px(24.0))), 2).is_err(),
            "opening an extra floating frame must fail validation even if scope origin is unchanged"
        );
        assert!(
            shell_pan_anchor_valid(anchor, viewport, Some(point(px(24.0), px(24.0))), 0).is_err(),
            "open_count == 0 must fail validation"
        );
        let small = gpui::Bounds::new(point(px(0.0), px(0.0)), size(px(600.0), px(400.0)));
        assert!(
            shell_pan_anchor_valid(anchor, small, Some(point(px(24.0), px(24.0))), 1).is_err(),
            "shrinking the viewport past anchor bounds must fail validation"
        );
        assert!(
            shell_pan_anchor_valid(anchor, viewport, Some(point(px(24.0), px(40.0))), 1).is_ok(),
            "moving frame vertically while x stays outside frame remains valid"
        );
    }

    #[cfg(feature = "headless")]
    mod headless_tests {
        use super::*;
        use gpui::{TestAppContext, VisualTestContext};

        fn open_headless_shell(
            app: &mut TestAppContext,
            state: &TempStateDir,
        ) -> (Entity<Shell>, Entity<Workspace>, VisualTestContext) {
            app.update(|cx| {
                install_shell_globals(state, false, cx).expect("install shell globals");
            });
            let ws_slot = Rc::new(RefCell::new(None));
            let w_out = ws_slot.clone();
            let handle = app.add_window(move |window, cx| {
                let ws = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
                *w_out.borrow_mut() = Some(ws.clone());
                Shell::new(ws, window, cx)
            });
            let shell = handle.entity(app).expect("shell entity");
            let cx = VisualTestContext::from_window(handle.into(), app);
            cx.run_until_parked();
            let ws = ws_slot.borrow().clone().expect("workspace created");
            (shell, ws, cx)
        }

        fn assert_only_headless_warnings(report: &Value) {
            let warnings = report["warnings"].as_array().expect("warnings");
            assert!(
                warnings.iter().all(|w| w.as_str().is_some_and(|w| {
                    w.contains("window was not active") || w.contains("refresh interval unknown")
                })),
                "unexpected warnings in report: {report}"
            );
        }

        #[test]
        fn headless_instrument_anim_driver_isolates_1k_sheet_allocates_zero_and_stops_on_close() {
            let _guard = crate::alloc::lock_ours_tests();
            let state = TempStateDir::new("headless-instrument-anim").expect("temp dir");
            let doc = build_doc(Sheet::Stress(StressSheet::Parts1k), 0).expect("1k doc");

            let mut app = TestAppContext::single();
            let (shell, ws, mut cx) = open_headless_shell(&mut app, &state);
            let doc_handle = cx.update(|window, cx| {
                let entity = cx.new(|_| doc);
                let handle = ws
                    .update(cx, |ws, cx| {
                        ws.open_doc(entity, None, "Sheet 1".into(), window, cx)
                    })
                    .expect("open 1k doc");
                ws.update(cx, |ws, cx| ws.activate(0, window, cx));
                handle
            });
            cx.run_until_parked();

            let outcome: Outcome = Rc::new(RefCell::new(None));
            let iterations = 12;
            let warmup = 3;
            let config = UiConfig {
                sheet: Sheet::Stress(StressSheet::Parts1k),
                script: UiScript::InstrumentAnim,
                docs: 1,
                iterations,
                warmup,
                size: SHELL_WINDOW,
                engine: None,
            };
            let driver = Rc::new(RefCell::new(InstrumentAnimDriver::new(
                config,
                InstrumentRate::Hz60,
                MountedShell {
                    shell: shell.clone(),
                    ws: ws.clone(),
                    docs: vec![doc_handle],
                    recovery_dir: state.recovery_dir(),
                },
                None,
                outcome.clone(),
            )));
            cx.update(|window, _| schedule_driver(window, driver, InstrumentAnimDriver::step));

            let mut report = None;
            for _ in 0..400 {
                cx.background_executor
                    .advance_clock(Duration::from_millis(20));
                cx.update(|window, cx| {
                    window.simulate_next_frame(cx);
                });
                cx.run_until_parked();
                if let Some(res) = outcome.borrow_mut().take() {
                    report = Some(res.expect("instrument-anim driver succeeded"));
                    break;
                }
            }
            let report = report.expect("instrument-anim driver finished within 400 steps");
            assert_only_headless_warnings(&report);
            assert_eq!(report["config"]["script"], json!("instrument-anim"));
            assert_eq!(report["config"]["ours_scope"], json!("overlay+stub"));
            assert_eq!(report["config"]["instrument_hz"], json!(60));
            assert_eq!(report["frames"]["drawn"], json!(iterations));
            assert_eq!(report["instrument"]["kind"], json!("FourChannelScope"));
            assert_eq!(report["instrument"]["hz"], json!(60));
            assert_eq!(report["instrument"]["stride"], json!(1));
            assert_eq!(
                report["instrument"]["size_logical"],
                json!([DEFAULT_INSTRUMENT_SIZE.0, DEFAULT_INSTRUMENT_SIZE.1])
            );
            assert_eq!(report["instrument"]["ticks"], json!(iterations));
            assert_eq!(report["instrument"]["paints"], json!(iterations));
            assert_eq!(report["instrument"]["renders"], json!(iterations));
            assert_eq!(report["instrument"]["layer_renders"], json!(iterations));
            assert_eq!(report["metrics"]["sheet_paints"], json!(0));
            assert_eq!(report["metrics"]["overlay_paints"], json!(0));
            assert_eq!(report["metrics"]["sibling_chrome_renders"], json!(0));
            assert_eq!(
                report["metrics"]["allocs_per_frame"]["ours"]["max"],
                json!(0.0)
            );
            assert_eq!(
                report["metrics"]["alloc_bytes_per_frame"]["ours"]["max"],
                json!(0.0)
            );
            assert_eq!(report["metrics"]["post_close_frames"], json!(0));
            assert_eq!(report["metrics"]["post_close_renders"], json!(0));
            assert_eq!(report["post_close"]["open_count"], json!(0));
            assert_eq!(report["post_close"]["frame_open"], json!(false));
            assert_eq!(report["post_close"]["stub_alive"], json!(false));
            assert!(recovery_dir_is_empty(&state.recovery_dir()));

            // B8: zero scheduled callbacks remain in the GPUI window after closing the frame.
            let remaining_callbacks = cx.update(|window, cx| window.simulate_next_frame(cx));
            assert_eq!(
                remaining_callbacks, 0,
                "B8: closing animated instrument frame must leave 0 scheduled callbacks"
            );

            let cmp = crate::compare::compare(&report, &report, 10.0, &[])
                .expect("instrument-anim report is compare-compatible");
            assert!(cmp.passed());
        }

        #[test]
        fn headless_default_toggle_instrument_stops_stub_and_leaves_zero_callbacks_on_close() {
            let state = TempStateDir::new("headless-instrument-default-close").expect("temp dir");
            let doc = build_doc(Sheet::Stress(StressSheet::Parts1k), 0).expect("1k doc");

            let mut app = TestAppContext::single();
            let (shell, ws, mut cx) = open_headless_shell(&mut app, &state);
            cx.update(|window, cx| {
                let entity = cx.new(|_| doc);
                ws.update(cx, |ws, cx| {
                    ws.open_doc(entity, None, "Sheet 1".into(), window, cx)
                })
                .expect("open 1k doc");
                ws.update(cx, |ws, cx| ws.activate(0, window, cx));
            });
            // Let initial debounced ERC finish before sampling sibling renders.
            for _ in 0..30 {
                cx.background_executor
                    .advance_clock(Duration::from_millis(20));
                cx.run_until_parked();
            }

            // Open FourChannelScope through the real ToggleInstrument action WITHOUT set_content,
            // exercising U4.1/U5.5's default InstrumentStub and FloatingFrame::stop_stub on close.
            cx.update(|window, cx| {
                window.dispatch_action(
                    Box::new(ToggleInstrument {
                        kind: ANIM_INSTRUMENT_KIND,
                    }),
                    cx,
                );
            });
            cx.run_until_parked();

            let layer = cx.update(|_, cx| {
                let l = ws.read(cx).instrument_layer().unwrap().clone();
                assert!(l.read(cx).is_open(ANIM_INSTRUMENT_KIND));
                assert_eq!(l.read(cx).open_count(), 1);
                l
            });
            let before = cx.update(|_, cx| {
                (
                    ShellRenderSnapshot::capture(&shell, cx),
                    ws.read(cx)
                        .erc_bar()
                        .map_or(0, |b| b.read(cx).render_count()),
                    ws.read(cx)
                        .results_panel()
                        .map_or(0, |r| r.read(cx).render_count()),
                    layer.read(cx).render_count(),
                )
            });

            for _ in 0..10 {
                let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
                assert_eq!(ran, 1);
                cx.run_until_parked();
            }

            let after = cx.update(|_, cx| {
                (
                    ShellRenderSnapshot::capture(&shell, cx),
                    ws.read(cx)
                        .erc_bar()
                        .map_or(0, |b| b.read(cx).render_count()),
                    ws.read(cx)
                        .results_panel()
                        .map_or(0, |r| r.read(cx).render_count()),
                    layer.read(cx).render_count(),
                )
            });
            let delta = after.0.delta(&before.0);
            assert_eq!(delta.sheet_paints, 0);
            assert_eq!(
                sibling_chrome_renders(
                    &delta,
                    after.1.saturating_sub(before.1),
                    after.2.saturating_sub(before.2)
                ),
                0
            );
            assert_eq!(after.3.saturating_sub(before.3), 10);

            cx.update(|window, cx| {
                layer.update(cx, |l, cx| l.close(ANIM_INSTRUMENT_KIND, window, cx));
            });
            cx.run_until_parked();
            // Drain one refresh for the synchronously invalidated queued tick, then assert 0 remain.
            let _ = cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
            assert_eq!(
                cx.update(|window, cx| window.simulate_next_frame(cx)),
                0,
                "B8: default U5.5 frame close must leave 0 scheduled callbacks"
            );
        }

        #[test]
        fn headless_shell_pan_with_animated_instrument_60hz_and_30hz_allocates_zero() {
            let _guard = crate::alloc::lock_ours_tests();
            let frames = 12u32;
            let warmup = 3u32;
            for (rate, expected_stride) in [(InstrumentRate::Hz60, 1u64), (InstrumentRate::Hz30, 2)]
            {
                let report = crate::ui::run_headless_shell_pan_instrument(
                    "headless-shell-pan-instrument",
                    Sheet::Stress(StressSheet::Parts1k),
                    rate,
                    frames,
                    warmup,
                )
                .expect("shell pan+instrument driver succeeded");
                assert_only_headless_warnings(&report);
                assert_eq!(report["kind"], json!("run"));
                assert_eq!(report["config"]["shell"], json!(true));
                assert_eq!(report["config"]["script"], json!("pan"));
                assert_eq!(report["config"]["instrument"], json!(true));
                assert_eq!(report["config"]["instrument_hz"], json!(rate.hz()));
                assert_eq!(report["config"]["ours_scope"], json!("overlay+stub"));
                assert_eq!(report["frames"]["drawn"], json!(frames));

                assert!(
                    report["metrics"]["sheet_paints"].as_u64().unwrap_or(0) >= 6,
                    "shell pan+instrument ({} Hz) must pan and repaint sheet: {report}",
                    rate.hz()
                );
                assert!(
                    report["details"]["view_renders"]["readouts"]
                        .as_u64()
                        .unwrap_or(0)
                        >= 6,
                    "shell pan+instrument ({} Hz) must update readouts: {report}",
                    rate.hz()
                );

                let expected_inst = u64::from(frames) / expected_stride;
                assert_eq!(report["instrument"]["kind"], json!("FourChannelScope"));
                assert_eq!(report["instrument"]["hz"], json!(rate.hz()));
                assert_eq!(report["instrument"]["stride"], json!(expected_stride));
                assert_eq!(
                    report["instrument"]["ticks"],
                    json!(expected_inst),
                    "expected exact {expected_inst} ticks at {} Hz (30 Hz vs 60 Hz cadence): {report}",
                    rate.hz()
                );
                for key in ["paints", "renders", "layer_renders"] {
                    assert!(
                        report["instrument"][key].as_u64().unwrap_or(0) >= expected_inst,
                        "{key} below expected {expected_inst} at {} Hz: {report}",
                        rate.hz()
                    );
                }
                assert_eq!(report["config"]["diagnostic_trace"], json!(true));
                assert!(report["frames"]["startup_draws"].is_u64());
                assert_eq!(
                    report["diagnostic_trace"]["units"],
                    json!("nanoseconds since trace creation")
                );
                assert!(report["diagnostic_trace"]["events"].is_array());
                assert!(report["diagnostic_trace"]["foreground"].is_array());
                assert_eq!(report["diagnostic_trace"]["journal_lost"], json!(0));
                assert_eq!(
                    report["metrics"]["allocs_per_frame"]["ours"]["max"],
                    json!(0.0),
                    "B10/Q5: shell pan+instrument at {} Hz must allocate 0 in ours: {report}",
                    rate.hz()
                );
                let cmp = crate::compare::compare(&report, &report, 10.0, &[])
                    .expect("shell pan+instrument report is compare-compatible");
                assert!(cmp.passed());
            }
        }
    }
}
