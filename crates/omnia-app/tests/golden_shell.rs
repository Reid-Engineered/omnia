//! U1.9: workspace goldens. Renders `Workspace` with the paper-and-grid sheet at 1440x900
//! with `render_to_image` (G12) in both themes at scale factors 1.0, 1.25 and 1.5, and
//! compares each image with `tests/golden/shell/workspace-<theme>-<scale>.png` under the
//! golden rule in `omnia_golden` (at most 0.1% of pixels differ by more than 2/255 per
//! channel). `cargo xtask golden --update` rewrites the PNGs.
//!
//! The goldens are committed only after UH2 approves the side-by-side in
//! `docs/measurements/U1.9.md`; until then a non-headless run reports the missing PNGs.
//! U3.2 (`UTC-theme`): the same PNGs also judge one workspace drawn and then switched between
//! the themes, so a switch must look like a fresh start. Under `--update` the fresh starts are
//! written last.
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

/// Which workspace a shot draws.
#[derive(Clone, Copy)]
enum Source {
    /// The one built while the shot's theme was the active global.
    Fresh,
    /// The one built in Graphite and switched to each later shot's theme (UD13).
    Switched,
}

/// Per scale factor, as `(source, theme index)`: the switching workspace goes Graphite, Gray,
/// Graphite, then a fresh start in each theme, last, so `--update` keeps those pixels.
const STEPS: [(Source, usize); 5] = [
    (Source::Switched, 0),
    (Source::Switched, 1),
    (Source::Switched, 0),
    (Source::Fresh, 0),
    (Source::Fresh, 1),
];

/// One fresh workspace per theme, each built while its theme was the active global so its
/// canvas and status bar bake that theme, and one that is switched. Rendering a workspace
/// re-points the global at the shot's theme first: the chrome reads it at render time.
///
/// The harness draws every shot inside one app update, so no observer runs between shots:
/// the switched workspace is handed the theme with [`Workspace::apply_theme`], the call its
/// observation of the global makes. That each view observes is `utc_theme`'s headless half.
struct Probe {
    fresh: [Entity<Workspace>; 2],
    switched: Entity<Workspace>,
    current: (Source, usize),
}

impl Render for Probe {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (source, index) = self.current;
        let choice = THEMES[index].1;
        if !std::ptr::eq(theme::theme(cx), choice.resolve()) {
            cx.set_global(ActiveTheme::new(choice));
        }
        let workspace = match source {
            Source::Fresh => &self.fresh[index],
            Source::Switched => {
                self.switched
                    .update(cx, |workspace, cx| workspace.apply_theme(cx));
                &self.switched
            }
        };
        div().size_full().child(workspace.clone())
    }
}

fn main() {
    let suite = Suite::new(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/shell"),
        Path::new(env!("CARGO_TARGET_TMPDIR")).join("golden-shell"),
    );
    let content = size(px(1440.0), px(900.0));

    let mut shots = Vec::new();
    for scale_factor in SCALE_FACTORS {
        for (source, index) in STEPS {
            shots.push(Shot {
                name: format!("workspace-{}-{}", THEMES[index].0, scale_tag(scale_factor)),
                scale_factor,
                content: None,
                prepare: Box::new(move |probe: &mut Probe| probe.current = (source, index)),
            });
        }
    }

    let build = move |_: &mut Window, cx: &mut App| -> Entity<Probe> {
        omnia_app::load_fonts(cx).expect("register bundled Omnia fonts");
        cx.set_global(Prefs::default());
        cx.set_global(RecentFiles::default());
        let build_in = |choice, cx: &mut App| {
            cx.set_global(ActiveTheme::new(choice));
            cx.new(|cx| Workspace::new(None).with_sheet(cx))
        };
        let fresh = THEMES.map(|(_, choice)| build_in(choice, cx));
        let switched = build_in(THEMES[0].1, cx);
        cx.new(|_| Probe {
            fresh,
            switched,
            current: STEPS[0],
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
