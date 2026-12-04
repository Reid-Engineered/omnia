//! `U4.6`: verifies Home card schematic preview rendering (`HomePreviewElement` inside
//! `HomeScreen` and standalone `stage/paper` thumbnail) in both themes (`Graphite`, `Gray`) at
//! every golden scale factor (`1.0`, `1.25`, `1.5`), without touching `U1.9`'s `golden_shell.rs`.
//!
//! Skips under `OMNIA_HEADLESS_CI` and on Linux/FreeBSD (no `render_to_image`, `T0.8`).

use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, UNIX_EPOCH},
};

use gpui::{
    App, AppContext, Bounds, Context, Entity, IntoElement, ParentElement, Pixels, Render, Size,
    Styled, Window, WindowBounds, WindowHandle, WindowOptions, div, point, px, size,
};
use omnia_app::{
    HomeScreen,
    actions::CommandState,
    files,
    home::{
        cards::HOME_THUMB_HEIGHT,
        preview::{HomePreviewElement, PreviewSummary},
    },
    persist::{Prefs, RecentEntry, RecentFiles},
    theme::{self, ActiveTheme, ThemeChoice},
};
use omnia_doc::{Command, Doc, GRID_NM, Orient, Pt, Wire};
use omnia_golden::{RgbaImage, SCALE_FACTORS, compare, device_size, scale_tag, skip_reason};
use omnia_symbols::SymbolLibrary;

const WATCHDOG: Duration = Duration::from_secs(120);
const WINDOW_CONTENT: Size<Pixels> = size(px(1440.0), px(900.0));
const THUMB_WIDTH: f32 = 340.0;

const THEMES: [(&str, ThemeChoice); 2] = [
    ("graphite", ThemeChoice::Graphite),
    ("gray", ThemeChoice::Gray),
];

struct TempFileGuard {
    dir: PathBuf,
    file: PathBuf,
}

impl TempFileGuard {
    fn new() -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "omnia-home-preview-golden-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create golden temp dir");
        let file = dir.join("wien-preview.omnia");
        Self { dir, file }
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[derive(Clone, Copy)]
enum Mode {
    HomeWithPreview,
    HomeWithoutPreview,
    ThumbOnly,
}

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
    home_with_preview: Entity<HomeScreen>,
    home_without_preview: Entity<HomeScreen>,
    preview: PreviewSummary,
    theme_index: usize,
    mode: Mode,
}

impl Render for Probe {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let choice = THEMES[self.theme_index].1;
        let active = choice.resolve();
        if !std::ptr::eq(theme::theme(cx), active) {
            cx.set_global(ActiveTheme::new(choice));
        }
        match self.mode {
            Mode::HomeWithPreview => div()
                .size_full()
                .child(self.home_with_preview.clone())
                .into_any_element(),
            Mode::HomeWithoutPreview => div()
                .size_full()
                .child(self.home_without_preview.clone())
                .into_any_element(),
            Mode::ThumbOnly => div()
                .w(px(THUMB_WIDTH))
                .h(px(HOME_THUMB_HEIGHT))
                .bg(theme::color(active.stage_paper))
                .child(HomePreviewElement::new(
                    self.preview.clone(),
                    theme::color(active.stage_ink),
                ))
                .into_any_element(),
        }
    }
}

fn build_sample_doc(path: &std::path::Path) -> (Doc, PreviewSummary) {
    let lib = SymbolLibrary::builtin();
    let resistor = lib.by_name("Resistor-IEEE-Standard").unwrap();
    let capacitor = lib.by_name("Capacitor-IEEE-NonPolarized").unwrap();

    let mut doc = Doc::new();
    doc.apply(lib.place_command(
        resistor,
        Pt { x: 0, y: 0 },
        Orient::default(),
        "R1".into(),
        "10k".into(),
    ))
    .unwrap();
    doc.apply(lib.place_command(
        capacitor,
        Pt {
            x: 8 * GRID_NM,
            y: 0,
        },
        Orient::default(),
        "C1".into(),
        "100n".into(),
    ))
    .unwrap();
    doc.apply(lib.place_command(
        resistor,
        Pt {
            x: 8 * GRID_NM,
            y: 6 * GRID_NM,
        },
        Orient::default(),
        "R2".into(),
        "10k".into(),
    ))
    .unwrap();
    doc.apply(Command::AddWires(vec![
        Wire {
            a: Pt {
                x: 2 * GRID_NM,
                y: 0,
            },
            b: Pt {
                x: 6 * GRID_NM,
                y: 0,
            },
        },
        Wire {
            a: Pt {
                x: 10 * GRID_NM,
                y: 0,
            },
            b: Pt {
                x: 10 * GRID_NM,
                y: 6 * GRID_NM,
            },
        },
        Wire {
            a: Pt {
                x: 2 * GRID_NM,
                y: 6 * GRID_NM,
            },
            b: Pt {
                x: 6 * GRID_NM,
                y: 6 * GRID_NM,
            },
        },
    ]))
    .unwrap();
    let (bytes, _) = files::serialize_doc(&doc).unwrap();
    files::save_bytes(path, &bytes).unwrap();
    let preview = PreviewSummary::from_doc(&doc).expect("non-empty preview summary");
    (doc, preview)
}

