//! `S3.3`: golden test for the floating Oscilloscope (`XSC1`, `576×468` inside `U4.1`'s frame).
//!
//! Renders `Workspace` with `OscilloscopeView` mounted inside `InstrumentLayer` (`GRAPHITE` and
//! `GRAY` themes at scale factors `1.0`, `1.25`, `1.5`, `1440×900`) showing start-up waveforms
//! matching the Wien oscillator cadence.
//!
//! Windows golden PNGs belong under `tests/golden/sim/scope-<theme>-<scale>.png` and are captured
//! on Windows with `OMNIA_GOLDEN_UPDATE=1 cargo test -p omnia-app --test scope_golden`.
//! Skips under `OMNIA_HEADLESS_CI=1` and on Linux/FreeBSD (no `render_to_image`, `T0.8`).

use std::{f64::consts::TAU, path::Path};

use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div, px,
    size,
};
use omnia_app::{
    Workspace,
    actions::InstrumentKind,
    instruments::OscilloscopeView,
    keymap,
    persist::{Prefs, RecentFiles},
    theme::{self, ActiveTheme, ThemeChoice},
};
use omnia_golden::{Hooks, SCALE_FACTORS, Shot, Suite, scale_tag};
use omnia_sim::Sample;

const THEMES: [(&str, ThemeChoice); 2] = [
    ("graphite", ThemeChoice::Graphite),
    ("gray", ThemeChoice::Gray),
];

struct Probe {
    workspaces: [Entity<Workspace>; 2],
    current: usize,
}

impl Render for Probe {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let choice = THEMES[self.current].1;
        if !std::ptr::eq(theme::theme(cx), choice.resolve()) {
            cx.set_global(ActiveTheme::new(choice));
        }
        div()
            .size_full()
            .child(self.workspaces[self.current].clone())
    }
}

fn wien_startup_traces() -> (Vec<Sample>, Vec<Sample>) {
    let sample_rate = 100_000.0;
    let count = 2_400; // 24 ms
    let freq = 723.4;
    let mut a = Vec::with_capacity(count);
    let mut b = Vec::with_capacity(count);
    for i in 0..count {
        let t = i as f64 / sample_rate;
        let env = if t < 0.004 {
            0.12
        } else {
            (0.12 + (t - 0.004) * 35.0).min(1.0)
        };
        let phase = TAU * freq * t;
        a.push(Sample {
            t,
            y: 3.0 * env * phase.sin(),
        });
        b.push(Sample {
            t,
            y: 1.0 * env * phase.sin(),
        });
    }
    (a, b)
}

fn build_workspace(
    choice: ThemeChoice,
    ch_a: &[Sample],
    ch_b: &[Sample],
    window: &mut Window,
    cx: &mut App,
) -> Entity<Workspace> {
    cx.set_global(ActiveTheme::new(choice));
    let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
    let scope = cx.new(|_| OscilloscopeView::new(choice.resolve()));
    scope.update(cx, |s, cx| s.load_static_traces(ch_a, ch_b, cx));
    if let Some(layer) = workspace.read(cx).instrument_layer().cloned() {
        layer.update(cx, |layer, cx| {
            layer.open(InstrumentKind::Oscilloscope, window, cx);
            layer.set_content(InstrumentKind::Oscilloscope, scope.into(), cx);
        });
    }
    workspace
}

fn main() {
    let suite = Suite::new(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/sim"),
        Path::new(env!("CARGO_TARGET_TMPDIR")).join("golden-scope"),
    );
    let content = size(px(1440.0), px(900.0));

    let mut shots = Vec::new();
    for (index, (theme_name, _)) in THEMES.iter().enumerate() {
        for scale_factor in SCALE_FACTORS {
            shots.push(Shot {
                name: format!("scope-{theme_name}-{}", scale_tag(scale_factor)),
                scale_factor,
                content: None,
                prepare: Box::new(move |probe: &mut Probe| probe.current = index),
            });
        }
    }

    let build = move |window: &mut Window, cx: &mut App| -> Entity<Probe> {
        omnia_app::load_fonts(cx).expect("register bundled Omnia fonts");
        cx.set_global(Prefs::default());
        cx.set_global(RecentFiles::default());
        cx.bind_keys(keymap::default_bindings());
        window.resize(content);

        let (ch_a, ch_b) = wien_startup_traces();
        let workspaces =
            THEMES.map(|(_, choice)| build_workspace(choice, &ch_a, &ch_b, window, cx));
        cx.new(|_| Probe {
            workspaces,
            current: 0,
        })
    };

    omnia_golden::run_with(
        omnia_app::application(),
        "scope_goldens_match",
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
