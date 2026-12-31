use std::{fs, path::Path};

use omnia_doc::{GRID_NM, Orient, PIN_LATTICE_NM, Pt};
use omnia_symbols::{SymbolClass, SymbolLibrary};

const NM_PER_PX: i32 = GRID_NM / 20; // K3: 20 px per 2,540,000 nm grid step = 127,000 nm/px

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
}

/// Exact port of `pinAt` in `symbols.mjs` (returns placed px coordinates).
fn js_pin_at(x: f64, y: f64, size: f64, orient: Orient, px: f64, py: f64) -> [f64; 2] {
    let k = size / 150.0;
    let mut u = (if orient.is_flipped() { 150.0 - px } else { px }) - 75.0;
    let mut v = py - 75.0;
    for _ in 0..orient.quarter_turns() {
        (u, v) = (-v, u);
    }
    [x + (u + 75.0) * k, y + (v + 75.0) * k]
}

fn rasterise_svg(svg_bytes: &[u8], size_px: u32) -> resvg::tiny_skia::Pixmap {
    let tree = resvg::usvg::Tree::from_data(svg_bytes, &resvg::usvg::Options::default())
        .expect("parse SVG with usvg");
    let mut pixmap =
        resvg::tiny_skia::Pixmap::new(size_px, size_px).expect("allocate resvg pixmap");
    pixmap.fill(resvg::tiny_skia::Color::WHITE);
    let sx = size_px as f32 / tree.size().width();
    let sy = size_px as f32 / tree.size().height();
    let transform = resvg::tiny_skia::Transform::from_scale(sx, sy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    pixmap
}

fn diff_fraction(a: &resvg::tiny_skia::Pixmap, b: &resvg::tiny_skia::Pixmap) -> f64 {
    assert_eq!((a.width(), a.height()), (b.width(), b.height()));
    let total = (a.width() * a.height()) as f64;
    let mut diff = 0usize;
    for (pa, pb) in a
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.data().as_chunks::<4>().0.iter())
    {
        if pa[0].abs_diff(pb[0]) > 2
            || pa[1].abs_diff(pb[1]) > 2
            || pa[2].abs_diff(pb[2]) > 2
            || pa[3].abs_diff(pb[3]) > 2
        {
            diff += 1;
        }
    }
    diff as f64 / total
}

