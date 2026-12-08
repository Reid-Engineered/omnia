//! `S3.6`: golden test target for the live Milestone S3 workspace scene (`GRAPHITE` and `GRAY`
//! themes at scale factors `1.0`, `1.25`, `1.5`, `1440×900`): `wien-oscillator-live.ron` on the
//! sheet with `XSC1` floating (`OscilloscopeView`) and `Panel::Results` docked open, driven by real
//! `RIS-C` `TRAN 0..40 ms` waveforms.
//!
//! Windows golden PNGs belong under `tests/golden/sim/wien-live-workspace-<theme>-<scale>.png`
//! and are captured on Windows with
//! `OMNIA_GOLDEN_UPDATE=1 cargo test -p omnia-app --test sim_workspace_golden`.
//! Skips under `OMNIA_HEADLESS_CI=1` and on Linux/FreeBSD (no `render_to_image`, `T0.8`).

use std::{fs, path::Path, sync::Arc};

use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div, px,
    size,
};
use omnia_app::{
    Shell, Workspace,
    actions::InstrumentKind,
    keymap,
    panels::Panel,
    persist::{Prefs, RecentFiles},
    theme::{self, ActiveTheme, ThemeChoice},
};
use omnia_circuit::Circuit;
use omnia_doc::Doc;
use omnia_golden::{Hooks, SCALE_FACTORS, Shot, Suite, scale_tag};
use omnia_sim::{
    Analysis, CircuitIr, ProbeSpec, Sample, SimResult, SolverOptions, Trace, TraceKind,
};
use omnia_sim_risc::RiscEngine;
use omnia_symbols::SymbolLibrary;

const THEMES: [(&str, ThemeChoice); 2] = [
    ("graphite", ThemeChoice::Graphite),
    ("gray", ThemeChoice::Gray),
];

struct Probe {
    shells: [Entity<Shell>; 2],
    current: usize,
}

impl Render for Probe {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let choice = THEMES[self.current].1;
        if !std::ptr::eq(theme::theme(cx), choice.resolve()) {
            cx.set_global(ActiveTheme::new(choice));
        }
        div().size_full().child(self.shells[self.current].clone())
    }
}

fn solve_wien_live_tran(doc: &Doc) -> SimResult {
    let symbols = SymbolLibrary::builtin();
    let circuit = Circuit::build(doc, &symbols);
    let bindings = circuit.bindings(doc).expect("bindings");
    let analysis = Analysis::Tran {
        step_s: 20e-6,
        stop_s: 40e-3,
        start_s: 0.0,
        max_step_s: Some(20e-6),
        uic: true,
    };
    let probes = [
        ProbeSpec::net_voltage("V(OUT)", "OUT"),
        ProbeSpec::net_voltage("V(N+)", "N+"),
    ];
    let (ir, map) = CircuitIr::lower(doc, &bindings, &analysis, &probes).expect("lower");
    let engine = RiscEngine::with_options(SolverOptions::INTERACTIVE).expect("valid options");
    engine
        .start_with_source_map(
            Arc::new(ir),
            Arc::new(map),
            analysis,
            Vec::new(),
            Vec::new(),
        )
        .expect("start RIS-C")
        .wait()
        .expect("wait RIS-C")
}

fn tran_samples<'a>(result: &'a SimResult, name: &str) -> &'a [Sample] {
    match result.trace(name).expect("trace present") {
        Trace::Real(TraceKind::Transient, samples) => samples.as_slice(),
        _ => panic!("expected TRAN trace for {name}"),
    }
}

fn build_shell(
    choice: ThemeChoice,
    doc_bytes: &[u8],
    sim_result: &SimResult,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Shell> {
    cx.set_global(ActiveTheme::new(choice));
    let doc = Doc::load(doc_bytes).expect("load wien-oscillator-live.ron");
    let workspace = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
    let shell = cx.new(|cx| Shell::new(workspace.clone(), window, cx));
    let doc_entity = cx.new(|_| doc);
    workspace.update(cx, |ws, cx| {
        ws.open_doc(doc_entity, None, "wien-oscillator-live".into(), window, cx);
        ws.open_live_instrument(InstrumentKind::Oscilloscope, window, cx);
        ws.toggle_panel(Panel::Results, cx);
    });
    if let Some(scope) = workspace.read(cx).oscilloscope_view().cloned() {
        let ch_a = tran_samples(sim_result, "V(OUT)");
        let ch_b = tran_samples(sim_result, "V(N+)");
        scope.update(cx, |s, cx| {
            s.load_static_traces(ch_a, ch_b, cx);
            s.set_subtitle("Ch A: V(OUT)  ·  Ch B: V(N+)", cx);
        });
    }
    if let Some(panel) = workspace.read(cx).results_panel().cloned() {
        panel.update(cx, |p, cx| p.set_result(Some(sim_result), false, cx));
    }
    shell
}

fn main() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture = manifest_dir.join("../../tests/golden/sim/wien-oscillator-live.ron");

    let suite = Suite::new(
        manifest_dir.join("../../tests/golden/sim"),
        Path::new(env!("CARGO_TARGET_TMPDIR")).join("golden-sim-workspace"),
    );
    let content = size(px(1440.0), px(900.0));

    let mut shots = Vec::new();
    for (index, (theme_name, _)) in THEMES.iter().enumerate() {
        for scale_factor in SCALE_FACTORS {
            shots.push(Shot {
                name: format!(
                    "wien-live-workspace-{theme_name}-{}",
                    scale_tag(scale_factor)
                ),
                scale_factor,
                content: None,
                prepare: Box::new(move |probe: &mut Probe| probe.current = index),
            });
        }
    }

    let build = move |window: &mut Window, cx: &mut App| -> Entity<Probe> {
        let doc_bytes = fs::read(&fixture).expect("read tests/golden/sim/wien-oscillator-live.ron");
        let doc = Doc::load(doc_bytes.as_slice()).expect("load wien-oscillator-live.ron");
        let sim_result = solve_wien_live_tran(&doc);

        omnia_app::load_fonts(cx).expect("register bundled Omnia fonts");
        cx.set_global(Prefs::default());
        cx.set_global(RecentFiles::default());
        cx.bind_keys(keymap::default_bindings());
        window.resize(content);

        let shells =
            THEMES.map(|(_, choice)| build_shell(choice, &doc_bytes, &sim_result, window, cx));
        cx.new(|_| Probe { shells, current: 0 })
    };

    omnia_golden::run_with(
        omnia_app::application(),
        "sim_workspace_goldens_match",
        &suite,
        content,
        Hooks {
            set_scale_factor: |window, sf| window.set_scale_factor(sf),
            render_to_image: |window| window.render_to_image().map_err(|e| e.to_string()),
        },
        build,
        shots,
    );
}
