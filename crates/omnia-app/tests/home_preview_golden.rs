//! `U4.6`: verifies Home card schematic preview rendering (`HomePreviewElement` inside
//! `HomeScreen` and standalone `stage/paper` thumbnail) in both themes (`Graphite`, `Gray`) at
//! all four golden/HiDPI scale factors (`1.0`, `1.25`, `1.5`, `2.0`), without touching `U1.9`'s
//! `golden_shell.rs`.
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
use omnia_doc::{Command, Doc, GRID_NM, Orient, Pt, SHEET_LIMIT_NM, Wire};
use omnia_golden::{RgbaImage, compare, device_size, scale_tag, skip_reason};
use omnia_symbols::SymbolLibrary;

const WATCHDOG: Duration = Duration::from_secs(120);
const WINDOW_CONTENT: Size<Pixels> = size(px(1440.0), px(900.0));
const THUMB_WIDTH: f32 = 340.0;
const GOLDEN_SCALES: [f32; 4] = [1.0, 1.25, 1.5, 2.0];
const BASE_SCALE: f64 = 20.0 / GRID_NM as f64;
const MAX_THUMBNAIL_ZOOM: f64 = 1.25;
const WIRE_WIDTH_NM: f64 = 254_000.0;
const RGB_CHANNEL_TOLERANCE: u8 = 2;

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

#[derive(Clone, Copy, Debug)]
struct PixelBox {
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
}

impl PixelBox {
    fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }
}

struct ExpectedLayout {
    parts: Vec<PixelBox>,
    wires: Vec<PixelBox>,
    ink_bbox: PixelBox,
    empty_regions: Vec<PixelBox>,
}

