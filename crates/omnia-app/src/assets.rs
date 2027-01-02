//! Embedded Tabler icon assets and the official Omnia brand marks served through GPUI's
//! [`AssetSource`] (UD17, UG14, UK2, UK7).
//!
//! - `icons/<name>.svg`: vendored Tabler 3.19.0 outline icons (MIT).
//! - `brand/<name>.svg`: the official globe mark and globe-O wordmark from `brand/` (trademarks
//!   of Reid-Engineered, BRAND.md; served unmodified). Both draw in `currentColor`, so `svg()`
//!   tints them with a theme token like any icon.
//! - `ui/<name>.svg`: Omnia's own monoline glyphs where Tabler has no match (the outline
//!   4-point Plugins star, UK8, and sheet instruments, UK4).

use gpui::{AssetSource, SharedString};
use std::borrow::Cow;

struct IconAsset {
    name: &'static str,
    path: &'static str,
    bytes: &'static [u8],
}

macro_rules! tabler_icons {
    ($($name:literal),* $(,)?) => {
        const ICON_ASSETS: &[IconAsset] = &[
            $(
                IconAsset {
                    name: $name,
                    path: concat!("icons/", $name, ".svg"),
                    bytes: include_bytes!(concat!("../../../vendor/tabler-icons/outline/", $name, ".svg")),
                },
            )*
        ];

        /// Every vendored Tabler outline icon name, sorted alphabetically.
        pub const ICON_NAMES: &[&str] = &[$($name),*];
    };
}

tabler_icons!(
    "adjustments-horizontal",
    "alert-triangle",
    "arrow-back-up",
    "arrow-forward-up",
    "arrow-up-right",
    "arrows-exchange",
    "arrows-maximize",
    "binary",
    "bolt",
    "books",
    "chart-dots",
    "chart-histogram",
    "chart-line",
    "chart-ppf",
    "check",
    "chevron-down",
    "chevron-left",
    "chevron-right",
    "chevron-up",
    "circle-check",
    "circle-x",
    "circuit-ground",
    "clipboard",
    "clock",
    "components",
    "copy",
    "cpu",
    "cpu-2",
    "device-desktop-analytics",
    "device-floppy",
    "file",
    "file-plus",
    "flip-vertical",
    "folder",
    "folder-open",
    "gauge",
    "grid-dots",
    "hand-stop",
    "home",
    "info-circle",
    "keyboard",
    "layout-bottombar",
    "layout-grid",
    "layout-sidebar",
    "layout-sidebar-left-collapse",
    "layout-sidebar-left-expand",
    "maximize",
    "minus",
    "needle",
    "network",
    "player-pause",
    "player-play",
    "player-stop",
    "plus",
    "point",
    "pointer",
    "printer",
    "restore",
    "rotate-clockwise",
    "route",
    "scissors",
    "search",
    "settings",
    "square",
    "stack-2",
    "stopwatch",
    "table",
    "tag",
    "trash",
    "typography",
    "user",
    "wave-saw-tool",
    "wave-sine",
    "wave-square",
    "x",
    "zoom-in",
    "zoom-in-area",
    "zoom-out",
);

/// One embedded non-Tabler SVG: a brand mark or an Omnia glyph.
struct NamedSvg {
    path: &'static str,
    bytes: &'static [u8],
}

/// Asset path of the bare globe mark (UK2: title bar; `brand/omnia-mark.svg`, viewBox 126x126).
pub const BRAND_MARK: &str = "brand/omnia-mark.svg";
/// Asset path of the thin-line globe behind the First boot hero (UK9), same viewBox as the mark.
pub const BRAND_GLOBE_LINE: &str = "brand/omnia-globe-line.svg";
/// Asset path of the hairline drawn along the First boot globe (UK9).
pub const BRAND_GLOBE_HAIRLINE: &str = "brand/omnia-globe-hairline.svg";
/// Asset path of the globe-O `omnia` wordmark (UK8, UK9; `brand/omnia-wordmark.svg`).
pub const BRAND_WORDMARK: &str = "brand/omnia-wordmark.svg";
/// Width over height of the wordmark's viewBox (`290.85 x 82.93`).
pub const WORDMARK_ASPECT: f32 = 290.85 / 82.93;
/// Asset path of the outline 4-point Plugins star (UK8).
pub const UI_STAR_4: &str = "ui/star-4.svg";

