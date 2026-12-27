//! `U4.4` (`UB8`, `UTC-scale`, `UD12`, `UD21`, `UINV2`): scale-factor verification for the
//! application shell across `1.0`, `1.25`, and `1.5`, and across live scale-factor changes
//! (`1.25 -> 1.5`, `1.5 -> 1.25`, `1.0 -> 1.5`).
//!
//! Part 1 runs headlessly on GPUI's `TestAppContext` / `VisualTestContext` on every platform
//! (including `OMNIA_HEADLESS_CI=1`), checking:
//! - Every shell chrome view (`TitleBar`, `MenuBar`, `Toolbar`, `Dock`s, `Splitter`s,
//!   `InstrumentStrip`, `InstrumentLayer`, `TabStrip`, `StatusBar`, `Readouts`, `ToastLayer`)
//!   and screen (`Workspace` at `1440x900` and `960x600`, `HomeScreen` with `HomePreviewElement`
//!   and search `TextField`, `FirstBootScreen`, `PreferencesDialog` inside `ModalLayer`) at
//!   `1.0`, `1.25`, and `1.5`.
//! - Device-pixel alignment of every rendered `Quad`, hairline `Splitter` (constant
//!   `stroke_device_px(1.0, sf)` width across shifting drag positions), and `TextField` caret.
//! - Live scale-factor transitions without manual `cx.notify()`: every cached view repaints,
//!   `UINV2` chrome hover/menu isolation continues to hold afterwards, and the full
//!   `window.rendered_scene()` plus every chrome `debug_bounds` match a fresh window started
//!   at the target scale factor identically.
//!
//! Part 2 runs on real hidden OS windows via `Window::render_to_image` + `window.rendered_scene()`
//! (skipping under `OMNIA_HEADLESS_CI` and on Linux/FreeBSD where `render_to_image` is
//! unimplemented, `T0.8`/`UD21`), proving exact pixel-for-pixel and scene-for-scene `UTC-scale`
//! equality (`1.25 -> 1.5` vs a true fresh `1.5` window, plus `1.5 -> 1.25`) across `Workspace`
//! (Graphite & Gray, with open docks/splitters, floating instrument frame, open menu popover,
//! toast, and readouts), `HomeScreen`, and `FirstBootScreen`.

use gpui::{
    AppContext as _, Background, Bounds, ContentMask, Context, Corners, DevicePixels, Edges,
    Entity, IntoElement, Modifiers, MouseButton, ParentElement as _, Pixels, Render, ScaledPixels,
    Scene, Size, Styled as _, TestAppContext, TransformationMatrix, VisualTestContext, Window, div,
    point, px,
};
use omnia_app::{
    Shell, Workspace,
    actions::{
        InstrumentKind, NewDocument, ToggleResults, ToggleSpreadsheet, ToggleToolbox, TopMenu,
    },
    chrome::{
        tab_strip::{chevron_selector, tab_selector, toggle_selector},
        title_bar::{DEFAULT_WINDOW_SIZE, MIN_WINDOW_SIZE, WindowControl},
        toolbar::{ToolbarOverflow, ToolbarPicker},
    },
    home::preview::PreviewSummary,
    instruments::strip::item_selector,
    keymap,
    panels::Panel,
    persist::{Prefs, RecentEntry, RecentFiles},
    sim::{SelfTestOverride, SelfTestStatus},
    theme::{self, ActiveTheme, ThemeChoice},
    toast::ToastKind,
};
use omnia_canvas::snap_px::stroke_device_px;
use omnia_doc::{Command, Doc, GRID_NM, Orient, Part, PlaceDef, Pt, Wire};
use omnia_symbols::SymbolLibrary;
use std::{
    path::PathBuf,
    time::{Duration, UNIX_EPOCH},
};

const SCALES: [f32; 3] = [1.0, 1.25, 1.5];

// ---- Scene snapshot & comparison ------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
struct QuadSnapshot {
    order: u32,
    border_style: String,
    bounds: Bounds<ScaledPixels>,
    content_mask: ContentMask<ScaledPixels>,
    background: Background,
    border_color: gpui::Hsla,
    corner_radii: Corners<ScaledPixels>,
    border_widths: Edges<ScaledPixels>,
}

#[derive(Clone, Debug, PartialEq)]
struct ShadowSnapshot {
    order: u32,
    blur_radius: ScaledPixels,
    bounds: Bounds<ScaledPixels>,
    corner_radii: Corners<ScaledPixels>,
    content_mask: ContentMask<ScaledPixels>,
    color: gpui::Hsla,
    shape_bounds: Bounds<ScaledPixels>,
    shape_corner_radii: Corners<ScaledPixels>,
}

#[derive(Clone, Debug, PartialEq)]
struct UnderlineSnapshot {
    order: u32,
    bounds: Bounds<ScaledPixels>,
    content_mask: ContentMask<ScaledPixels>,
    color: gpui::Hsla,
    thickness: ScaledPixels,
}

#[derive(Clone, Debug, PartialEq)]
struct MonoSnapshot {
    order: u32,
    bounds: Bounds<ScaledPixels>,
    content_mask: ContentMask<ScaledPixels>,
    color: gpui::Hsla,
    transformation: TransformationMatrix,
    tile_size: Size<DevicePixels>,
}

#[derive(Clone, Debug, PartialEq)]
struct SubpixelSnapshot {
    order: u32,
    bounds: Bounds<ScaledPixels>,
    content_mask: ContentMask<ScaledPixels>,
    color: gpui::Hsla,
    transformation: TransformationMatrix,
    tile_size: Size<DevicePixels>,
}

#[derive(Clone, Debug, PartialEq)]
struct PolychromeSnapshot {
    order: u32,
    bounds: Bounds<ScaledPixels>,
    content_mask: ContentMask<ScaledPixels>,
    corner_radii: Corners<ScaledPixels>,
    opacity: f32,
    tile_size: Size<DevicePixels>,
}

/// Every primitive field in a GPUI `Scene` except allocator-chosen `AtlasTile` coordinates.
#[derive(Clone, Debug, PartialEq)]
struct SceneSnapshot {
    shadows: Vec<ShadowSnapshot>,
    paths: Vec<usize>,
    underlines: Vec<UnderlineSnapshot>,
    surfaces: usize,
    quads: Vec<QuadSnapshot>,
    monochrome_sprites: Vec<MonoSnapshot>,
    subpixel_sprites: Vec<SubpixelSnapshot>,
    polychrome_sprites: Vec<PolychromeSnapshot>,
}

fn bounds_key(b: Bounds<ScaledPixels>) -> (u32, u32, u32, u32) {
    (
        b.origin.x.0.to_bits(),
        b.origin.y.0.to_bits(),
        b.size.width.0.to_bits(),
        b.size.height.0.to_bits(),
    )
}

fn color_key(c: gpui::Hsla) -> (u32, u32, u32, u32) {
    (c.h.to_bits(), c.s.to_bits(), c.l.to_bits(), c.a.to_bits())
}

fn transform_key(t: TransformationMatrix) -> [u32; 6] {
    [
        t.rotation_scale[0][0].to_bits(),
        t.rotation_scale[0][1].to_bits(),
        t.rotation_scale[1][0].to_bits(),
        t.rotation_scale[1][1].to_bits(),
        t.translation[0].to_bits(),
        t.translation[1].to_bits(),
    ]
}