/// Independently projects the fixture `doc`'s world coordinates into expected device-pixel regions
/// for a thumbnail of `width_logical x height_logical` at `scale_factor`.
fn project_fixture(
    doc: &Doc,
    width_logical: f64,
    height_logical: f64,
    scale_factor: f32,
) -> ExpectedLayout {
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    let mut part_rects = Vec::new();
    for (id, _) in doc.parts() {
        if let Some(body) = doc.part_body(id) {
            min_x = min_x.min(body.min.x);
            min_y = min_y.min(body.min.y);
            max_x = max_x.max(body.max.x);
            max_y = max_y.max(body.max.y);
            part_rects.push(body);
        }
        if let Some(pins) = doc.pins(id) {
            for &p in pins {
                let cx = p.x.clamp(-SHEET_LIMIT_NM, SHEET_LIMIT_NM);
                let cy = p.y.clamp(-SHEET_LIMIT_NM, SHEET_LIMIT_NM);
                min_x = min_x.min(cx);
                min_y = min_y.min(cy);
                max_x = max_x.max(cx);
                max_y = max_y.max(cy);
            }
        }
    }
    let mut wire_segs = Vec::new();
    for (_, w) in doc.wires() {
        min_x = min_x.min(w.a.x).min(w.b.x);
        min_y = min_y.min(w.a.y).min(w.b.y);
        max_x = max_x.max(w.a.x).max(w.b.x);
        max_y = max_y.max(w.a.y).max(w.b.y);
        wire_segs.push(*w);
    }

    let pad_x = (width_logical * 0.08).clamp(4.0, 14.0);
    let pad_y = (height_logical * 0.08).clamp(4.0, 14.0);
    let avail_w = (width_logical - 2.0 * pad_x).max(1.0);
    let avail_h = (height_logical - 2.0 * pad_y).max(1.0);
    let w_nm = (i64::from(max_x) - i64::from(min_x)) as f64;
    let h_nm = (i64::from(max_y) - i64::from(min_y)) as f64;
    let scale = (avail_w / w_nm)
        .min(avail_h / h_nm)
        .min(BASE_SCALE * MAX_THUMBNAIL_ZOOM);

    let world_cx = (i64::from(min_x) + i64::from(max_x)) as f64 * 0.5;
    let world_cy = (i64::from(min_y) + i64::from(max_y)) as f64 * 0.5;
    let screen_cx = width_logical * 0.5;
    let screen_cy = height_logical * 0.5;
    let sf = f64::from(scale_factor);
    let img_w = (width_logical * sf).round() as u32;
    let img_h = (height_logical * sf).round() as u32;
    let round_dev = |v: f64| (v + 0.5).floor().max(0.0) as u32;
    let map_dev_x = |wx: i32| round_dev((screen_cx + (f64::from(wx) - world_cx) * scale) * sf);
    let map_dev_y = |wy: i32| round_dev((screen_cy + (f64::from(wy) - world_cy) * scale) * sf);

    let wire_w_dev = ((WIRE_WIDTH_NM * scale).min(2.0) * sf)
        .round_ties_even()
        .max(1.0) as u32;
    let half_w = wire_w_dev / 2;

    let mut parts = Vec::with_capacity(part_rects.len());
    for r in part_rects {
        let left = map_dev_x(r.min.x).min(img_w.saturating_sub(1));
        let top = map_dev_y(r.min.y).min(img_h.saturating_sub(1));
        let right = map_dev_x(r.max.x).max(left + 1).min(img_w);
        let bottom = map_dev_y(r.max.y).max(top + 1).min(img_h);
        parts.push(PixelBox {
            left,
            top,
            right,
            bottom,
        });
    }

    let mut wires = Vec::with_capacity(wire_segs.len());
    for w in wire_segs {
        let (x0, x1) = (w.a.x.min(w.b.x), w.a.x.max(w.b.x));
        let (y0, y1) = (w.a.y.min(w.b.y), w.a.y.max(w.b.y));
        let left = map_dev_x(x0).saturating_sub(half_w + 1);
        let top = map_dev_y(y0).saturating_sub(half_w + 1);
        let right = (map_dev_x(x1) + half_w + 1).min(img_w);
        let bottom = (map_dev_y(y1) + half_w + 1).min(img_h);
        wires.push(PixelBox {
            left,
            top,
            right,
            bottom,
        });
    }

    let mut ink_bbox = parts[0];
    for p in parts.iter().chain(wires.iter()) {
        ink_bbox = ink_bbox.union(*p);
    }

    let mut empty_regions = Vec::new();
    // Outer margin strips strictly inside the 8 px rounded thumbnail corners (`UK8`) and outside
    // the projected fixture bounding box (with 2 px guard).
    let corner_inset = (9.0 * sf).ceil() as u32;
    if ink_bbox.top > 3 && img_w > 2 * corner_inset {
        empty_regions.push(PixelBox {
            left: corner_inset,
            top: 0,
            right: img_w - corner_inset,
            bottom: ink_bbox.top - 2,
        });
    }
    if ink_bbox.bottom + 3 < img_h && img_w > 2 * corner_inset {
        empty_regions.push(PixelBox {
            left: corner_inset,
            top: ink_bbox.bottom + 2,
            right: img_w - corner_inset,
            bottom: img_h,
        });
    }
    if ink_bbox.left > 3 && img_h > 2 * corner_inset {
        empty_regions.push(PixelBox {
            left: 0,
            top: corner_inset,
            right: ink_bbox.left - 2,
            bottom: img_h - corner_inset,
        });
    }
    if ink_bbox.right + 3 < img_w && img_h > 2 * corner_inset {
        empty_regions.push(PixelBox {
            left: ink_bbox.right + 2,
            top: corner_inset,
            right: img_w,
            bottom: img_h - corner_inset,
        });
    }
    // Interior empty region between the y=0 and y=6*GRID_NM rows.
    let inner_left = map_dev_x(2 * GRID_NM) + 2;
    let inner_right = map_dev_x(6 * GRID_NM).saturating_sub(2);
    let inner_top = map_dev_y(25 * GRID_NM / 10) + 2;
    let inner_bottom = map_dev_y(35 * GRID_NM / 10).saturating_sub(2);
    if inner_left < inner_right && inner_top < inner_bottom {
        empty_regions.push(PixelBox {
            left: inner_left,
            top: inner_top,
            right: inner_right,
            bottom: inner_bottom,
        });
    }

    ExpectedLayout {
        parts,
        wires,
        ink_bbox,
        empty_regions,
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

fn pixel_matches(channels: [u8; 4], target: omnia_theme::Rgba) -> bool {
    let tr = to_u8(target.r);
    let tg = to_u8(target.g);
    let tb = to_u8(target.b);
    channels[0].abs_diff(tr) <= RGB_CHANNEL_TOLERANCE
        && channels[1].abs_diff(tg) <= RGB_CHANNEL_TOLERANCE
        && channels[2].abs_diff(tb) <= RGB_CHANNEL_TOLERANCE
}

fn count_matching_pixels(image: &RgbaImage, target: omnia_theme::Rgba) -> usize {
    image
        .pixels()
        .filter(|p| pixel_matches(p.0, target))
        .count()
}

fn count_matching_in_box(image: &RgbaImage, region: PixelBox, target: omnia_theme::Rgba) -> usize {
    let mut count = 0usize;
    let right = region.right.min(image.width());
    let bottom = region.bottom.min(image.height());
    for y in region.top..bottom {
        for x in region.left..right {
            if pixel_matches(image.get_pixel(x, y).0, target) {
                count += 1;
            }
        }
    }
    count
}

fn in_rounded_corner_cutout(x: u32, y: u32, w: u32, h: u32, corner_inset: u32) -> bool {
    corner_inset > 0
        && (x < corner_inset || x >= w.saturating_sub(corner_inset))
        && (y < corner_inset || y >= h.saturating_sub(corner_inset))
}

fn measure_ink_bbox(
    image: &RgbaImage,
    ink: omnia_theme::Rgba,
    corner_inset: u32,
) -> Option<PixelBox> {
    let w = image.width();
    let h = image.height();
    let mut left = u32::MAX;
    let mut top = u32::MAX;
    let mut right = 0u32;
    let mut bottom = 0u32;
    let mut found = false;
    for y in 0..h {
        for x in 0..w {
            if in_rounded_corner_cutout(x, y, w, h, corner_inset) {
                continue;
            }
            if pixel_matches(image.get_pixel(x, y).0, ink) {
                found = true;
                left = left.min(x);
                top = top.min(y);
                right = right.max(x + 1);
                bottom = bottom.max(y + 1);
            }
        }
    }
    found.then_some(PixelBox {
        left,
        top,
        right,
        bottom,
    })
}

/// Finds the exact device-pixel bounding box of card 0's `stage/paper` thumbnail inside the
/// `HomeScreen` render (searching inside `main_panel`'s first card column).
fn locate_card_0_thumbnail(
    home_img: &RgbaImage,
    scale_factor: f32,
    paper: omnia_theme::Rgba,
) -> Option<PixelBox> {
    // UK8 Option B (0.1 visual pass): card 0 sits in the inset main sheet at x = 288 + 32,
    // below the header and the `Recent | Examples` row; card 1 starts right of x = 700 and the
    // second row below y = 520.
    let sx0 = (300.0 * scale_factor).round() as u32;
    let sx1 = (700.0 * scale_factor).round() as u32;
    let sy0 = (150.0 * scale_factor).round() as u32;
    let sy1 = (500.0 * scale_factor).round() as u32;
    let mut left = u32::MAX;
    let mut top = u32::MAX;
    let mut right = 0u32;
    let mut bottom = 0u32;
    let mut found = false;
    for y in sy0..sy1.min(home_img.height()) {
        for x in sx0..sx1.min(home_img.width()) {
            if pixel_matches(home_img.get_pixel(x, y).0, paper) {
                found = true;
                left = left.min(x);
                top = top.min(y);
                right = right.max(x + 1);
                bottom = bottom.max(y + 1);
            }
        }
    }
    found.then_some(PixelBox {
        left,
        top,
        right,
        bottom,
    })
}

fn assert_layout_matches_image(
    label: &str,
    image: &RgbaImage,
    expected: &ExpectedLayout,
    paper: omnia_theme::Rgba,
    ink: omnia_theme::Rgba,
    corner_inset: u32,
) -> Result<(), String> {
    for (idx, part_box) in expected.parts.iter().enumerate() {
        let ink_hits = count_matching_in_box(image, *part_box, ink);
        if ink_hits == 0 {
            return Err(format!(
                "{label}: expected part box {idx} ({part_box:?}) had 0 stage/ink pixels"
            ));
        }
    }
    for (idx, wire_box) in expected.wires.iter().enumerate() {
        let ink_hits = count_matching_in_box(image, *wire_box, ink);
        if ink_hits == 0 {
            return Err(format!(
                "{label}: expected wire run {idx} ({wire_box:?}) had 0 stage/ink pixels"
            ));
        }
    }
    for (idx, empty) in expected.empty_regions.iter().enumerate() {
        let ink_hits = count_matching_in_box(image, *empty, ink);
        let paper_hits = count_matching_in_box(image, *empty, paper);
        if ink_hits != 0 || paper_hits == 0 {
            return Err(format!(
                "{label}: empty background region {idx} ({empty:?}) expected 0 ink & >0 paper, got ink={ink_hits}, paper={paper_hits}"
            ));
        }
    }
    let actual_bbox = measure_ink_bbox(image, ink, corner_inset)
        .ok_or_else(|| format!("{label}: no stage/ink pixels"))?;
    let tol = 2u32;
    if actual_bbox.left.abs_diff(expected.ink_bbox.left) > tol
        || actual_bbox.top.abs_diff(expected.ink_bbox.top) > tol
        || actual_bbox.right.abs_diff(expected.ink_bbox.right) > tol
        || actual_bbox.bottom.abs_diff(expected.ink_bbox.bottom) > tol
    {
        return Err(format!(
            "{label}: measured ink bbox {actual_bbox:?} drifted > {tol} px from expected {:?}",
            expected.ink_bbox
        ));
    }
    Ok(())
}

fn verify_all(cx: &mut App, win: WindowHandle<Frame>, doc: &Doc) -> Result<usize, String> {
    let mut checks = 0usize;
    let thumb_content = size(px(THUMB_WIDTH), px(HOME_THUMB_HEIGHT));

    for (theme_index, (theme_name, choice)) in THEMES.iter().enumerate() {
        let theme = choice.resolve();
        let mut prev_ink_pixels = 0usize;
        for scale_factor in GOLDEN_SCALES {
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
            let thumb_box = locate_card_0_thumbnail(&home_a, scale_factor, theme.stage_paper)
                .ok_or_else(|| {
                    format!("could not locate card 0 thumbnail at {theme_name}@{tag}")
                })?;
            let tw = thumb_box.right - thumb_box.left;
            let th = thumb_box.bottom - thumb_box.top;
            let card_thumb_with = crop_region(&home_a, thumb_box.left, thumb_box.top, tw, th);
            let card_thumb_without =
                crop_region(&home_fallback, thumb_box.left, thumb_box.top, tw, th);
            let diff_cmp = compare(&card_thumb_with, &card_thumb_without)?;
            if diff_cmp.passes() {
                return Err(format!(
                    "home preview thumbnail {theme_name}@{tag} unexpectedly matched fallback thumbnail ({}/{} differing)",
                    diff_cmp.differing, diff_cmp.pixels
                ));
            }
            let expected_card_layout = project_fixture(
                doc,
                f64::from(tw) / f64::from(scale_factor),
                f64::from(th) / f64::from(scale_factor),
                scale_factor,
            );
            let corner_inset = (9.0 * scale_factor).ceil() as u32;
            assert_layout_matches_image(
                &format!("home-card-thumb-{theme_name}@{tag}"),
                &card_thumb_with,
                &expected_card_layout,
                theme.stage_paper,
                theme.stage_ink,
                corner_inset,
            )?;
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
            let expected_thumb_layout = project_fixture(
                doc,
                f64::from(THUMB_WIDTH),
                f64::from(HOME_THUMB_HEIGHT),
                scale_factor,
            );
            assert_layout_matches_image(
                &format!("thumb-only-{theme_name}@{tag}"),
                &thumb_a,
                &expected_thumb_layout,
                theme.stage_paper,
                theme.stage_ink,
                0,
            )?;
            let paper_pixels = count_matching_pixels(&thumb_a, theme.stage_paper);
            let ink_pixels = count_matching_pixels(&thumb_a, theme.stage_ink);
            if ink_pixels < prev_ink_pixels {
                return Err(format!(
                    "thumb preview {theme_name}@{tag} ink pixels {ink_pixels} shrunk below {prev_ink_pixels}"
                ));
            }
            prev_ink_pixels = ink_pixels;
            println!(
                "  {theme_name}@{tag}: thumb_diff={}/{}, thumb_paper={paper_pixels}, thumb_ink={ink_pixels}",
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

    let max_scale = GOLDEN_SCALES.into_iter().fold(1.0_f32, f32::max);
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
            let result = cx.update(|cx| verify_all(cx, win, &doc));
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