/// Sheet instrument glyphs (UK4, SD4), designed on a 20 px grid.
pub const UI_MULTIMETER: &str = "ui/multimeter.svg";
/// Two-channel oscilloscope (UK4).
pub const UI_OSCILLOSCOPE: &str = "ui/oscilloscope.svg";
/// Bode plotter (UK4).
pub const UI_BODE_PLOTTER: &str = "ui/bode-plotter.svg";

/// Create component (UK3, U6.4), 20 px grid.
pub const UI_CHIP_WIZARD: &str = "ui/chip-wizard.svg";

/// Toolbar wire tool glyph (UK3, Study A `Tool · Wire (W)`), 20 px grid.
pub const UI_WIRE_TOOL: &str = "ui/wire-tool.svg";
/// Agent dock toggle glyph (UD17, UD25), 24 px grid: 1.35 px at 18 px.
pub const UI_AGENT: &str = "ui/agent.svg";
/// Toolbar global label tool glyph (KiCad-style directional flag), 20 px grid.
pub const UI_GLOBAL_LABEL: &str = "ui/global-label.svg";

/// Top toolbar place-strip schematic category glyphs (UK3, Study A `Place parts`), 20 px grid.
pub const UI_PLACE_SOURCES: &str = "ui/place-sources.svg";
pub const UI_PLACE_BASIC: &str = "ui/place-basic.svg";
pub const UI_PLACE_DIODES: &str = "ui/place-diodes.svg";
pub const UI_PLACE_TRANSISTORS: &str = "ui/place-transistors.svg";
pub const UI_PLACE_ANALOG: &str = "ui/place-analog.svg";
pub const UI_PLACE_LOGIC: &str = "ui/place-logic.svg";
pub const UI_PLACE_MCU: &str = "ui/place-mcu.svg";
pub const UI_PLACE_INDICATORS: &str = "ui/place-indicators.svg";
pub const UI_PLACE_POWER: &str = "ui/place-power.svg";
pub const UI_PLACE_MISC: &str = "ui/place-misc.svg";
pub const UI_PLACE_ELECTROMECH: &str = "ui/place-electromech.svg";
pub const UI_PLACE_SWITCHES: &str = "ui/place-switches.svg";

/// Omnia's own outline 4-point star, drawn on the Tabler 24 px grid with its 2 px stroke so it
/// sits beside Tabler icons (UK8 Plugins row).
const STAR_4_SVG: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" "#,
    r#"fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" "#,
    r#"stroke-linejoin="round"><path d="M12 3c.6 4.6 2.6 7.6 9 9c-6.4 1.4 -8.4 4.4 -9 9"#,
    r#"c-.6 -4.6 -2.6 -7.6 -9 -9c6.4 -1.4 8.4 -4.4 9 -9z"/></svg>"#
);