fn snapshot_scene(scene: &Scene) -> SceneSnapshot {
    let mut monochrome_sprites: Vec<_> = scene
        .monochrome_sprites
        .iter()
        .map(|s| MonoSnapshot {
            order: s.order,
            bounds: s.bounds,
            content_mask: s.content_mask,
            color: s.color,
            transformation: s.transformation,
            tile_size: s.tile.bounds.size,
        })
        .collect();
    let mut subpixel_sprites: Vec<_> = scene
        .subpixel_sprites
        .iter()
        .map(|s| SubpixelSnapshot {
            order: s.order,
            bounds: s.bounds,
            content_mask: s.content_mask,
            color: s.color,
            transformation: s.transformation,
            tile_size: s.tile.bounds.size,
        })
        .collect();
    let mut polychrome_sprites: Vec<_> = scene
        .polychrome_sprites
        .iter()
        .map(|s| PolychromeSnapshot {
            order: s.order,
            bounds: s.bounds,
            content_mask: s.content_mask,
            corner_radii: s.corner_radii,
            opacity: s.opacity,
            tile_size: s.tile.bounds.size,
        })
        .collect();

    monochrome_sprites.sort_by_key(|s| {
        (
            s.order,
            bounds_key(s.bounds),
            s.tile_size.width.0,
            s.tile_size.height.0,
            color_key(s.color),
            transform_key(s.transformation),
        )
    });
    subpixel_sprites.sort_by_key(|s| {
        (
            s.order,
            bounds_key(s.bounds),
            s.tile_size.width.0,
            s.tile_size.height.0,
            color_key(s.color),
            transform_key(s.transformation),
        )
    });
    polychrome_sprites.sort_by_key(|s| {
        (
            s.order,
            bounds_key(s.bounds),
            s.tile_size.width.0,
            s.tile_size.height.0,
            s.opacity.to_bits(),
        )
    });

    SceneSnapshot {
        shadows: scene
            .shadows
            .iter()
            .map(|s| ShadowSnapshot {
                order: s.order,
                blur_radius: s.blur_radius,
                bounds: s.bounds,
                corner_radii: s.corner_radii,
                content_mask: s.content_mask,
                color: s.color,
                shape_bounds: s.shape_bounds,
                shape_corner_radii: s.shape_corner_radii,
            })
            .collect(),
        paths: scene.paths.iter().map(|p| p.tile_count()).collect(),
        underlines: scene
            .underlines
            .iter()
            .map(|u| UnderlineSnapshot {
                order: u.order,
                bounds: u.bounds,
                content_mask: u.content_mask,
                color: u.color,
                thickness: u.thickness,
            })
            .collect(),
        surfaces: scene.surfaces.len(),
        quads: scene
            .quads
            .iter()
            .map(|q| QuadSnapshot {
                order: q.order,
                border_style: format!("{:?}", q.border_style),
                bounds: q.bounds,
                content_mask: q.content_mask,
                background: q.background,
                border_color: q.border_color,
                corner_radii: q.corner_radii,
                border_widths: q.border_widths,
            })
            .collect(),
        monochrome_sprites,
        subpixel_sprites,
        polychrome_sprites,
    }
}

fn first_diff_msg<T: PartialEq + std::fmt::Debug>(kind: &str, a: &[T], b: &[T]) -> Option<String> {
    if a.len() != b.len() {
        return Some(format!("{kind} len {} vs {}", a.len(), b.len()));
    }
    for (idx, (lhs, rhs)) in a.iter().zip(b.iter()).enumerate() {
        if lhs != rhs {
            return Some(format!(
                "{kind}[{idx}]:\n  left:  {lhs:?}\n  right: {rhs:?}"
            ));
        }
    }
    None
}

fn assert_scenes_identical(
    a: &SceneSnapshot,
    b: &SceneSnapshot,
    label: &str,
) -> Result<(), String> {
    if a.surfaces != b.surfaces {
        return Err(format!(
            "{label}: surfaces len {} vs {}",
            a.surfaces, b.surfaces
        ));
    }
    if let Some(diff) = first_diff_msg("quads", &a.quads, &b.quads)
        .or_else(|| first_diff_msg("shadows", &a.shadows, &b.shadows))
        .or_else(|| first_diff_msg("paths", &a.paths, &b.paths))
        .or_else(|| first_diff_msg("underlines", &a.underlines, &b.underlines))
        .or_else(|| {
            first_diff_msg(
                "monochrome_sprites",
                &a.monochrome_sprites,
                &b.monochrome_sprites,
            )
        })
        .or_else(|| first_diff_msg("subpixel_sprites", &a.subpixel_sprites, &b.subpixel_sprites))
        .or_else(|| {
            first_diff_msg(
                "polychrome_sprites",
                &a.polychrome_sprites,
                &b.polychrome_sprites,
            )
        })
    {
        return Err(format!("{label}: {diff}"));
    }
    Ok(())
}

/// Every painted `Quad` in the rendered scene must lie on whole device pixels with integer
/// border widths (`D4`, `G3`, `UB8`).
fn assert_quads_device_aligned(scene: &Scene, context: &str) {
    assert!(!scene.quads.is_empty(), "{context}: scene has no quads");
    for (idx, q) in scene.quads.iter().enumerate() {
        for (field, v) in [
            ("origin.x", q.bounds.origin.x.0),
            ("origin.y", q.bounds.origin.y.0),
            ("size.width", q.bounds.size.width.0),
            ("size.height", q.bounds.size.height.0),
            ("border.top", q.border_widths.top.0),
            ("border.right", q.border_widths.right.0),
            ("border.bottom", q.border_widths.bottom.0),
            ("border.left", q.border_widths.left.0),
        ] {
            assert!(
                v.is_finite() && (v - v.round()).abs() <= 1e-4,
                "{context}: quad[{idx}] {field}={v} is not on an integer device pixel ({:?})",
                q.bounds
            );
        }
    }
}

/// Deterministic static body for floating instrument frames so `UTC-scale` comparisons do not
/// depend on wall-clock animation phase of `InstrumentStub` (`U5.5`).
struct StaticInstrumentBody;

impl Render for StaticInstrumentBody {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = theme::theme(cx);
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::color(active.instrument_screen))
            .font_family("Source Code Pro")
            .text_size(px(12.0))
            .text_color(theme::color(active.accent_mint))
            .child("CH1 1.00 V/div")
    }
}

/// Builds a small deterministic schematic for Home preview thumbnails (`U4.6`).
fn sample_preview_doc() -> Doc {
    let lib = SymbolLibrary::builtin();
    let res = lib.by_name("Resistor-IEEE-Standard").expect("resistor");
    let def = lib.get(res);
    let pins: Vec<Pt> = def.pins.iter().map(|p| p.at).collect();
    let g = GRID_NM;
    let mut doc = Doc::new();
    doc.apply(Command::PlacePart {
        part: Part {
            symbol: res,
            at: Pt { x: 0, y: 0 },
            orient: Orient::IDENTITY,
            designator: "R1".into(),
            value: "10k".into(),
        },
        local_pins: pins,
        local_bounds: def.bounds,
        def: PlaceDef::Unmodelled,
        params: omnia_doc::Params::new(),
    })
    .expect("place R1");
    doc.apply(Command::AddWires(vec![
        Wire {
            a: Pt { x: -4 * g, y: 0 },
            b: Pt { x: -2 * g, y: 0 },
        },
        Wire {
            a: Pt { x: 2 * g, y: 0 },
            b: Pt { x: 4 * g, y: 0 },
        },
    ]))
    .expect("add wires");
    doc
}

fn sample_recent_files() -> RecentFiles {
    let doc = sample_preview_doc();
    let preview = PreviewSummary::from_doc(&doc);
    let mut recent = RecentFiles::default();
    recent.record(RecentEntry {
        path: PathBuf::from("/tmp/omnia-scale-fixture/amp.omnia"),
        opened: UNIX_EPOCH + Duration::from_secs(1_760_000_000),
        center: (0, 0),
        zoom: 1.0,
        parts: 1,
        preview,
    });
    recent
}

// ---- Part 1: Headless tests (run everywhere, CI included) -----------------------------------

mod headless {
    use super::*;