fn crop_region(image: &RgbaImage, x: u32, y: u32, w: u32, h: u32) -> RgbaImage {
    let stride = image.width() as usize * 4;
    let row_bytes = w as usize * 4;
    let start_x = x as usize * 4;
    let raw = image.as_raw();
    let mut cropped = Vec::with_capacity(row_bytes * h as usize);
    for row in y as usize..(y + h) as usize {
        let start = row * stride + start_x;
        cropped.extend_from_slice(&raw[start..start + row_bytes]);
    }
    RgbaImage::from_raw(w, h, cropped).expect("valid cropped RGBA buffer")
}

fn crop_top_left(image: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    crop_region(image, 0, 0, w, h)
}

fn capture(
    cx: &mut App,
    win: WindowHandle<Frame>,
    content: Size<Pixels>,
    scale_factor: f32,
    theme_index: usize,
    mode: Mode,
) -> Result<RgbaImage, String> {
    win.update(cx, |frame, _, cx| {
        frame.content = content;
        frame.inner.update(cx, |probe, cx| {
            probe.theme_index = theme_index;
            probe.mode = mode;
            cx.notify();
        });
        cx.notify();
    })
    .map_err(|e| format!("update frame: {e}"))?;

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
        .map_err(|e| format!("draw window: {e}"))?
        .map_err(|e| format!("render_to_image: {e}"))?;

    let (w, h) = device_size(content, scale_factor);
    if image.width() < w || image.height() < h {
        return Err(format!(
            "rendered {}x{}, smaller than {w}x{h}",
            image.width(),
            image.height()
        ));
    }
    Ok(crop_top_left(&image, w, h))
}

fn to_u8(channel: f32) -> u8 {
    (channel * 255.0).round().clamp(0.0, 255.0) as u8
}

fn count_matching_pixels(image: &RgbaImage, target: omnia_theme::Rgba) -> usize {
    let tr = to_u8(target.r);
    let tg = to_u8(target.g);
    let tb = to_u8(target.b);
    image
        .pixels()
        .filter(|p| {
            p.0[0].abs_diff(tr) <= 2 && p.0[1].abs_diff(tg) <= 2 && p.0[2].abs_diff(tb) <= 2
        })
        .count()
}

