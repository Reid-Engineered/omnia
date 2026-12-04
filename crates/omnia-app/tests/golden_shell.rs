//! U1.9: workspace goldens. Renders `Workspace` with the paper-and-grid sheet at 1440x900
//! with `render_to_image` (G12) in both themes at scale factors 1.0, 1.25 and 1.5, and
//! compares each image with `tests/golden/shell/workspace-<theme>-<scale>.png` under the
//! golden rule in `omnia_golden` (at most 0.1% of pixels differ by more than 2/255 per
//! channel). `cargo xtask golden --update` rewrites the PNGs.
//!
//! The goldens are committed only after UH2 approves the side-by-side in
//! `docs/measurements/U1.9.md`; until then a non-headless run reports the missing PNGs.
//! Skips under OMNIA_HEADLESS_CI and on Linux/FreeBSD (no `render_to_image`, T0.8), like
//! the other window tests.

use std::path::Path;

use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div, px,
    size,
};
use omnia_app::{
    Workspace,
    persist::{Prefs, RecentFiles},
    theme::{self, ActiveTheme, ThemeChoice},
};
use omnia_golden::{Hooks, SCALE_FACTORS, Shot, Suite, scale_tag};

const THEMES: [(&str, ThemeChoice); 2] = [
    ("graphite", ThemeChoice::Graphite),
    ("gray", ThemeChoice::Gray),
];

/// One workspace per theme, each built while its theme was the active global so its canvas
/// and status bar bake that theme (U3.2's live switching is not used here). Rendering a
/// workspace re-points the global at its theme first: the chrome reads it at render time.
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

fn main() {
    let suite = Suite::new(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/shell"),
        Path::new(env!("CARGO_TARGET_TMPDIR")).join("golden-shell"),
    );
    let content = size(px(1440.0), px(900.0));

    let mut shots = Vec::new();
    for (index, (theme_name, _)) in THEMES.iter().enumerate() {
        for scale_factor in SCALE_FACTORS {
            shots.push(Shot {
                name: format!("workspace-{theme_name}-{}", scale_tag(scale_factor)),
                scale_factor,
                content: None,
                prepare: Box::new(move |probe: &mut Probe| probe.current = index),
            });
        }
    }

    let build = move |_: &mut Window, cx: &mut App| -> Entity<Probe> {
        omnia_app::load_fonts(cx).expect("register bundled Omnia fonts");
        cx.set_global(Prefs::default());
        cx.set_global(RecentFiles::default());
        let workspaces = THEMES.map(|(_, choice)| {
            cx.set_global(ActiveTheme::new(choice));
            cx.new(|cx| Workspace::new(None).with_sheet(cx))
        });
        cx.new(|_| Probe {
            workspaces,
            current: 0,
        })
    };
    omnia_golden::run_with(
        omnia_app::application(),
        "workspace_goldens_match",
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