    fn init_app(cx: &mut TestAppContext, choice: ThemeChoice) {
        cx.update(|cx| {
            cx.set_global(ActiveTheme::new(choice));
            cx.set_global(Prefs {
                theme: choice,
                ..Prefs::default()
            });
            cx.set_global(SelfTestOverride {
                ngspice: SelfTestStatus::Passed {
                    elapsed: Duration::from_millis(12),
                },
                risc: SelfTestStatus::Passed {
                    elapsed: Duration::from_millis(4),
                },
            });
            cx.set_global(sample_recent_files());
            let bindings = keymap::default_bindings();
            assert!(keymap::conflicts(&bindings).is_empty(), "UINV4");
            cx.bind_keys(bindings);
        });
    }

    /// Sets the test window's scale factor and logical size, then draws a frame.
    fn set_scale_and_size(cx: &mut VisualTestContext, sf: f32, win_size: Size<Pixels>) {
        cx.simulate_resize(win_size);
        cx.simulate_scale_factor_change(sf);
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(window.scale_factor(), sf, "scale factor applied");
            window.draw(cx).clear(cx);
        });
    }

    fn drawn(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
        let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
        cx.debug_bounds(selector)
    }

    fn bounds(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
        drawn(cx, selector).unwrap_or_else(|| panic!("{selector} is not drawn"))
    }

    fn visible(inner: Bounds<Pixels>, viewport: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
        let seen = inner.intersect(&viewport);
        (seen.size.width > px(0.01) && seen.size.height > px(0.01)).then_some(seen)
    }

    fn assert_device_aligned_bounds(area: Bounds<Pixels>, sf: f32, name: &str, context: &str) {
        let sf64 = f64::from(sf);
        for (edge, value) in [
            ("left", f64::from(area.left())),
            ("top", f64::from(area.top())),
            ("right", f64::from(area.right())),
            ("bottom", f64::from(area.bottom())),
        ] {
            let dev = value * sf64;
            assert!(
                (dev - dev.round()).abs() <= 1e-2,
                "{context}: {name} {edge}={value} is {dev} device px (not aligned at {sf}x)"
            );
        }
    }

    fn assert_disjoint_and_aligned(
        boxes: &[(String, Bounds<Pixels>)],
        win_size: Size<Pixels>,
        sf: f32,
        context: &str,
    ) {
        for (name, area) in boxes {
            assert!(
                area.size.width > px(0.0) && area.size.height > px(0.0),
                "{context}: {name} is empty: {area:?}"
            );
            assert!(
                area.left() >= px(-0.01)
                    && area.top() >= px(-0.01)
                    && area.right() <= win_size.width + px(0.02)
                    && area.bottom() <= win_size.height + px(0.02),
                "{context}: {name} leaves window {win_size:?}: {area:?}"
            );
            assert_device_aligned_bounds(*area, sf, name, context);
        }
        for (index, (name, area)) in boxes.iter().enumerate() {
            for (other_name, other) in &boxes[index + 1..] {
                assert!(
                    visible(*area, *other).is_none(),
                    "{context}: {name} {area:?} overlaps {other_name} {other:?}"
                );
            }
        }
    }

    fn collect_workspace_chrome_boxes(
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        win_size: Size<Pixels>,
        sf: f32,
        context: &str,
    ) -> Vec<(String, Bounds<Pixels>)> {
        let step = cx.update(|_, cx| workspace.read(cx).toolbar().unwrap().read(cx).overflow());
        let mut required: Vec<String> = [
            "title-logo",
            "menu-bar-labels",
            "window-title",
            "toolbar-group-file",
            "toolbar-group-edit",
            "toolbar-divider",
            "toolbar-analysis",
            "toolbar-run-controls",
            "toolbar-time-pill",
            "sheet-area",
            "instruments-strip",
            "tab-new",
            "status-message",
            "status-erc",
        ]
        .map(str::to_owned)
        .to_vec();
        required.push(
            if step < ToolbarOverflow::ZoomGroup {
                "toolbar-group-zoom"
            } else {
                "toolbar-zoom-overflow"
            }
            .to_owned(),
        );
        match step {
            ToolbarOverflow::None => {
                required.extend(["toolbar-place-strip", "toolbar-in-use"].map(str::to_owned));
            }
            ToolbarOverflow::PlaceStrip => {
                required.extend(["toolbar-place", "toolbar-in-use"].map(str::to_owned));
            }
            ToolbarOverflow::InUsePicker | ToolbarOverflow::ZoomGroup => {
                required.push("toolbar-place".to_owned());
            }
        }
        required.extend(Panel::ALL.map(|panel| toggle_selector(panel).to_owned()));

        let mut boxes: Vec<(String, Bounds<Pixels>)> = required
            .into_iter()
            .map(|sel| {
                let area = bounds(cx, &sel);
                (sel, area)
            })
            .collect();

        for sel in [
            "dock-toolbox",
            "dock-spreadsheet",
            "dock-results",
            "splitter-toolbox",
            "splitter-bottom",
            "status-hint",
            chevron_selector(false),
            chevron_selector(true),
        ]
        .into_iter()
        .chain(WindowControl::ALL.map(|c| c.selector()))
        {
            if let Some(area) = drawn(cx, sel) {
                boxes.push((sel.to_owned(), area));
            }
        }

        // Visible tabs inside tab-scroll must be disjoint and aligned.
        let scroller = bounds(cx, "tab-scroll");
        let tab_count = cx.update(|_, cx| workspace.read(cx).documents().len());
        let mut tab_boxes = Vec::new();
        for index in 0..tab_count {
            let sel = tab_selector(index);
            if let Some(area) = drawn(cx, &sel).and_then(|b| visible(b, scroller)) {
                tab_boxes.push((sel, area));
            }
        }
        assert!(!tab_boxes.is_empty(), "{context}: expected visible tabs");
        assert_disjoint_and_aligned(&tab_boxes, win_size, sf, &format!("{context} tabs"));

        // Visible strip buttons inside instruments-strip must be disjoint and aligned.
        let strip = bounds(cx, "instruments-strip");
        let strip_items: Vec<_> = InstrumentKind::ALL
            .into_iter()
            .filter_map(|kind| {
                let sel = item_selector(kind);
                drawn(cx, &sel)
                    .and_then(|b| visible(b, strip))
                    .map(|seen| (sel, seen))
            })
            .collect();
        assert!(
            !strip_items.is_empty(),
            "{context}: expected visible strip items"
        );
        assert_disjoint_and_aligned(&strip_items, win_size, sf, &format!("{context} strip"));

        assert_disjoint_and_aligned(&boxes, win_size, sf, context);
        boxes
    }

    #[derive(Clone, Copy, Debug)]
    struct ChromeRenderCounts {
        title_bar: u64,
        menu_bar: u64,
        toolbar: u64,
        strip: u64,
        instrument_layer: u64,
        tab_strip: u64,
        status_bar: u64,
        readouts: u64,
        toolbox: u64,
        spreadsheet: u64,
        results: u64,
        sheet: u64,
    }

    fn render_counts(
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> ChromeRenderCounts {
        cx.update(|_, cx| {
            let ws = workspace.read(cx);
            let sheet = ws
                .canvas()
                .and_then(|c| c.read(cx).overlay())
                .map(|o| o.read(cx).sheet_paint_count(cx))
                .unwrap_or(0);
            ChromeRenderCounts {
                title_bar: ws.title_bar().unwrap().read(cx).render_count(),
                menu_bar: ws.menu_bar().unwrap().read(cx).render_count(),
                toolbar: ws.toolbar().unwrap().read(cx).render_count(),
                strip: ws.instrument_strip().unwrap().read(cx).render_count(),
                instrument_layer: ws.instrument_layer().unwrap().read(cx).render_count(),
                tab_strip: ws.tab_strip().unwrap().read(cx).render_count(),
                status_bar: ws.status_bar().unwrap().read(cx).render_count(),
                readouts: ws.readouts().unwrap().read(cx).render_count(),
                toolbox: ws.panel(Panel::Toolbox).unwrap().read(cx).render_count(),
                spreadsheet: ws
                    .panel(Panel::Spreadsheet)
                    .unwrap()
                    .read(cx)
                    .render_count(),
                results: ws.panel(Panel::Results).unwrap().read(cx).render_count(),
                sheet,
            }
        })
    }

    /// Populates a rich workspace state (two tabs, all three docks open, a static floating
    /// instrument frame, a status hint, and a toast) identically in any `Shell`.
    fn populate_rich_workspace(
        shell: &Entity<Shell>,
        cx: &mut VisualTestContext,
        open_file_menu: bool,
    ) {
        let workspace = cx.update(|_, cx| shell.read(cx).workspace().unwrap().clone());
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.new_document(window, cx).expect("second tab");
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.dispatch_action(Box::new(ToggleToolbox), cx);
            window.dispatch_action(Box::new(ToggleSpreadsheet), cx);
            window.dispatch_action(Box::new(ToggleResults), cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let static_body = cx.new(|_| StaticInstrumentBody).into();
            let (layer, status_bar, menu_bar, toast_layer) = {
                let ws = workspace.read(cx);
                (
                    ws.instrument_layer().unwrap().clone(),
                    ws.status_bar().unwrap().clone(),
                    ws.menu_bar().unwrap().clone(),
                    ws.toast_layer().unwrap().clone(),
                )
            };
            toast_layer.update(cx, |toasts, cx| {
                toasts.push(
                    ToastKind::Info,
                    "Scale test notice",
                    Some("Checking 1.0 / 1.25 / 1.5".into()),
                    cx,
                );
            });
            status_bar.update(cx, |bar, cx| {
                bar.set_hint(Some("Select: click or drag"), cx);
            });
            layer.update(cx, |layer, cx| {
                layer.open(InstrumentKind::Multimeter, window, cx);
                layer.set_content(InstrumentKind::Multimeter, static_body, cx);
            });
            if open_file_menu {
                menu_bar.update(cx, |bar, cx| {
                    bar.open_by_keyboard(TopMenu::File, window, cx);
                });
            }
        });
        cx.run_until_parked();
    }

    /// Locates the painted hairline quad inside a splitter's bounds and asserts its device
    /// thickness equals `stroke_device_px(1.0, sf)`.
    fn assert_splitter_hairline(
        scene: &Scene,
        splitter_bounds: Bounds<Pixels>,
        sf: f32,
        vertical: bool,
        context: &str,
    ) {
        let expected_dev = stroke_device_px(1.0, sf) as f32;
        let left_dev = (f32::from(splitter_bounds.left()) * sf).floor() - 1.0;
        let right_dev = (f32::from(splitter_bounds.right()) * sf).ceil() + 1.0;
        let top_dev = (f32::from(splitter_bounds.top()) * sf).floor() - 1.0;
        let bottom_dev = (f32::from(splitter_bounds.bottom()) * sf).ceil() + 1.0;

        let matching: Vec<_> = scene
            .quads
            .iter()
            .filter(|q| {
                let b = q.bounds;
                b.origin.x.0 >= left_dev
                    && b.origin.x.0 + b.size.width.0 <= right_dev
                    && b.origin.y.0 >= top_dev
                    && b.origin.y.0 + b.size.height.0 <= bottom_dev
                    && if vertical {
                        b.size.height.0 >= 50.0 && b.size.width.0 <= 4.0
                    } else {
                        b.size.width.0 >= 50.0 && b.size.height.0 <= 4.0
                    }
            })
            .collect();
        assert_eq!(
            matching.len(),
            1,
            "{context}: expected 1 hairline quad inside splitter {splitter_bounds:?} at {sf}x, found {}",
            matching.len()
        );
        let q = matching[0];
        let thickness = if vertical {
            q.bounds.size.width.0
        } else {
            q.bounds.size.height.0
        };
        assert_eq!(
            thickness, expected_dev,
            "{context}: splitter hairline thickness was {thickness} dev px, expected {expected_dev} at {sf}x (quad {:?})",
            q.bounds
        );
    }

    /// Verifies every shell chrome view at 1.0, 1.25, and 1.5, device-pixel alignment, splitter
    /// drag width stability, cached-view repaint on live scale change, and post-transition `UINV2`.
    pub fn check_workspace_chrome_at_all_scales_and_live_change() {
        let mut app = TestAppContext::single();
        init_app(&mut app, ThemeChoice::Graphite);

        let (shell, cx) = app.add_window_view(|window, cx| {
            let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
            Shell::new(workspace, window, cx)
        });
        cx.update(|window, _| window.activate_window());
        set_scale_and_size(cx, 1.0, DEFAULT_WINDOW_SIZE);
        populate_rich_workspace(&shell, cx, false);
        let workspace = cx.update(|_, cx| shell.read(cx).workspace().unwrap().clone());

        for sf in SCALES {
            set_scale_and_size(cx, sf, DEFAULT_WINDOW_SIZE);
            let ctx = format!("workspace 1440x900@{sf}");
            collect_workspace_chrome_boxes(&workspace, cx, DEFAULT_WINDOW_SIZE, sf, &ctx);

            let v_splitter = bounds(cx, "splitter-toolbox");
            let h_splitter = bounds(cx, "splitter-bottom");
            cx.update(|window, _| {
                let scene = window.rendered_scene();
                assert_quads_device_aligned(scene, &ctx);
                assert_splitter_hairline(scene, v_splitter, sf, true, &format!("{ctx} vertical"));
                assert_splitter_hairline(
                    scene,
                    h_splitter,
                    sf,
                    false,
                    &format!("{ctx} horizontal"),
                );
            });
        }

        // Drag the vertical splitter across fractional-device-pixel positions at 1.25 and 1.5:
        // its hairline must stay at the exact `stroke_device_px(1.0, sf)` thickness every step.
        for sf in [1.25_f32, 1.5] {
            set_scale_and_size(cx, sf, DEFAULT_WINDOW_SIZE);
            let start = bounds(cx, "splitter-toolbox").center();
            cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
            for step in 1..=5 {
                let pos = point(start.x + px(step as f32), start.y);
                cx.simulate_mouse_move(pos, Some(MouseButton::Left), Modifiers::none());
                cx.run_until_parked();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let v_splitter = bounds(cx, "splitter-toolbox");
                cx.update(|window, _| {
                    let scene = window.rendered_scene();
                    assert_quads_device_aligned(scene, &format!("drag step {step}@{sf}"));
                    assert_splitter_hairline(
                        scene,
                        v_splitter,
                        sf,
                        true,
                        &format!("drag step {step}@{sf}"),
                    );
                });
            }
            cx.simulate_mouse_up(
                point(start.x + px(5.0), start.y),
                MouseButton::Left,
                Modifiers::none(),
            );
            cx.run_until_parked();
        }

        // Live transition 1.25 -> 1.5 without manual `cx.notify()`: every cached view repaints.
        set_scale_and_size(cx, 1.25, DEFAULT_WINDOW_SIZE);
        let before = render_counts(&workspace, cx);
        cx.simulate_scale_factor_change(1.5);
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(window.scale_factor(), 1.5);
            window.draw(cx).clear(cx);
        });
        let after = render_counts(&workspace, cx);
        assert!(after.title_bar > before.title_bar, "TitleBar must repaint");
        assert!(after.menu_bar > before.menu_bar, "MenuBar must repaint");
        assert!(after.toolbar > before.toolbar, "Toolbar must repaint");
        assert!(after.strip > before.strip, "InstrumentStrip must repaint");
        assert!(
            after.instrument_layer > before.instrument_layer,
            "InstrumentLayer must repaint"
        );
        assert!(after.tab_strip > before.tab_strip, "TabStrip must repaint");
        assert!(
            after.status_bar > before.status_bar,
            "StatusBar must repaint"
        );
        assert!(after.readouts > before.readouts, "Readouts must repaint");
        assert!(after.toolbox > before.toolbox, "Toolbox must repaint");
        assert!(
            after.spreadsheet > before.spreadsheet,
            "Spreadsheet must repaint"
        );
        assert!(after.results > before.results, "Results must repaint");
        assert!(after.sheet > before.sheet, "SheetView must repaint");

        // Post-transition UINV2: hovering chrome at 1.5 leaves SheetView paints unchanged.
        // Establish mouse modality first (UQ15).
        let logo = bounds(cx, "title-logo").center();
        cx.simulate_mouse_move(logo, None, Modifiers::none());
        cx.run_until_parked();
        let sheet_before_hover = render_counts(&workspace, cx).sheet;
        for sel in [
            "toolbar-analysis",
            "tab-new",
            "status-erc",
            "toolbar-divider",
        ] {
            let pt = bounds(cx, sel).center();
            cx.simulate_mouse_move(pt, None, Modifiers::none());
            cx.run_until_parked();
        }
        assert_eq!(
            render_counts(&workspace, cx).sheet,
            sheet_before_hover,
            "UINV2: chrome hover after 1.25->1.5 transition must not repaint SheetView"
        );

        println!("test headless_workspace_chrome_at_all_scales_and_live_change ... ok");
    }

    /// Runs a migrated shell (`from_sf -> to_sf`) and a true fresh shell (started at `to_sf`)
    /// through the same setup and asserts identical `debug_bounds` and `SceneSnapshot`.
    fn verify_headless_migration_matches_fresh(
        win_size: Size<Pixels>,
        from_sf: f32,
        to_sf: f32,
        theme_choice: ThemeChoice,
        open_file_menu: bool,
        extra_tabs: usize,
        label: &str,
    ) {
        // 1. Migrated shell: start and warm at `from_sf`, then switch live to `to_sf`.
        let (migrated_scene, migrated_boxes) = {
            let mut app = TestAppContext::single();
            init_app(&mut app, theme_choice);
            let (shell, cx) = app.add_window_view(|window, cx| {
                let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
                Shell::new(workspace, window, cx)
            });
            cx.update(|window, _| window.activate_window());
            set_scale_and_size(cx, from_sf, win_size);
            populate_rich_workspace(&shell, cx, open_file_menu);
            if extra_tabs > 0 {
                cx.update(|window, cx| {
                    for _ in 0..extra_tabs {
                        window.dispatch_action(Box::new(NewDocument), cx);
                    }
                });
                cx.run_until_parked();
            }
            // Draw warm frame at `from_sf`.
            cx.update(|window, cx| {
                assert_eq!(window.scale_factor(), from_sf);
                window.draw(cx).clear(cx);
            });

            // Live scale change `from_sf -> to_sf` with no manual `cx.notify()`.
            cx.simulate_scale_factor_change(to_sf);
            cx.run_until_parked();
            let scene = cx.update(|window, cx| {
                assert_eq!(window.scale_factor(), to_sf);
                window.draw(cx).clear(cx);
                let scene = window.rendered_scene();
                assert_quads_device_aligned(scene, &format!("{label} migrated"));
                snapshot_scene(scene)
            });
            let workspace = cx.update(|_, cx| shell.read(cx).workspace().unwrap().clone());
            let boxes = collect_workspace_chrome_boxes(
                &workspace,
                cx,
                win_size,
                to_sf,
                &format!("{label} migrated"),
            );
            (scene, boxes)
        };

        // 2. Fresh shell: set window scale factor to `to_sf` BEFORE building `Shell`.
        let (fresh_scene, fresh_boxes) = {
            let mut app = TestAppContext::single();
            init_app(&mut app, theme_choice);
            let cx = app.add_empty_window();
            cx.simulate_resize(win_size);
            cx.simulate_scale_factor_change(to_sf);
            cx.run_until_parked();
            let shell = cx.update(|window, cx| {
                assert_eq!(window.scale_factor(), to_sf);
                window.activate_window();
                let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
                window.replace_root(cx, |window, cx| Shell::new(workspace, window, cx))
            });
            cx.run_until_parked();
            populate_rich_workspace(&shell, cx, open_file_menu);
            if extra_tabs > 0 {
                cx.update(|window, cx| {
                    for _ in 0..extra_tabs {
                        window.dispatch_action(Box::new(NewDocument), cx);
                    }
                });
                cx.run_until_parked();
            }
            let scene = cx.update(|window, cx| {
                assert_eq!(window.scale_factor(), to_sf);
                window.draw(cx).clear(cx);
                let scene = window.rendered_scene();
                assert_quads_device_aligned(scene, &format!("{label} fresh"));
                snapshot_scene(scene)
            });
            let workspace = cx.update(|_, cx| shell.read(cx).workspace().unwrap().clone());
            let boxes = collect_workspace_chrome_boxes(
                &workspace,
                cx,
                win_size,
                to_sf,
                &format!("{label} fresh"),
            );
            (scene, boxes)
        };

        assert_eq!(
            migrated_boxes, fresh_boxes,
            "{label}: chrome debug_bounds differed between {from_sf}->{to_sf} and fresh {to_sf}"
        );
        assert_scenes_identical(&migrated_scene, &fresh_scene, label)
            .unwrap_or_else(|err| panic!("{err}"));
    }

    pub fn check_utc_scale_headless_workspace_parity() {
        verify_headless_migration_matches_fresh(
            DEFAULT_WINDOW_SIZE,
            1.25,
            1.5,
            ThemeChoice::Graphite,
            false,
            0,
            "UTC-scale workspace 1440x900 graphite 1.25->1.5",
        );
        verify_headless_migration_matches_fresh(
            DEFAULT_WINDOW_SIZE,
            1.25,
            1.5,
            ThemeChoice::Gray,
            true,
            0,
            "UTC-scale workspace+menu 1440x900 gray 1.25->1.5",
        );
        verify_headless_migration_matches_fresh(
            DEFAULT_WINDOW_SIZE,
            1.5,
            1.25,
            ThemeChoice::Graphite,
            false,
            0,
            "UTC-scale workspace 1440x900 graphite 1.5->1.25",
        );
        verify_headless_migration_matches_fresh(
            DEFAULT_WINDOW_SIZE,
            1.5,
            1.0,
            ThemeChoice::Graphite,
            false,
            0,
            "UTC-scale workspace 1440x900 graphite 1.5->1.0",
        );
        // UK1 minimum size (960x600) with UD12 overflowed toolbar, scrolling tabs, and dropped hint.
        verify_headless_migration_matches_fresh(
            MIN_WINDOW_SIZE,
            1.25,
            1.5,
            ThemeChoice::Graphite,
            false,
            10,
            "UTC-scale workspace small 960x600 graphite 1.25->1.5",
        );

        // Also check Toolbar overflow popovers at 960x600 across 1.0, 1.25, and 1.5.
        let mut app = TestAppContext::single();
        init_app(&mut app, ThemeChoice::Graphite);
        let (shell, cx) = app.add_window_view(|window, cx| {
            let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
            Shell::new(workspace, window, cx)
        });
        cx.update(|window, _| window.activate_window());
        set_scale_and_size(cx, 1.25, MIN_WINDOW_SIZE);
        let toolbar = cx.update(|_, cx| {
            shell
                .read(cx)
                .workspace()
                .unwrap()
                .read(cx)
                .toolbar()
                .unwrap()
                .clone()
        });
        assert_eq!(
            cx.update(|_, cx| toolbar.read(cx).overflow()),
            ToolbarOverflow::InUsePicker,
            "UD12 at 960x600 collapses place strip and In use"
        );
        let place_center = bounds(cx, "toolbar-place").center();
        cx.simulate_mouse_down(place_center, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(place_center, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| toolbar.read(cx).open_picker()),
            Some(ToolbarPicker::Place)
        );
        cx.simulate_scale_factor_change(1.5);
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_quads_device_aligned(window.rendered_scene(), "overflow popover 1.25->1.5");
        });
        assert!(
            drawn(cx, "toolbar-place-popover").is_some(),
            "overflow popover remains rendered after live scale change"
        );

        println!("test headless_utc_scale_workspace_parity ... ok");
    }

    /// Checks `HomeScreen` (with `HomePreviewElement` + search `TextField`), `FirstBootScreen`,
    /// and `PreferencesDialog` (with focused `TextField` caret snapping) across `1.0`, `1.25`,
    /// `1.5`, and `1.25 -> 1.5` vs fresh `1.5`.
    pub fn check_other_screens_and_text_field_caret_alignment() {
        // 1. HomeScreen 1.25 -> 1.5 vs fresh 1.5.
        let migrated_home = {
            let mut app = TestAppContext::single();
            init_app(&mut app, ThemeChoice::Graphite);
            let (_shell, cx) = app.add_window_view(|window, cx| {
                let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
                Shell::new_on_home(workspace, None, window, cx)
            });
            cx.update(|window, _| window.activate_window());
            for sf in [1.0_f32, 1.25, 1.5] {
                set_scale_and_size(cx, sf, DEFAULT_WINDOW_SIZE);
                cx.update(|window, _| {
                    assert_quads_device_aligned(window.rendered_scene(), &format!("home@{sf}"));
                });
            }
            set_scale_and_size(cx, 1.25, DEFAULT_WINDOW_SIZE);
            cx.simulate_scale_factor_change(1.5);
            cx.run_until_parked();
            cx.update(|window, cx| {
                assert_eq!(window.scale_factor(), 1.5);
                window.draw(cx).clear(cx);
                let scene = window.rendered_scene();
                assert_quads_device_aligned(scene, "home migrated 1.25->1.5");
                snapshot_scene(scene)
            })
        };
        let fresh_home = {
            let mut app = TestAppContext::single();
            init_app(&mut app, ThemeChoice::Graphite);
            let cx = app.add_empty_window();
            cx.simulate_resize(DEFAULT_WINDOW_SIZE);
            cx.simulate_scale_factor_change(1.5);
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.activate_window();
                let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
                window.replace_root(cx, |window, cx| {
                    Shell::new_on_home(workspace, None, window, cx)
                });
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                assert_eq!(window.scale_factor(), 1.5);
                window.draw(cx).clear(cx);
                let scene = window.rendered_scene();
                assert_quads_device_aligned(scene, "home fresh 1.5");
                snapshot_scene(scene)
            })
        };
        assert_scenes_identical(
            &migrated_home,
            &fresh_home,
            "HomeScreen 1.25->1.5 vs fresh 1.5",
        )
        .unwrap_or_else(|err| panic!("{err}"));

        // 2. FirstBootScreen 1.25 -> 1.5 vs fresh 1.5.
        let migrated_fb = {
            let mut app = TestAppContext::single();
            init_app(&mut app, ThemeChoice::Graphite);
            let (_shell, cx) = app.add_window_view(|window, cx| {
                let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
                Shell::new_on_first_boot(workspace, None, window, cx)
            });
            cx.update(|window, _| window.activate_window());
            for sf in [1.0_f32, 1.25, 1.5] {
                set_scale_and_size(cx, sf, DEFAULT_WINDOW_SIZE);
                cx.update(|window, _| {
                    assert_quads_device_aligned(
                        window.rendered_scene(),
                        &format!("first_boot@{sf}"),
                    );
                });
            }
            set_scale_and_size(cx, 1.25, DEFAULT_WINDOW_SIZE);
            cx.simulate_scale_factor_change(1.5);
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                snapshot_scene(window.rendered_scene())
            })
        };
        let fresh_fb = {
            let mut app = TestAppContext::single();
            init_app(&mut app, ThemeChoice::Graphite);
            let cx = app.add_empty_window();
            cx.simulate_resize(DEFAULT_WINDOW_SIZE);
            cx.simulate_scale_factor_change(1.5);
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.activate_window();
                let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
                window.replace_root(cx, |window, cx| {
                    Shell::new_on_first_boot(workspace, None, window, cx)
                });
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                snapshot_scene(window.rendered_scene())
            })
        };
        assert_scenes_identical(
            &migrated_fb,
            &fresh_fb,
            "FirstBootScreen 1.25->1.5 vs fresh 1.5",
        )
        .unwrap_or_else(|err| panic!("{err}"));

        // 3. PreferencesDialog (ModalLayer + focused TextField caret snapping across 1.0, 1.25, 1.5).
        let (migrated_prefs, fresh_prefs) = {
            let migrated = {
                let mut app = TestAppContext::single();
                init_app(&mut app, ThemeChoice::Graphite);
                let (shell, cx) = app.add_window_view(|window, cx| {
                    let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
                    Shell::new(workspace, window, cx)
                });
                cx.update(|window, _| window.activate_window());
                set_scale_and_size(cx, 1.25, DEFAULT_WINDOW_SIZE);
                cx.update(|window, cx| {
                    shell.update(cx, |shell, cx| shell.open_preferences_dialog(window, cx));
                });
                cx.run_until_parked();
                // Click the threshold text field to focus it and paint the snapped caret.
                let field_center = bounds(cx, "dialog-prefs-threshold-wrap").center();
                cx.simulate_mouse_down(field_center, MouseButton::Left, Modifiers::none());
                cx.simulate_mouse_up(field_center, MouseButton::Left, Modifiers::none());
                cx.run_until_parked();
                for sf in SCALES {
                    set_scale_and_size(cx, sf, DEFAULT_WINDOW_SIZE);
                    let field_bounds = bounds(cx, "dialog-prefs-threshold-wrap");
                    let expected_caret = stroke_device_px(1.0, sf) as f32;
                    cx.update(|window, _| {
                        let scene = window.rendered_scene();
                        assert_quads_device_aligned(scene, &format!("prefs@{sf}"));
                        let left_dev = (f32::from(field_bounds.left()) * sf).floor();
                        let right_dev = (f32::from(field_bounds.right()) * sf).ceil();
                        let top_dev = (f32::from(field_bounds.top()) * sf).floor();
                        let bottom_dev = (f32::from(field_bounds.bottom()) * sf).ceil();
                        let carets: Vec<_> = scene
                            .quads
                            .iter()
                            .filter(|q| {
                                let b = q.bounds;
                                b.origin.x.0 >= left_dev
                                    && b.origin.x.0 + b.size.width.0 <= right_dev
                                    && b.origin.y.0 >= top_dev
                                    && b.origin.y.0 + b.size.height.0 <= bottom_dev
                                    && b.size.width.0 <= 3.0
                                    && b.size.height.0 >= 10.0
                            })
                            .collect();
                        assert_eq!(
                            carets.len(),
                            1,
                            "expected 1 caret quad inside threshold field at {sf}x"
                        );
                        assert_eq!(
                            carets[0].bounds.size.width.0, expected_caret,
                            "caret quad width must equal stroke_device_px(1.0, {sf})"
                        );
                    });
                }
                set_scale_and_size(cx, 1.25, DEFAULT_WINDOW_SIZE);
                cx.simulate_scale_factor_change(1.5);
                cx.run_until_parked();
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    snapshot_scene(window.rendered_scene())
                })
            };

            let fresh = {
                let mut app = TestAppContext::single();
                init_app(&mut app, ThemeChoice::Graphite);
                let cx = app.add_empty_window();
                cx.simulate_resize(DEFAULT_WINDOW_SIZE);
                cx.simulate_scale_factor_change(1.5);
                cx.run_until_parked();
                let shell = cx.update(|window, cx| {
                    window.activate_window();
                    let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
                    window.replace_root(cx, |window, cx| Shell::new(workspace, window, cx))
                });
                cx.run_until_parked();
                cx.update(|window, cx| {
                    shell.update(cx, |shell, cx| shell.open_preferences_dialog(window, cx));
                });
                cx.run_until_parked();
                let field_center = bounds(cx, "dialog-prefs-threshold-wrap").center();
                cx.simulate_mouse_down(field_center, MouseButton::Left, Modifiers::none());
                cx.simulate_mouse_up(field_center, MouseButton::Left, Modifiers::none());
                cx.run_until_parked();
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    snapshot_scene(window.rendered_scene())
                })
            };
            (migrated, fresh)
        };
        assert_scenes_identical(
            &migrated_prefs,
            &fresh_prefs,
            "PreferencesDialog 1.25->1.5 vs fresh 1.5",
        )
        .unwrap_or_else(|err| panic!("{err}"));

        println!("test headless_other_screens_and_text_field_caret_alignment ... ok");
    }
}