const NAMED_SVGS: &[NamedSvg] = &[
    NamedSvg {
        path: BRAND_MARK,
        bytes: include_bytes!("../../../brand/omnia-mark.svg"),
    },
    NamedSvg {
        path: BRAND_GLOBE_LINE,
        bytes: include_bytes!("../../../brand/omnia-globe-line.svg"),
    },
    NamedSvg {
        path: BRAND_GLOBE_HAIRLINE,
        bytes: include_bytes!("../../../brand/omnia-globe-hairline.svg"),
    },
    NamedSvg {
        path: BRAND_WORDMARK,
        bytes: include_bytes!("../../../brand/omnia-wordmark.svg"),
    },
    NamedSvg {
        path: UI_STAR_4,
        bytes: STAR_4_SVG.as_bytes(),
    },
    NamedSvg {
        path: UI_MULTIMETER,
        bytes: include_bytes!("../assets/ui/multimeter.svg"),
    },
    NamedSvg {
        path: UI_OSCILLOSCOPE,
        bytes: include_bytes!("../assets/ui/oscilloscope.svg"),
    },
    NamedSvg {
        path: UI_BODE_PLOTTER,
        bytes: include_bytes!("../assets/ui/bode-plotter.svg"),
    },
    NamedSvg {
        path: UI_CHIP_WIZARD,
        bytes: include_bytes!("../assets/ui/chip-wizard.svg"),
    },
    NamedSvg {
        path: UI_WIRE_TOOL,
        bytes: include_bytes!("../assets/ui/wire-tool.svg"),
    },
    NamedSvg {
        path: UI_AGENT,
        bytes: include_bytes!("../assets/ui/agent.svg"),
    },
    NamedSvg {
        path: UI_GLOBAL_LABEL,
        bytes: include_bytes!("../assets/ui/global-label.svg"),
    },
    NamedSvg {
        path: UI_PLACE_SOURCES,
        bytes: include_bytes!("../assets/ui/place-sources.svg"),
    },
    NamedSvg {
        path: UI_PLACE_BASIC,
        bytes: include_bytes!("../assets/ui/place-basic.svg"),
    },
    NamedSvg {
        path: UI_PLACE_DIODES,
        bytes: include_bytes!("../assets/ui/place-diodes.svg"),
    },
    NamedSvg {
        path: UI_PLACE_TRANSISTORS,
        bytes: include_bytes!("../assets/ui/place-transistors.svg"),
    },
    NamedSvg {
        path: UI_PLACE_ANALOG,
        bytes: include_bytes!("../assets/ui/place-analog.svg"),
    },
    NamedSvg {
        path: UI_PLACE_LOGIC,
        bytes: include_bytes!("../assets/ui/place-logic.svg"),
    },
    NamedSvg {
        path: UI_PLACE_MCU,
        bytes: include_bytes!("../assets/ui/place-mcu.svg"),
    },
    NamedSvg {
        path: UI_PLACE_INDICATORS,
        bytes: include_bytes!("../assets/ui/place-indicators.svg"),
    },
    NamedSvg {
        path: UI_PLACE_POWER,
        bytes: include_bytes!("../assets/ui/place-power.svg"),
    },
    NamedSvg {
        path: UI_PLACE_MISC,
        bytes: include_bytes!("../assets/ui/place-misc.svg"),
    },
    NamedSvg {
        path: UI_PLACE_ELECTROMECH,
        bytes: include_bytes!("../assets/ui/place-electromech.svg"),
    },
    NamedSvg {
        path: UI_PLACE_SWITCHES,
        bytes: include_bytes!("../assets/ui/place-switches.svg"),
    },
];

fn find_named(path: &str) -> Option<&'static NamedSvg> {
    NAMED_SVGS.iter().find(|entry| entry.path == path)
}

fn find_icon(name: &str) -> Option<&'static IconAsset> {
    ICON_ASSETS
        .binary_search_by_key(&name, |entry| entry.name)
        .ok()
        .map(|idx| &ICON_ASSETS[idx])
}

/// Resolves the same Tabler names and Omnia paths as [`icon_asset_path`].
pub fn icon_bytes(name: &str) -> Option<&'static [u8]> {
    find_named(name)
        .map(|entry| entry.bytes)
        .or_else(|| find_icon(name).map(|entry| entry.bytes))
}

/// Returns the asset-source path for a Tabler icon name (`"icons/<name>.svg"`), or a
/// brand/Omnia glyph path such as [`UI_STAR_4`] unchanged.
///
/// Known icon names return a static `SharedString` with no heap allocation.
pub fn icon_asset_path(name: &str) -> SharedString {
    if let Some(entry) = find_named(name) {
        return SharedString::new_static(entry.path);
    }
    if let Some(entry) = find_icon(name) {
        SharedString::new_static(entry.path)
    } else {
        SharedString::from(format!("icons/{name}.svg"))
    }
}

/// Asset-path prefix of the generated part-symbol thumbnails (U6.3, UD17): the part dropdowns
/// draw each part with its own library symbol.
pub const SYMBOL_THUMB_PREFIX: &str = "symbols/";
/// Stroke of a symbol thumbnail in the symbols' 150-unit `viewBox` (K7): 1.35 px at the
/// dropdowns' 18 px, UK3's icon stroke.
pub const SYMBOL_THUMB_STROKE_UNITS: f32 = 1.35 * 150.0 / 18.0;

/// The asset path of library symbol `name`'s thumbnail (`"symbols/<name>.svg"`).
pub fn symbol_thumb_path(name: &str) -> SharedString {
    SharedString::from(format!("{SYMBOL_THUMB_PREFIX}{name}.svg"))
}

/// Asset-path prefix of the same symbols drawn large, for the component browser's preview.
pub const SYMBOL_PREVIEW_PREFIX: &str = "symbol-previews/";
/// Side the preview is drawn at, in logical pixels.
pub const SYMBOL_PREVIEW_SIZE: f32 = 88.0;
/// Stroke of a symbol preview in the symbols' 150-unit `viewBox` (K7): 1.5 px at
/// [`SYMBOL_PREVIEW_SIZE`], where the thumbnail stroke would be 6.6 px.
pub const SYMBOL_PREVIEW_STROKE_UNITS: f32 = 1.5 * 150.0 / SYMBOL_PREVIEW_SIZE;

