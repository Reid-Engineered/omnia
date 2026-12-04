//! `U3.2` (`UTC-theme`): verifies pixel-for-pixel equality between a live theme-switched
//! `Workspace` (Graphite -> Gray -> Graphite) and fresh starts in each theme at every golden
//! scale factor (`1.0`, `1.25`, `1.5`), without depending on `UH2`'s uncommitted PNG baselines or
//! modifying `U1.9`'s `golden_shell.rs`.
//!
//! Skips under `OMNIA_HEADLESS_CI` and on Linux/FreeBSD (no `render_to_image`, `T0.8`).

use std::time::Duration;

use gpui::{
    App, AppContext, Bounds, Context, Entity, IntoElement, ParentElement, Pixels, Render, Size,
    Styled, Window, WindowBounds, WindowHandle, WindowOptions, div, point, px, size,
};
use omnia_app::{
    Workspace,
    persist::{Prefs, RecentFiles},
    theme::{self, ActiveTheme, ThemeChoice},
};
use omnia_golden::{RgbaImage, SCALE_FACTORS, compare, device_size, scale_tag, skip_reason};

const WATCHDOG: Duration = Duration::from_secs(120);

const THEMES: [(&str, ThemeChoice); 2] = [
    ("graphite", ThemeChoice::Graphite),
    ("gray", ThemeChoice::Gray),
];

#[derive(Clone, Copy)]
enum Source {
    Fresh,
    Switched,
}

const STEPS: [(Source, usize); 5] = [
    (Source::Switched, 0),
    (Source::Switched, 1),
    (Source::Switched, 0),
    (Source::Fresh, 0),
    (Source::Fresh, 1),
];

struct Frame {
    inner: Entity<Probe>,
    content: Size<Pixels>,
}

impl Render for Frame {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(self.content.width)
            .h(self.content.height)
            .overflow_hidden()
            .child(self.inner.clone())
    }
}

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

fn crop_top_left(image: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    let stride = image.width() as usize * 4;
    let row_bytes = w as usize * 4;
    let raw = image.as_raw();
    let mut cropped = Vec::with_capacity(row_bytes * h as usize);
    for y in 0..h as usize {
        let start = y * stride;
        cropped.extend_from_slice(&raw[start..start + row_bytes]);
    }
    RgbaImage::from_raw(w, h, cropped).expect("valid cropped RGBA buffer")
}

fn capture_step(
    cx: &mut App,
    win: WindowHandle<Frame>,
    content: Size<Pixels>,
    scale_factor: f32,
    step: (Source, usize),
) -> Result<RgbaImage, String> {
    let label = format!(
        "{}-{}-{}",
        match step.0 {
            Source::Fresh => "fresh",
            Source::Switched => "switched",
        },
        THEMES[step.1].0,
        scale_tag(scale_factor)
    );
    win.update(cx, |frame, _, cx| {
        frame.content = content;
        frame.inner.update(cx, |probe, cx| {
            probe.current = step;
            cx.notify();
        });
        cx.notify();
    })
    .map_err(|e| format!("{label}: update view: {e}"))?;

    let image = cx
        .update_window(win.into(), |_, window, cx| {
            window.set_scale_factor(scale_factor);
            window.draw(cx).clear(cx);
            if window.scale_factor() != scale_factor {
                return Err(format!(
                    "scale factor is {}, not {scale_factor}",
                    window.scale_factor()
                ));
            }
            window.render_to_image().map_err(|e| e.to_string())
        })
        .map_err(|e| format!("{label}: draw: {e}"))?
        .map_err(|e| format!("{label}: render_to_image: {e}"))?;

    let (w, h) = device_size(content, scale_factor);
    if image.width() < w || image.height() < h {
        return Err(format!(
            "{label}: window rendered {}x{} device pixels, smaller than {w}x{h}",
            image.width(),
            image.height()
        ));
    }
    Ok(crop_top_left(&image, w, h))
}