fn verify_all(cx: &mut App, win: WindowHandle<Frame>) -> Result<usize, String> {
    let mut checks = 0usize;
    let thumb_content = size(px(THUMB_WIDTH), px(HOME_THUMB_HEIGHT));

    for (theme_index, (theme_name, choice)) in THEMES.iter().enumerate() {
        let theme = choice.resolve();
        let mut prev_ink_pixels = 0usize;
        for scale_factor in SCALE_FACTORS {
            let tag = scale_tag(scale_factor);

            let home_a = capture(
                cx,
                win,
                WINDOW_CONTENT,
                scale_factor,
                theme_index,
                Mode::HomeWithPreview,
            )?;
            let home_b = capture(
                cx,
                win,
                WINDOW_CONTENT,
                scale_factor,
                theme_index,
                Mode::HomeWithPreview,
            )?;
            let home_cmp = compare(&home_a, &home_b)?;
            if !home_cmp.passes() {
                return Err(format!(
                    "home preview repeatability {theme_name}@{tag} failed: {}/{} differing",
                    home_cmp.differing, home_cmp.pixels
                ));
            }
            checks += 1;

            let home_fallback = capture(
                cx,
                win,
                WINDOW_CONTENT,
                scale_factor,
                theme_index,
                Mode::HomeWithoutPreview,
            )?;
            let cx0 = (330.0 * scale_factor).round() as u32;
            let cy0 = (130.0 * scale_factor).round() as u32;
            let cw = (360.0 * scale_factor).round() as u32;
            let ch = (260.0 * scale_factor).round() as u32;
            let card_with = crop_region(&home_a, cx0, cy0, cw, ch);
            let card_without = crop_region(&home_fallback, cx0, cy0, cw, ch);
            let diff_cmp = compare(&card_with, &card_without)?;
            if diff_cmp.passes() {
                return Err(format!(
                    "home preview card {theme_name}@{tag} unexpectedly matched fallback card ({}/{} differing)",
                    diff_cmp.differing, diff_cmp.pixels
                ));
            }
            checks += 1;

            let thumb_a = capture(
                cx,
                win,
                thumb_content,
                scale_factor,
                theme_index,
                Mode::ThumbOnly,
            )?;
            let thumb_b = capture(
                cx,
                win,
                thumb_content,
                scale_factor,
                theme_index,
                Mode::ThumbOnly,
            )?;
            let thumb_cmp = compare(&thumb_a, &thumb_b)?;
            if !thumb_cmp.passes() {
                return Err(format!(
                    "thumb preview repeatability {theme_name}@{tag} failed: {}/{} differing",
                    thumb_cmp.differing, thumb_cmp.pixels
                ));
            }
            let paper_pixels = count_matching_pixels(&thumb_a, theme.stage_paper);
            let ink_pixels = count_matching_pixels(&thumb_a, theme.stage_ink);
            if paper_pixels == 0 || ink_pixels == 0 {
                return Err(format!(
                    "thumb preview {theme_name}@{tag} missing paper ({paper_pixels}) or ink ({ink_pixels}) pixels"
                ));
            }
            if ink_pixels < prev_ink_pixels {
                return Err(format!(
                    "thumb preview {theme_name}@{tag} ink pixels {ink_pixels} shrunk below {prev_ink_pixels}"
                ));
            }
            prev_ink_pixels = ink_pixels;
            println!(
                "  {theme_name}@{tag}: home_diff={}/{}, thumb_paper={paper_pixels}, thumb_ink={ink_pixels}",
                diff_cmp.differing, diff_cmp.pixels
            );
            checks += 1;
        }
    }
    Ok(checks)
}

fn main() {
    if let Some(reason) = skip_reason() {
        println!("test home_preview_golden ... skipped: {reason}");
        return;
    }

    std::thread::spawn(move || {
        std::thread::sleep(WATCHDOG);
        eprintln!(
            "home_preview_golden did not finish within {} s",
            WATCHDOG.as_secs()
        );
        std::process::exit(3);
    });

    let guard = TempFileGuard::new();
    let sample_path = guard.file.clone();
    let (doc, preview) = build_sample_doc(&sample_path);
    let part_count = doc.part_count() as u32;

    let max_scale = SCALE_FACTORS.into_iter().fold(1.0_f32, f32::max);
    let window_size = size(
        px((f32::from(WINDOW_CONTENT.width) * max_scale).ceil()),
        px((f32::from(WINDOW_CONTENT.height) * max_scale).ceil()),
    );

    let sample_path_for_win = sample_path.clone();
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
                ActiveTheme::install(cx);

                let opened_time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
                let mut recent_with = RecentFiles::new();
                recent_with.record(RecentEntry {
                    path: sample_path_for_win.clone(),
                    opened: opened_time,
                    center: (0, 0),
                    zoom: 1.0,
                    parts: part_count,
                    preview: Some(preview.clone()),
                });
                cx.set_global(recent_with);
                let cmd_with = cx.new(|_| CommandState::default());
                let home_with_preview = cx.new(|cx| HomeScreen::new(cmd_with, None, cx));

                let mut recent_without = RecentFiles::new();
                recent_without.record(RecentEntry {
                    path: sample_path_for_win,
                    opened: opened_time,
                    center: (0, 0),
                    zoom: 1.0,
                    parts: part_count,
                    preview: None,
                });
                cx.set_global(recent_without);
                let cmd_without = cx.new(|_| CommandState::default());
                let home_without_preview = cx.new(|cx| HomeScreen::new(cmd_without, None, cx));

                let probe = cx.new(|_| Probe {
                    home_with_preview,
                    home_without_preview,
                    preview,
                    theme_index: 0,
                    mode: Mode::HomeWithPreview,
                });
                cx.new(|_| Frame {
                    inner: probe,
                    content: WINDOW_CONTENT,
                })
            },
        );
        let win: WindowHandle<Frame> = match opened {
            Ok(win) => win,
            Err(e) => {
                drop(guard);
                eprintln!("home_preview_golden: open hidden window: {e}");
                std::process::exit(1);
            }
        };
        cx.spawn(async move |cx| {
            let result = cx.update(|cx| verify_all(cx, win));
            drop(guard);
            match result {
                Ok(checks) => {
                    println!("test home_preview_golden ... ok ({checks} checks)");
                }
                Err(e) => {
                    eprintln!("home_preview_golden failed: {e}");
                    std::process::exit(1);
                }
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