/// The asset path of library symbol `name`'s preview (`"symbol-previews/<name>.svg"`).
pub fn symbol_preview_path(name: &str) -> SharedString {
    SharedString::from(format!("{SYMBOL_PREVIEW_PREFIX}{name}.svg"))
}

/// The SVG of library symbol `name`, written from its compiled art with the given stroke.
fn symbol_svg_bytes(name: &str, stroke_units: f32) -> Option<Vec<u8>> {
    let library = omnia_symbols::SymbolLibrary::builtin();
    let def = library.get(library.by_name(name)?);
    let mut out = Vec::new();
    def.art.write_svg(stroke_units, &mut out);
    Some(out)
}

/// Application asset source serving the embedded Tabler outline icons (UD17, UG14).
#[derive(Clone, Copy, Debug, Default)]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        if let Some(entry) = find_named(path) {
            return Ok(Some(Cow::Borrowed(entry.bytes)));
        }
        for (prefix, stroke_units) in [
            (SYMBOL_THUMB_PREFIX, SYMBOL_THUMB_STROKE_UNITS),
            (SYMBOL_PREVIEW_PREFIX, SYMBOL_PREVIEW_STROKE_UNITS),
        ] {
            if let Some(name) = path
                .strip_prefix(prefix)
                .and_then(|rest| rest.strip_suffix(".svg"))
            {
                return Ok(symbol_svg_bytes(name, stroke_units).map(Cow::Owned));
            }
        }
        let Some(name) = path
            .strip_prefix("icons/")
            .and_then(|rest| rest.strip_suffix(".svg"))
        else {
            return Ok(None);
        };
        Ok(find_icon(name).map(|entry| Cow::Borrowed(entry.bytes)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        let prefix = path.trim_end_matches('/');
        if prefix.is_empty() || prefix == "icons" {
            Ok(ICON_ASSETS
                .iter()
                .map(|entry| SharedString::new_static(entry.path))
                .collect())
        } else if prefix == "brand" || prefix == "ui" {
            Ok(NAMED_SVGS
                .iter()
                .filter(|entry| {
                    entry.path.starts_with(prefix) && entry.path[prefix.len()..].starts_with('/')
                })
                .map(|entry| SharedString::new_static(entry.path))
                .collect())
        } else if prefix == SYMBOL_THUMB_PREFIX.trim_end_matches('/') {
            Ok(omnia_symbols::SymbolLibrary::builtin()
                .iter()
                .map(|def| symbol_thumb_path(def.name))
                .collect())
        } else {
            Ok(Vec::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AssetSource, DevicePixels, Size, SvgRenderer, SvgSize};
    use std::{fs, path::Path, sync::Arc};

    /// Every Tabler icon used in `design/build-omnia.mjs` (48) plus the UD17 shell additions (13).
    const REQUIRED_ICONS: &[&str] = &[
        // Mockup (48)
        "arrow-back-up",
        "arrow-forward-up",
        "arrows-exchange",
        "arrows-maximize",
        "binary",
        "bolt",
        "books",
        "chart-dots",
        "chart-histogram",
        "chart-line",
        "chart-ppf",
        "chevron-down",
        "clipboard",
        "clock",
        "components",
        "copy",
        "cpu",
        "cpu-2",
        "device-desktop-analytics",
        "device-floppy",
        "file-plus",
        "folder",
        "folder-open",
        "gauge",
        "home",
        "layout-grid",
        "maximize",
        "minus",
        "needle",
        "network",
        "player-pause",
        "player-play",
        "player-stop",
        "plus",
        "printer",
        "route",
        "scissors",
        "search",
        "square",
        "stopwatch",
        "user",
        "wave-saw-tool",
        "wave-sine",
        "wave-square",
        "x",
        "zoom-in",
        "zoom-in-area",
        "zoom-out",
        // UD17 additions (13)
        "alert-triangle",
        "check",
        "chevron-left",
        "chevron-right",
        "file",
        "info-circle",
        "keyboard",
        "layout-bottombar",
        "layout-sidebar",
        "restore",
        "settings",
        "table",
        "trash",
        // U6.2 ERC issues popover (`docs/omnia-5-review.md` item 3)
        "arrow-up-right",
        "chevron-up",
        "circle-check",
        "circle-x",
    ];

    #[test]
    fn icon_names_are_sorted_and_match_vendored_files() {
        assert!(
            ICON_NAMES.windows(2).all(|w| w[0] < w[1]),
            "ICON_NAMES must stay strictly sorted for binary search"
        );
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/tabler-icons/outline");
        let mut on_disk: Vec<String> = fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
            .filter_map(|entry| {
                let path = entry.expect("dir entry").path();
                (path.extension().and_then(|s| s.to_str()) == Some("svg"))
                    .then(|| path.file_stem().unwrap().to_str().unwrap().to_owned())
            })
            .collect();
        on_disk.sort();
        let embedded: Vec<String> = ICON_NAMES.iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(embedded, on_disk);

        for &name in REQUIRED_ICONS {
            assert!(
                icon_bytes(name).is_some(),
                "required icon {name:?} missing from Assets"
            );
        }
    }

    #[test]
    fn asset_source_loads_lists_and_returns_none_for_missing() {
        let assets = Assets;
        for &name in ICON_NAMES {
            let path = icon_asset_path(name);
            let bytes = assets
                .load(&path)
                .unwrap_or_else(|e| panic!("load {path}: {e}"))
                .unwrap_or_else(|| panic!("missing embedded icon {path}"));
            let text = std::str::from_utf8(&bytes).expect("SVG bytes must be UTF-8");
            assert!(text.contains("<svg"), "{path} is not an SVG");
        }
        assert_eq!(assets.load("icons/does-not-exist.svg").unwrap(), None);
        assert_eq!(assets.load("other/file-plus.svg").unwrap(), None);

        let listed_root = assets.list("").unwrap();
        let listed_icons = assets.list("icons").unwrap();
        assert_eq!(listed_root.len(), ICON_NAMES.len());
        assert_eq!(listed_icons, listed_root);
        assert!(assets.list("other").unwrap().is_empty());
    }

    /// UK2, UK4, UK8, UK9: brand marks and native glyphs load and rasterise at shell sizes.
    #[test]
    fn brand_marks_and_ui_glyphs_load_and_rasterize() {
        let renderer = SvgRenderer::new(Arc::new(Assets));
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for (path, on_disk) in [
            (BRAND_MARK, Some("brand/omnia-mark.svg")),
            (BRAND_GLOBE_LINE, Some("brand/omnia-globe-line.svg")),
            (BRAND_GLOBE_HAIRLINE, Some("brand/omnia-globe-hairline.svg")),
            (BRAND_WORDMARK, Some("brand/omnia-wordmark.svg")),
            (UI_STAR_4, None),
            (
                UI_MULTIMETER,
                Some("crates/omnia-app/assets/ui/multimeter.svg"),
            ),
            (
                UI_OSCILLOSCOPE,
                Some("crates/omnia-app/assets/ui/oscilloscope.svg"),
            ),
            (
                UI_BODE_PLOTTER,
                Some("crates/omnia-app/assets/ui/bode-plotter.svg"),
            ),
            (
                UI_CHIP_WIZARD,
                Some("crates/omnia-app/assets/ui/chip-wizard.svg"),
            ),
            (
                UI_WIRE_TOOL,
                Some("crates/omnia-app/assets/ui/wire-tool.svg"),
            ),
            (UI_AGENT, Some("crates/omnia-app/assets/ui/agent.svg")),
            (
                UI_PLACE_SOURCES,
                Some("crates/omnia-app/assets/ui/place-sources.svg"),
            ),
            (
                UI_PLACE_BASIC,
                Some("crates/omnia-app/assets/ui/place-basic.svg"),
            ),
            (
                UI_PLACE_DIODES,
                Some("crates/omnia-app/assets/ui/place-diodes.svg"),
            ),
            (
                UI_PLACE_TRANSISTORS,
                Some("crates/omnia-app/assets/ui/place-transistors.svg"),
            ),
            (
                UI_PLACE_ANALOG,
                Some("crates/omnia-app/assets/ui/place-analog.svg"),
            ),
            (
                UI_PLACE_LOGIC,
                Some("crates/omnia-app/assets/ui/place-logic.svg"),
            ),
            (
                UI_PLACE_MCU,
                Some("crates/omnia-app/assets/ui/place-mcu.svg"),
            ),
            (
                UI_PLACE_INDICATORS,
                Some("crates/omnia-app/assets/ui/place-indicators.svg"),
            ),
            (
                UI_PLACE_POWER,
                Some("crates/omnia-app/assets/ui/place-power.svg"),
            ),
            (
                UI_PLACE_MISC,
                Some("crates/omnia-app/assets/ui/place-misc.svg"),
            ),
            (
                UI_PLACE_ELECTROMECH,
                Some("crates/omnia-app/assets/ui/place-electromech.svg"),
            ),
            (
                UI_PLACE_SWITCHES,
                Some("crates/omnia-app/assets/ui/place-switches.svg"),
            ),
        ] {
            let bytes = Assets
                .load(path)
                .unwrap()
                .unwrap_or_else(|| panic!("{path}"));
            if let Some(file) = on_disk {
                assert_eq!(
                    &*bytes,
                    fs::read(root.join(file)).unwrap().as_slice(),
                    "{path}"
                );
            }
            let parsed = renderer
                .parse_svg(&bytes)
                .unwrap_or_else(|e| panic!("parse {path}: {e}"));
            for (w, h) in [(11, 11), (20, 20), (22, 22), (24, 24), (120, 34)] {
                let target = Size::new(DevicePixels(w * 2), DevicePixels(h * 2));
                let image = renderer
                    .render_parsed(&parsed, SvgSize::ExactSize(target))
                    .unwrap_or_else(|e| panic!("render {path}: {e}"));
                let raw = image.as_bytes(0).expect("frame 0 bytes");
                assert!(
                    raw.as_chunks::<4>().0.iter().any(|bgra| bgra[3] > 0),
                    "{path} rasterized to an empty image"
                );
            }
        }
        assert_eq!(Assets.list("brand").unwrap().len(), 4);
        assert_eq!(
            Assets.list("ui").unwrap(),
            [
                UI_STAR_4,
                UI_MULTIMETER,
                UI_OSCILLOSCOPE,
                UI_BODE_PLOTTER,
                UI_CHIP_WIZARD,
                UI_WIRE_TOOL,
                UI_AGENT,
                UI_GLOBAL_LABEL,
                UI_PLACE_SOURCES,
                UI_PLACE_BASIC,
                UI_PLACE_DIODES,
                UI_PLACE_TRANSISTORS,
                UI_PLACE_ANALOG,
                UI_PLACE_LOGIC,
                UI_PLACE_MCU,
                UI_PLACE_INDICATORS,
                UI_PLACE_POWER,
                UI_PLACE_MISC,
                UI_PLACE_ELECTROMECH,
                UI_PLACE_SWITCHES,
            ]
            .map(SharedString::from)
        );
        assert_eq!(Assets.load("brand/missing.svg").unwrap(), None);
    }

    /// UK4, UD17: the registry must resolve each sheet instrument to its own drawing.
    #[test]
    fn sheet_instrument_icons_match_their_embedded_glyphs() {
        for (id, path) in [
            ("window.instrument.multimeter", "ui/multimeter.svg"),
            ("window.instrument.oscilloscope", "ui/oscilloscope.svg"),
            ("window.instrument.bode_plotter", "ui/bode-plotter.svg"),
        ] {
            let icon = crate::actions::action_spec(id).unwrap().icon.unwrap();
            assert_eq!(icon_asset_path(icon).as_ref(), path);
            assert_eq!(
                icon_bytes(icon).unwrap(),
                Assets.load(path).unwrap().unwrap().as_ref()
            );
        }
    }

    #[test]
    fn svg_renderer_rasterizes_every_icon_at_shell_sizes() {
        let renderer = SvgRenderer::new(Arc::new(Assets));
        for &name in ICON_NAMES {
            let path = icon_asset_path(name);
            let bytes = Assets
                .load(&path)
                .unwrap_or_else(|e| panic!("load {path}: {e}"))
                .unwrap_or_else(|| panic!("missing embedded icon {path}"));
            let parsed = renderer
                .parse_svg(&bytes)
                .unwrap_or_else(|e| panic!("parse {name}: {e}"));
            for px_size in [16, 18, 20] {
                let target = Size::new(DevicePixels(px_size * 2), DevicePixels(px_size * 2));
                let image = renderer
                    .render_parsed(&parsed, SvgSize::ExactSize(target))
                    .unwrap_or_else(|e| panic!("render {name} at {px_size}px: {e}"));
                assert_eq!(image.size(0), target);
                let raw = image.as_bytes(0).expect("frame 0 bytes");
                assert!(
                    raw.as_chunks::<4>().0.iter().any(|bgra| bgra[3] > 0),
                    "{name} at {px_size}px rasterized to an empty image"
                );
            }
        }
    }
}