// ---- Part 2: Real hidden-window `render_to_image` verification (`UTC-scale`) ----------------

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
mod window_render {
    use super::*;
    use gpui::{App, WindowBounds, WindowHandle, WindowOptions, size};
    use omnia_app::{FirstBootScreen, HomeScreen};
    use omnia_golden::{RgbaImage, device_size, scale_tag, skip_reason};

    const WATCHDOG: Duration = Duration::from_secs(120);

    struct Frame {
        child: Option<gpui::AnyView>,
        content: Size<Pixels>,
    }

    impl Render for Frame {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let box_el = div()
                .w(self.content.width)
                .h(self.content.height)
                .overflow_hidden();
            if let Some(child) = self.child.clone() {
                box_el.child(child)
            } else {
                box_el
            }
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

    fn assert_images_identical(
        migrated: &RgbaImage,
        fresh: &RgbaImage,
        label: &str,
    ) -> Result<(), String> {
        if migrated.dimensions() != fresh.dimensions() {
            return Err(format!(
                "{label}: dimensions differ ({:?} vs {:?})",
                migrated.dimensions(),
                fresh.dimensions()
            ));
        }
        let mut differing = 0usize;
        let mut max_delta = 0u8;
        let mut first_diff = None;
        for (idx, (a, b)) in migrated.pixels().zip(fresh.pixels()).enumerate() {
            if a.0 != b.0 {
                differing += 1;
                for c in 0..4 {
                    max_delta = max_delta.max(a.0[c].abs_diff(b.0[c]));
                }
                if first_diff.is_none() {
                    let x = idx as u32 % migrated.width();
                    let y = idx as u32 / migrated.width();
                    first_diff = Some((x, y, a.0, b.0));
                }
            }
        }
        if differing > 0 {
            return Err(format!(
                "{label}: {differing} differing pixels (max channel delta {max_delta}); first at {:?} (migrated vs fresh)",
                first_diff
            ));
        }
        let first_px = migrated.get_pixel(0, 0).0;
        if !migrated.pixels().any(|p| p.0 != first_px) {
            return Err(format!("{label}: rendered frame is completely uniform"));
        }
        Ok(())
    }