#[test]
fn builtin_library_has_stable_symbol_ids_and_classes() {
    let lib = SymbolLibrary::builtin();
    let expected = [
        ("Capacitor-IEEE-NonPolarized", SymbolClass::Component),
        ("Diode-COM-Standard", SymbolClass::Component),
        ("Ground-COM-General", SymbolClass::Ground),
        ("IC-COM-OpAmp", SymbolClass::Component),
        ("Resistor-IEEE-Potentiometer", SymbolClass::Component),
        ("Resistor-IEEE-Standard", SymbolClass::Component),
        ("Source-COM-AC", SymbolClass::Component),
        ("Source-COM-DC", SymbolClass::Component),
        ("Inductor-COM-Air", SymbolClass::Component),
        ("Source-COM-Square", SymbolClass::Component),
        ("Source-COM-Current", SymbolClass::Component),
        ("Source-Omnia-VCVS", SymbolClass::Component),
        ("Source-Omnia-VCCS", SymbolClass::Component),
        ("Transistor-COM-BJT-NPN", SymbolClass::Component),
        ("Transistor-COM-BJT-PNP", SymbolClass::Component),
        (
            "Transistor-COM-MOSFET-N-Enhancement",
            SymbolClass::Component,
        ),
        (
            "Transistor-COM-MOSFET-P-Enhancement",
            SymbolClass::Component,
        ),
        ("Power-Omnia-RailPos", SymbolClass::PowerRail),
        ("Power-Omnia-RailNeg", SymbolClass::PowerRail),
        ("Instrument-Omnia-XSC", SymbolClass::Instrument),
        ("Instrument-Omnia-XMM", SymbolClass::Instrument),
        ("Instrument-Omnia-XBP", SymbolClass::Instrument),
        ("Optocoupler-Omnia-NPN", SymbolClass::Component),
        ("Diode-COM-Shottky", SymbolClass::Component),
        ("Diode-COM-Zener", SymbolClass::Component),
        ("Diode-COM-LED", SymbolClass::Component),
        ("Diode-COM-Photodiode", SymbolClass::Component),
        ("Diode-COM-Varicap", SymbolClass::Component),
        ("Capacitor-IEEE-Polarized", SymbolClass::Component),
        ("Fuse-IEC", SymbolClass::Component),
        (
            "Miscellaneous-COM-Crystal_Oscillator",
            SymbolClass::Component,
        ),
        ("Resistor-IEEE-Thermistor", SymbolClass::Component),
        ("Resistor-IEEE-Photoresistor", SymbolClass::Component),
        ("Resistor-IEEE-Varistor", SymbolClass::Component),
        ("Inductor-COM-Ferrite-Bead", SymbolClass::Component),
        ("Transistor-Omnia-JFET-N", SymbolClass::Component),
        ("Transistor-Omnia-JFET-P", SymbolClass::Component),
        ("Transistor-COM-Darlington-NPN", SymbolClass::Component),
        ("Transistor-COM-Darlington-PNP", SymbolClass::Component),
        ("Transistor-COM-Phototransitor", SymbolClass::Component),
        ("IC-Omnia-Comparator", SymbolClass::Component),
        ("IC-COM-Logic-AND", SymbolClass::Component),
        ("IC-COM-Logic-OR", SymbolClass::Component),
        ("IC-COM-Logic-NAND", SymbolClass::Component),
        ("IC-COM-Logic-NOR", SymbolClass::Component),
        ("IC-COM-Logic-XOR", SymbolClass::Component),
        ("IC-COM-Logic-XNOR", SymbolClass::Component),
        ("IC-COM-Logic-Inverter", SymbolClass::Component),
        ("IC-COM-Logic-Buffer", SymbolClass::Component),
        ("IC-COM-Schmitt-Inverted", SymbolClass::Component),
        ("IC-COM-Schmitt", SymbolClass::Component),
        ("IC-COM-FlipFlop-ClockedD", SymbolClass::Component),
        ("Switch-COM-SPST", SymbolClass::Component),
        ("Switch-COM-SPDT", SymbolClass::Component),
        ("Switch-COM-Pushbutton-NO", SymbolClass::Component),
        ("Switch-COM-Pushbutton-NC", SymbolClass::Component),
        ("Relay-IEEE-SPST-NO", SymbolClass::Component),
        ("Relay-IEEE-SPDT", SymbolClass::Component),
        ("Transformer-COM-Standard", SymbolClass::Component),
        ("Transformer-COM-Center", SymbolClass::Component),
        ("Source-COM-Battery-Single", SymbolClass::Component),
        ("Source-COM-Battery-Multiple", SymbolClass::Component),
        ("Source-COM-Photovoltaic", SymbolClass::Component),
        ("Audio-COM-Buzzer", SymbolClass::Component),
        ("Audio-COM-Loudspeaker", SymbolClass::Component),
        ("Audio-IEEE-Microphone", SymbolClass::Component),
        ("Miscellaneous-COM-Lamp-Indicator", SymbolClass::Component),
        ("Regulator-Omnia-3Pin", SymbolClass::Component),
        ("IC-Omnia-Switcher", SymbolClass::Component),
        ("IC-Omnia-Timer555", SymbolClass::Component),
        ("Thyristor-Omnia-SCR", SymbolClass::Component),
        ("Thyristor-Omnia-TRIAC", SymbolClass::Component),
        ("Sensor-Omnia-3Pin", SymbolClass::Component),
        ("IC-Omnia-Driver", SymbolClass::Component),
        ("Connector-Omnia-2Pin", SymbolClass::Component),
        ("Connector-Omnia-4Pin", SymbolClass::Component),
        ("Capacitor-IEC-NonPolarized", SymbolClass::Component),
        ("Reference-Omnia-Shunt", SymbolClass::Component),
        ("Regulator-Omnia-Enable", SymbolClass::Component),
        ("Buffer-Omnia-EnableLow", SymbolClass::Component),
        ("Buffer-Omnia-EnableHigh", SymbolClass::Component),
        ("Optocoupler-Omnia-NPN-Base", SymbolClass::Component),
        ("Diode-Omnia-SeriesPair", SymbolClass::Component),
        ("IC-Omnia-DIP8", SymbolClass::Component),
        ("IC-Omnia-DIP16", SymbolClass::Component),
        ("Transistor-COM-BJT-NPN-Pkg-EBC", SymbolClass::Component),
        ("Transistor-COM-BJT-NPN-Pkg-ECB", SymbolClass::Component),
        ("Transistor-COM-BJT-NPN-Pkg-BCE", SymbolClass::Component),
        ("Transistor-COM-BJT-NPN-Pkg-BEC", SymbolClass::Component),
        ("Transistor-COM-BJT-PNP-Pkg-EBC", SymbolClass::Component),
        ("Transistor-COM-BJT-PNP-Pkg-ECB", SymbolClass::Component),
        ("Transistor-COM-BJT-PNP-Pkg-BCE", SymbolClass::Component),
        ("Transistor-COM-BJT-PNP-Pkg-BEC", SymbolClass::Component),
        (
            "Transistor-COM-MOSFET-N-Enhancement-Pkg-SGD",
            SymbolClass::Component,
        ),
        (
            "Transistor-COM-MOSFET-N-Enhancement-Pkg-GSD",
            SymbolClass::Component,
        ),
        (
            "Transistor-COM-MOSFET-N-Enhancement-Pkg-GDS",
            SymbolClass::Component,
        ),
        (
            "Transistor-COM-MOSFET-P-Enhancement-Pkg-GSD",
            SymbolClass::Component,
        ),
        (
            "Transistor-COM-MOSFET-P-Enhancement-Pkg-GDS",
            SymbolClass::Component,
        ),
        ("Transistor-Omnia-JFET-N-Pkg-DGS", SymbolClass::Component),
        (
            "Transistor-COM-Darlington-NPN-Pkg-EBC",
            SymbolClass::Component,
        ),
        (
            "Transistor-COM-Darlington-NPN-Pkg-CBE",
            SymbolClass::Component,
        ),
        ("Thyristor-Omnia-SCR-Pkg-KAG", SymbolClass::Component),
        ("Thyristor-Omnia-TRIAC-Pkg-M1GM2", SymbolClass::Component),
        ("Diode-COM-Standard-Pkg-SOT23", SymbolClass::Component),
        ("Diode-COM-Shottky-Pkg-SOT23", SymbolClass::Component),
        ("IC-COM-OpAmp-Pkg-Quad14", SymbolClass::Component),
        ("IC-COM-OpAmp-Pkg-Single8", SymbolClass::Component),
        ("IC-COM-OpAmp-Pkg-SOT23-5", SymbolClass::Component),
        ("IC-Omnia-Comparator-Pkg-Quad14", SymbolClass::Component),
        ("IC-Omnia-Comparator-Pkg-Single8", SymbolClass::Component),
        ("IC-COM-Logic-AND-Pkg-SOT23-5", SymbolClass::Component),
        ("IC-COM-Logic-OR-Pkg-SOT23-5", SymbolClass::Component),
        ("IC-COM-Logic-NAND-Pkg-SOT23-5", SymbolClass::Component),
        ("IC-COM-Logic-XOR-Pkg-SOT23-5", SymbolClass::Component),
        ("IC-COM-Logic-NOR-Pkg-CD4001", SymbolClass::Component),
        ("IC-COM-Logic-Inverter-Pkg-SOT23-5", SymbolClass::Component),
        (
            "IC-COM-FlipFlop-ClockedD-Pkg-CD4013",
            SymbolClass::Component,
        ),
        ("Buffer-Omnia-EnableLow-Pkg-SOT23-5", SymbolClass::Component),
        ("IC-Omnia-Timer555-Pkg-Dual14", SymbolClass::Component),
        ("Regulator-Omnia-3Pin-Pkg-OGI", SymbolClass::Component),
        ("Regulator-Omnia-3Pin-Pkg-GIO", SymbolClass::Component),
        ("Regulator-Omnia-3Pin-Pkg-GOI", SymbolClass::Component),
        ("Sensor-Omnia-3Pin-Pkg-VGO", SymbolClass::Component),
        ("Relay-IEEE-SPDT-Pkg-G5LE", SymbolClass::Component),
        ("Relay-IEEE-SPDT-Pkg-G2R", SymbolClass::Component),
        ("Diode-COM-Standard-Pkg-KA", SymbolClass::Component),
        ("Diode-COM-Varicap-Pkg-AK", SymbolClass::Component),
        ("Diode-COM-Photodiode-Pkg-AK", SymbolClass::Component),
    ];
    assert_eq!(lib.len(), expected.len());
    assert!(!lib.is_empty());
    assert_eq!(lib.by_name("No-Such-Symbol"), None);

    for (idx, &(name, expected_class)) in expected.iter().enumerate() {
        let id = lib
            .by_name(name)
            .unwrap_or_else(|| panic!("missing symbol {name}"));
        assert_eq!(id.index(), idx, "SymbolId changed for {name}");
        assert_eq!(id.raw(), idx as u16);
        let def = lib.get(id);
        assert_eq!(def.id, id);
        assert_eq!(def.name, name);
        assert_eq!(def.class, expected_class, "wrong SymbolClass for {name}");
    }

    let iterated: Vec<(&str, SymbolClass)> = lib.iter().map(|d| (d.name, d.class)).collect();
    assert_eq!(iterated, expected);
}

