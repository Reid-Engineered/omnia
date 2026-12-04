//! U4.3: goldens at the UK1 minimum window (UTC-small, UD12). Renders `Workspace` at 960x600
//! with enough tabs to overflow, in both themes at scale factors 1.0, 1.25 and 1.5, and
//! compares each image with `tests/golden/shell/small-<theme>-<scale>.png` under the golden
//! rule in `omnia_golden` (at most 0.1% of pixels differ by more than 2/255 per channel).
//!
//! The PNGs are generated and reviewed on a Windows development machine:
//! set `OMNIA_GOLDEN_UPDATE=1` and run `cargo test -p omnia-app --test small_sizes_golden`.
//! Until they are committed a non-headless run reports them missing. Skips under
//! OMNIA_HEADLESS_CI and on Linux/FreeBSD (no `render_to_image`, T0.8), like the other
//! window tests. The headless UTC-small tests (no overlapping bounds) are in
//! `src/chrome/toolbar.rs`.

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
/// Untitled tabs added to the first, so the tab list overflows at 960 wide.
const EXTRA_TABS: usize = 11;

/// One workspace per theme, each built while its theme was the active global.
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
        Path::new(env!("CARGO_TARGET_TMPDIR")).join("golden-small-sizes"),
    );
    // UK1's minimum window.
    let content = size(px(960.0), px(600.0));

    let mut shots = Vec::new();
    for (index, (theme_name, _)) in THEMES.iter().enumerate() {
        for scale_factor in SCALE_FACTORS {
            shots.push(Shot {
                name: format!("small-{theme_name}-{}", scale_tag(scale_factor)),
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
        // The chrome lays itself out from the window's width, so the window is the box: the
        // harness opens it larger to hold the box at 1.5 on any display.
        window.resize(content);
        let workspaces = THEMES.map(|(_, choice)| {
            cx.set_global(ActiveTheme::new(choice));
            let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
            workspace.update(cx, |workspace, cx| {
                for _ in 0..EXTRA_TABS {
                    workspace
                        .new_document(window, cx)
                        .expect("a new untitled tab");
                }
            });
            workspace
        });
        cx.new(|_| Probe {
            workspaces,
            current: 0,
        })
    };
    omnia_golden::run_with(
        omnia_app::application(),
        "small_size_goldens_match",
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