    fn open_frame_window(
        cx: &mut App,
        content: Size<Pixels>,
        window_size: Size<Pixels>,
    ) -> Result<WindowHandle<Frame>, String> {
        let bounds = Bounds::new(point(px(0.0), px(0.0)), window_size);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(window_size),
                show: false,
                focus: false,
                ..Default::default()
            },
            |window, cx| {
                window.resize(window_size);
                cx.new(|_| Frame {
                    child: None,
                    content,
                })
            },
        )
        .map_err(|e| format!("open hidden frame window: {e}"))
    }

    fn draw_and_capture(
        cx: &mut App,
        win: WindowHandle<Frame>,
        content: Size<Pixels>,
        sf: f32,
        label: &str,
    ) -> Result<(RgbaImage, SceneSnapshot), String> {
        let (image, scene) = cx
            .update_window(win.into(), |_, window, cx| {
                window.set_scale_factor(sf);
                window.draw(cx).clear(cx);
                if window.scale_factor() != sf {
                    return Err(format!(
                        "{label}: scale factor is {}, not {sf}",
                        window.scale_factor()
                    ));
                }
                let rendered = window.rendered_scene();
                assert_quads_device_aligned(rendered, label);
                let snapshot = snapshot_scene(rendered);
                let image = window.render_to_image().map_err(|e| e.to_string())?;
                Ok((image, snapshot))
            })
            .map_err(|e| format!("{label}: update_window: {e}"))??;

        let (w, h) = device_size(content, sf);
        if image.width() < w || image.height() < h {
            return Err(format!(
                "{label}: rendered {}x{} device px, smaller than expected {w}x{h}",
                image.width(),
                image.height()
            ));
        }
        Ok((crop_top_left(&image, w, h), scene))
    }

    fn mount_workspace_view(
        win: WindowHandle<Frame>,
        cx: &mut App,
        sf: f32,
        rich: bool,
        open_menu: bool,
        label: &str,
    ) -> Result<(), String> {
        let workspace = win
            .update(cx, |frame, window, cx| {
                window.set_scale_factor(sf);
                let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
                let shell = cx.new(|cx| Shell::new(workspace.clone(), window, cx));
                frame.child = Some(shell.into());
                cx.notify();
                workspace
            })
            .map_err(|e| format!("{label}: mount workspace: {e}"))?;

        if rich {
            cx.update_window(win.into(), |_, window, cx| {
                window.set_scale_factor(sf);
                workspace.update(cx, |ws, cx| {
                    ws.new_document(window, cx).expect("second tab");
                });
                window.draw(cx).clear(cx);
                window.dispatch_action(Box::new(ToggleToolbox), cx);
                window.dispatch_action(Box::new(ToggleSpreadsheet), cx);
                window.dispatch_action(Box::new(ToggleResults), cx);
                let static_body: gpui::AnyView = cx.new(|_| StaticInstrumentBody).into();
                let (layer, status_bar, menu_bar, toast_layer) = {
                    let ws = workspace.read(cx);
                    (
                        ws.instrument_layer().unwrap().clone(),
                        ws.status_bar().unwrap().clone(),
                        ws.menu_bar().unwrap().clone(),
                        ws.toast_layer().unwrap().clone(),
                    )
                };
                toast_layer.update(cx, |toasts, cx| {
                    toasts.push(
                        ToastKind::Info,
                        "Scale parity check",
                        Some("1.25 -> 1.5".into()),
                        cx,
                    );
                });
                status_bar.update(cx, |bar, cx| {
                    bar.set_hint(Some("Select: click or drag"), cx);
                });
                layer.update(cx, |layer, cx| {
                    layer.open(InstrumentKind::Multimeter, window, cx);
                    layer.set_content(InstrumentKind::Multimeter, static_body, cx);
                });
                if open_menu {
                    menu_bar.update(cx, |bar, cx| {
                        bar.open_by_keyboard(TopMenu::File, window, cx);
                    });
                }
            })
            .map_err(|e| format!("{label}: populate rich workspace: {e}"))?;
        }
        Ok(())
    }

    struct WindowCase {
        content: Size<Pixels>,
        window_size: Size<Pixels>,
        choice: ThemeChoice,
        from_sf: f32,
        to_sf: f32,
        label: &'static str,
    }

    fn verify_window_case(
        cx: &mut App,
        case: WindowCase,
        mount: impl Fn(WindowHandle<Frame>, &mut App, f32, &str) -> Result<(), String>,
    ) -> Result<(), String> {
        let WindowCase {
            content,
            window_size,
            choice,
            from_sf,
            to_sf,
            label,
        } = case;
        cx.set_global(ActiveTheme::new(choice));
        cx.set_global(Prefs {
            theme: choice,
            ..Prefs::default()
        });
        cx.set_global(sample_recent_files());

        let migrated_win = open_frame_window(cx, content, window_size)?;
        let fresh_win = open_frame_window(cx, content, window_size)?;

        // Mount migrated view at `from_sf`, draw warm frames, then live-switch to `to_sf`.
        mount(migrated_win, cx, from_sf, label)?;

        let (warm_img, _) = draw_and_capture(
            cx,
            migrated_win,
            content,
            from_sf,
            &format!("{label} warm@{}", scale_tag(from_sf)),
        )?;
        let expected_from = device_size(content, from_sf);
        if warm_img.dimensions() != expected_from {
            return Err(format!(
                "{label}: warm image {:?} != expected {expected_from:?}",
                warm_img.dimensions()
            ));
        }

        // Switch live `from_sf -> to_sf` without notifying the mounted views manually.
        let (migrated_img, migrated_scene) = draw_and_capture(
            cx,
            migrated_win,
            content,
            to_sf,
            &format!("{label} migrated->{}", scale_tag(to_sf)),
        )?;

        // Mount fresh view ONLY AFTER the comparison window is already at `to_sf`.
        mount(fresh_win, cx, to_sf, label)?;

        let (fresh_img, fresh_scene) = draw_and_capture(
            cx,
            fresh_win,
            content,
            to_sf,
            &format!("{label} fresh@{}", scale_tag(to_sf)),
        )?;

        assert_scenes_identical(&migrated_scene, &fresh_scene, label)?;
        assert_images_identical(&migrated_img, &fresh_img, label)?;

        let _ = cx.update_window(migrated_win.into(), |_, window, _| window.remove_window());
        let _ = cx.update_window(fresh_win.into(), |_, window, _| window.remove_window());

        println!(
            "  {label} ({} -> {}): 0 differing pixels ({}x{})",
            scale_tag(from_sf),
            scale_tag(to_sf),
            migrated_img.width(),
            migrated_img.height()
        );
        Ok(())
    }

    fn verify_all(
        cx: &mut App,
        content: Size<Pixels>,
        window_size: Size<Pixels>,
    ) -> Result<usize, String> {
        omnia_app::load_fonts(cx).map_err(|e| format!("load_fonts: {e}"))?;
        let bindings = keymap::default_bindings();
        cx.bind_keys(bindings);

        let mut checks = 0usize;

        let case = |choice, from_sf, to_sf, label| WindowCase {
            content,
            window_size,
            choice,
            from_sf,
            to_sf,
            label,
        };

        // 1. Workspace (Graphite): 1.25 -> 1.5 vs fresh 1.5 (clean and rich+menu),
        //    plus Gray, reverse 1.5 -> 1.25, and 1.5 -> 1.0.
        verify_window_case(
            cx,
            case(ThemeChoice::Graphite, 1.25, 1.5, "workspace-clean-graphite"),
            |win, cx, sf, label| mount_workspace_view(win, cx, sf, false, false, label),
        )?;
        checks += 1;

        verify_window_case(
            cx,
            case(
                ThemeChoice::Graphite,
                1.25,
                1.5,
                "workspace-rich-menu-graphite",
            ),
            |win, cx, sf, label| mount_workspace_view(win, cx, sf, true, true, label),
        )?;
        checks += 1;

        verify_window_case(
            cx,
            case(ThemeChoice::Gray, 1.25, 1.5, "workspace-rich-gray"),
            |win, cx, sf, label| mount_workspace_view(win, cx, sf, true, false, label),
        )?;
        checks += 1;

        verify_window_case(
            cx,
            case(
                ThemeChoice::Graphite,
                1.5,
                1.25,
                "workspace-reverse-graphite",
            ),
            |win, cx, sf, label| mount_workspace_view(win, cx, sf, true, false, label),
        )?;
        checks += 1;

        verify_window_case(
            cx,
            case(ThemeChoice::Graphite, 1.5, 1.0, "workspace-to-100-graphite"),
            |win, cx, sf, label| mount_workspace_view(win, cx, sf, false, false, label),
        )?;
        checks += 1;

        // 2. HomeScreen (with HomePreviewElement + search TextField).
        verify_window_case(
            cx,
            case(ThemeChoice::Graphite, 1.25, 1.5, "home-screen-graphite"),
            |win, cx, sf, label| {
                win.update(cx, |frame, window, cx| {
                    window.set_scale_factor(sf);
                    let state = cx.new(|_| omnia_app::actions::CommandState::default());
                    frame.child = Some(cx.new(|cx| HomeScreen::new(state, None, cx)).into());
                    cx.notify();
                })
                .map_err(|e| format!("{label}: mount home: {e}"))
            },
        )?;
        checks += 1;

        // 3. FirstBootScreen.
        verify_window_case(
            cx,
            case(ThemeChoice::Graphite, 1.25, 1.5, "first-boot-graphite"),
            |win, cx, sf, label| {
                cx.set_global(SelfTestOverride {
                    ngspice: SelfTestStatus::Passed {
                        elapsed: Duration::from_millis(12),
                    },
                    risc: SelfTestStatus::Passed {
                        elapsed: Duration::from_millis(4),
                    },
                });
                win.update(cx, |frame, window, cx| {
                    window.set_scale_factor(sf);
                    frame.child = Some(
                        cx.new(|cx| FirstBootScreen::new(Prefs::default(), cx))
                            .into(),
                    );
                    cx.notify();
                })
                .map_err(|e| format!("{label}: mount first_boot: {e}"))
            },
        )?;
        checks += 1;

        // 4. PreferencesDialog inside ModalLayer (including device-snapped TextField caret).
        verify_window_case(
            cx,
            case(
                ThemeChoice::Graphite,
                1.25,
                1.5,
                "preferences-dialog-graphite",
            ),
            |win, cx, sf, label| {
                let shell = win
                    .update(cx, |frame, window, cx| {
                        window.set_scale_factor(sf);
                        let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
                        let shell = cx.new(|cx| Shell::new(workspace, window, cx));
                        frame.child = Some(shell.clone().into());
                        cx.notify();
                        shell
                    })
                    .map_err(|e| format!("{label}: mount shell: {e}"))?;
                cx.update_window(win.into(), |_, window, cx| {
                    window.set_scale_factor(sf);
                    shell.update(cx, |shell, cx| shell.open_preferences_dialog(window, cx));
                })
                .map_err(|e| format!("{label}: open preferences dialog: {e}"))
            },
        )?;
        checks += 1;

        Ok(checks)
    }

    pub fn run() {
        if let Some(reason) = skip_reason() {
            println!("test window_utc_scale_matches_fresh ... skipped: {reason}");
            return;
        }

        std::thread::spawn(|| {
            std::thread::sleep(WATCHDOG);
            eprintln!(
                "window_utc_scale_matches_fresh did not finish within {} s",
                WATCHDOG.as_secs()
            );
            std::process::exit(3);
        });

        let content = DEFAULT_WINDOW_SIZE;
        let max_scale = SCALES.into_iter().fold(1.0_f32, f32::max);
        let window_size = size(
            px((f32::from(content.width) * max_scale).ceil()),
            px((f32::from(content.height) * max_scale).ceil()),
        );

        omnia_app::application().run(move |cx: &mut App| {
            cx.spawn(async move |cx| {
                let result = cx.update(|cx| verify_all(cx, content, window_size));
                match result {
                    Ok(checks) => {
                        println!(
                            "test window_utc_scale_matches_fresh ... ok ({checks} pixel+scene parity checks)"
                        );
                    }
                    Err(e) => {
                        eprintln!("window_utc_scale_matches_fresh failed: {e}");
                        std::process::exit(1);
                    }
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }
}

fn main() {
    headless::check_workspace_chrome_at_all_scales_and_live_change();
    headless::check_utc_scale_headless_workspace_parity();
    headless::check_other_screens_and_text_field_caret_alignment();

    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    window_render::run();
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    println!("test window_utc_scale_matches_fresh ... skipped: render_to_image unsupported");
}