#[test]
fn write_svg_at_original_stroke_matches_source_svg_under_resvg() {
    let lib = SymbolLibrary::builtin();
    let vendor_svg_dir = workspace_root().join("vendor/electronic-symbols/SVG");
    let omnia_svg_dir = workspace_root().join("crates/omnia-symbols/svg");

    for def in lib.iter() {
        // Package variants (`<base>-Pkg-<package>`) reuse their base symbol's drawing.
        let artwork = def.name.split("-Pkg-").next().unwrap();
        let filename = format!("{artwork}.svg");
        let svg_path = {
            let vendor = vendor_svg_dir.join(&filename);
            if vendor.exists() {
                vendor
            } else {
                omnia_svg_dir.join(&filename)
            }
        };
        let source_bytes = fs::read(&svg_path).unwrap_or_else(|e| {
            panic!(
                "read source SVG for {} at {}: {e}",
                def.name,
                svg_path.display()
            )
        });

        let mut generated = Vec::new();
        def.art
            .write_svg(def.art.original_stroke_units, &mut generated);

        // Compare at the 150-unit art box resolution and at placed 100%-zoom size.
        let placed_px = (def.bounds.width() / i64::from(NM_PER_PX)) as u32;
        for raster_px in [150_u32, placed_px] {
            let source_pm = rasterise_svg(&source_bytes, raster_px);
            let gen_pm = rasterise_svg(&generated, raster_px);
            let frac = diff_fraction(&source_pm, &gen_pm);
            assert!(
                frac < 0.01,
                "{} at {raster_px}x{raster_px}: pixel diff {frac:.4} >= 0.01",
                def.name
            );
        }

        // Also verify widened strokes for far-zoom 1-device-px floor parse and render cleanly.
        let mut widened = Vec::new();
        def.art.write_svg(12.0, &mut widened);
        let widened_pm = rasterise_svg(&widened, 32);
        assert!(
            widened_pm
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[0] < 250),
            "{}: widened SVG rendered blank",
            def.name
        );
    }
}