fn verify_all(
    cx: &mut App,
    win: WindowHandle<Frame>,
    content: Size<Pixels>,
) -> Result<usize, String> {
    let mut checks = 0usize;
    for scale_factor in SCALE_FACTORS {
        let tag = scale_tag(scale_factor);
        let sw_graphite_1 = capture_step(cx, win, content, scale_factor, STEPS[0])?;
        let sw_gray = capture_step(cx, win, content, scale_factor, STEPS[1])?;
        let sw_graphite_2 = capture_step(cx, win, content, scale_factor, STEPS[2])?;
        let fr_graphite = capture_step(cx, win, content, scale_factor, STEPS[3])?;
        let fr_gray = capture_step(cx, win, content, scale_factor, STEPS[4])?;

        for (label, expected, actual) in [
            ("switched-initial-graphite", &fr_graphite, &sw_graphite_1),
            ("switched-gray", &fr_gray, &sw_gray),
            ("switched-return-graphite", &fr_graphite, &sw_graphite_2),
        ] {
            let cmp = compare(expected, actual)?;
            println!(
                "  {label}@{tag}: differing={}/{} (limit={}, max_delta={})",
                cmp.differing,
                cmp.pixels,
                cmp.limit(),
                cmp.max_delta
            );
            if !cmp.passes() {
                return Err(format!(
                    "{label}@{tag} failed comparison: {}/{} differing pixels (limit {}, max_delta {})",
                    cmp.differing,
                    cmp.pixels,
                    cmp.limit(),
                    cmp.max_delta
                ));
            }
            checks += 1;
        }

        let distinct = compare(&fr_graphite, &fr_gray)?;
        if distinct.passes() {
            return Err(format!(
                "fresh graphite and gray at {tag} were unexpectedly identical ({}/{} differing)",
                distinct.differing, distinct.pixels
            ));
        }
        checks += 1;
    }
    Ok(checks)
}

fn main() {
    if let Some(reason) = skip_reason() {
        println!("test workspace_theme_switch_matches_fresh ... skipped: {reason}");
        return;
    }

    std::thread::spawn(move || {
        std::thread::sleep(WATCHDOG);
        eprintln!(
            "workspace_theme_switch_matches_fresh did not finish within {} s",
            WATCHDOG.as_secs()
        );
        std::process::exit(3);
    });

    let content = size(px(1440.0), px(900.0));
    let max_scale = SCALE_FACTORS.into_iter().fold(1.0_f32, f32::max);
    let window_size = size(
        px((f32::from(content.width) * max_scale).ceil()),
        px((f32::from(content.height) * max_scale).ceil()),
    );

    omnia_app::application().run(move |cx: &mut App| {
        let bounds = Bounds::new(point(px(0.0), px(0.0)), window_size);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(window_size),
                show: false,
                focus: false,
                ..Default::default()
            },
            |window, cx| {
                window.resize(window_size);
                omnia_app::load_fonts(cx).expect("register bundled Omnia fonts");
                cx.set_global(Prefs::default());
                cx.set_global(RecentFiles::default());
                let build_in = |choice, cx: &mut App| {
                    cx.set_global(ActiveTheme::new(choice));
                    cx.new(|cx| Workspace::new(None).with_sheet(cx))
                };
                let fresh = THEMES.map(|(_, choice)| build_in(choice, cx));
                let switched = build_in(THEMES[0].1, cx);
                let probe = cx.new(|_| Probe {
                    fresh,
                    switched,
                    current: STEPS[0],
                });
                cx.new(|_| Frame {
                    inner: probe,
                    content,
                })
            },
        );
        let win: WindowHandle<Frame> = match opened {
            Ok(win) => win,
            Err(e) => {
                eprintln!("workspace_theme_switch_matches_fresh: open hidden window: {e}");
                std::process::exit(1);
            }
        };
        cx.spawn(async move |cx| {
            let result = cx.update(|cx| verify_all(cx, win, content));
            match result {
                Ok(checks) => {
                    println!("test workspace_theme_switch_matches_fresh ... ok ({checks} checks)");
                }
                Err(e) => {
                    eprintln!("workspace_theme_switch_matches_fresh failed: {e}");
                    std::process::exit(1);
                }
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