#[test]
fn pins_land_on_k2_lattice_and_match_symbols_mjs() {
    let lib = SymbolLibrary::builtin();

    for def in lib.iter() {
        assert!(!def.pins.is_empty(), "{}: has no pins", def.name);
        for pin in def.pins {
            assert_eq!(
                pin.at.x % PIN_LATTICE_NM,
                0,
                "{} pin {} x={} off 1.27 mm lattice",
                def.name,
                pin.number,
                pin.at.x
            );
            assert_eq!(
                pin.at.y % PIN_LATTICE_NM,
                0,
                "{} pin {} y={} off 1.27 mm lattice",
                def.name,
                pin.number,
                pin.at.y
            );
            assert!(
                def.bounds.contains(pin.at),
                "{} pin {} ({:?}) outside bounds {:?}",
                def.name,
                pin.number,
                pin.at,
                def.bounds
            );
        }
    }

    // Check K7 placed sizes and exact `pinAt` correspondence for box-centered symbols.
    struct CenteredCase {
        name: &'static str,
        size_px: f64,
        pins: &'static [(&'static str, f64, f64)],
    }
    let centered_cases = [
        // PD5: LED A/K on the left, isolated NPN E/C on the right.
        CenteredCase {
            name: "Optocoupler-Omnia-NPN",
            size_px: 120.0,
            pins: &[
                ("1", 0.0, 25.0),
                ("2", 0.0, 125.0),
                ("3", 150.0, 125.0),
                ("4", 150.0, 25.0),
            ],
        },
        CenteredCase {
            name: "Resistor-IEEE-Standard",
            size_px: 80.0,
            pins: &[("1", 0.0, 75.0), ("2", 150.0, 75.0)],
        },
        CenteredCase {
            name: "Resistor-IEEE-Potentiometer",
            size_px: 80.0,
            pins: &[("1", 0.0, 75.0), ("2", 150.0, 75.0), ("3", 75.0, 150.0)],
        },
        CenteredCase {
            name: "Capacitor-IEEE-NonPolarized",
            size_px: 80.0,
            pins: &[("1", 0.0, 75.0), ("2", 150.0, 75.0)],
        },
        CenteredCase {
            name: "Diode-COM-Standard",
            size_px: 80.0,
            pins: &[("1", 0.0, 75.0), ("2", 150.0, 75.0)],
        },
        CenteredCase {
            name: "IC-COM-OpAmp",
            size_px: 180.0,
            pins: &[
                ("3", 0.0, 50.0),
                ("2", 0.0, 100.0),
                ("1", 150.0, 75.0),
                ("8", 75.0, 0.0),
                ("4", 75.0, 150.0),
            ],
        },
    ];

    let box_x = 1000.0;
    let box_y = 300.0;
    for case in centered_cases {
        let CenteredCase {
            name,
            size_px,
            pins: expected_pins,
        } = case;
        let def = lib.get(lib.by_name(name).unwrap());
        assert_eq!(def.bounds.width(), (size_px as i64) * i64::from(NM_PER_PX));
        assert_eq!(def.bounds.height(), (size_px as i64) * i64::from(NM_PER_PX));

        let center = Pt::new(
            ((box_x + size_px / 2.0) as i32) * NM_PER_PX,
            ((box_y + size_px / 2.0) as i32) * NM_PER_PX,
        )
        .unwrap();

        assert_eq!(def.pins.len(), expected_pins.len());
        for (pin, &(num, svg_x, svg_y)) in def.pins.iter().zip(expected_pins) {
            assert_eq!(pin.number, num);
            for orient in Orient::ALL {
                let world_pin = center + orient.apply(pin.at);
                let [js_x, js_y] = js_pin_at(box_x, box_y, size_px, orient, svg_x, svg_y);
                assert_eq!(world_pin.x, (js_x.round() as i32) * NM_PER_PX);
                assert_eq!(world_pin.y, (js_y.round() as i32) * NM_PER_PX);
            }
        }
    }

    // Ground is 48 px anchored by its pin (K7) so the pin stays on the K2 lattice under any Orient.
    let gnd = lib.get(lib.by_name("Ground-COM-General").unwrap());
    assert_eq!(gnd.bounds.width(), 48 * i64::from(NM_PER_PX));
    assert_eq!(gnd.bounds.height(), 48 * i64::from(NM_PER_PX));
    assert_eq!(gnd.pins.len(), 1);
    assert_eq!(gnd.pins[0].at, Pt::ZERO);
    // In build-omnia.mjs: G3 = { x: 976, y: 600, size: 48 }, pinAt(G3, 75, 0) = [1000, 600].
    let [js_gx, js_gy] = js_pin_at(976.0, 600.0, 48.0, Orient::IDENTITY, 75.0, 0.0);
    let g3_at = Pt::new(1000 * NM_PER_PX, 600 * NM_PER_PX).unwrap();
    assert_eq!(g3_at.x, (js_gx.round() as i32) * NM_PER_PX);
    assert_eq!(g3_at.y, (js_gy.round() as i32) * NM_PER_PX);
    assert_eq!(
        g3_at + gnd.bounds.min,
        Pt::new(976 * NM_PER_PX, 600 * NM_PER_PX).unwrap()
    );
    assert_eq!(
        g3_at + gnd.bounds.max,
        Pt::new(1024 * NM_PER_PX, 648 * NM_PER_PX).unwrap()
    );

    // Check Wien oscillator R3 (rot 90 at { x: 960, y: 520, size: 80 }) meets G3 at (1000, 600).
    let pot = lib.get(lib.by_name("Resistor-IEEE-Potentiometer").unwrap());
    let r3_at = Pt::new(1000 * NM_PER_PX, 560 * NM_PER_PX).unwrap();
    assert_eq!(
        r3_at + Orient::ROT_90.apply(pot.pins[0].at),
        Pt::new(1000 * NM_PER_PX, 520 * NM_PER_PX).unwrap()
    );
    assert_eq!(
        r3_at + Orient::ROT_90.apply(pot.pins[1].at),
        g3_at + Orient::IDENTITY.apply(gnd.pins[0].at)
    );
    assert_eq!(
        r3_at + Orient::ROT_90.apply(pot.pins[2].at),
        Pt::new(960 * NM_PER_PX, 560 * NM_PER_PX).unwrap()
    );
}
