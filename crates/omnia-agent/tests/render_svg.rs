//! Integration tests for `omnia_render_svg` (A2.4, INV6, K5-K8):
//! - Automated INV6 colour-literal scan over `crates/omnia-agent/src/render.rs`.
//! - Committed golden SVG fixture verification in both `graphite` and `gray` themes.

use std::{fs, path::Path};

use omnia_agent::{
    AgentService, Operation, Output, Request,
    schema::{ApplyArgs, EditOp, OrientName, Point, RenderSvgArgs, ThemeName},
};
use omnia_doc::{GRID_NM, Orient, Pt};

const CALLS: [&str; 4] = ["rgb", "rgba", "hsl", "hsla"];

const CSS_COLOURS: &[&str] = &[
    "aliceblue",
    "antiquewhite",
    "aqua",
    "aquamarine",
    "azure",
    "beige",
    "bisque",
    "black",
    "blanchedalmond",
    "blue",
    "blueviolet",
    "brown",
    "burlywood",
    "cadetblue",
    "chartreuse",
    "chocolate",
    "coral",
    "cornflowerblue",
    "cornsilk",
    "crimson",
    "cyan",
    "darkblue",
    "darkcyan",
    "darkgoldenrod",
    "darkgray",
    "darkgreen",
    "darkgrey",
    "darkkhaki",
    "darkmagenta",
    "darkolivegreen",
    "darkorange",
    "darkorchid",
    "darkred",
    "darksalmon",
    "darkseagreen",
    "darkslateblue",
    "darkslategray",
    "darkslategrey",
    "darkturquoise",
    "darkviolet",
    "deeppink",
    "deepskyblue",
    "dimgray",
    "dimgrey",
    "dodgerblue",
    "firebrick",
    "floralwhite",
    "forestgreen",
    "fuchsia",
    "gainsboro",
    "ghostwhite",
    "gold",
    "goldenrod",
    "gray",
    "green",
    "greenyellow",
    "grey",
    "honeydew",
    "hotpink",
    "indianred",
    "indigo",
    "ivory",
    "khaki",
    "lavender",
    "lavenderblush",
    "lawngreen",
    "lemonchiffon",
    "lightblue",
    "lightcoral",
    "lightcyan",
    "lightgoldenrodyellow",
    "lightgray",
    "lightgreen",
    "lightgrey",
    "lightpink",
    "lightsalmon",
    "lightseagreen",
    "lightskyblue",
    "lightslategray",
    "lightslategrey",
    "lightsteelblue",
    "lightyellow",
    "lime",
    "limegreen",
    "linen",
    "magenta",
    "maroon",
    "mediumaquamarine",
    "mediumblue",
    "mediumorchid",
    "mediumpurple",
    "mediumseagreen",
    "mediumslateblue",
    "mediumspringgreen",
    "mediumturquoise",
    "mediumvioletred",
    "midnightblue",
    "mintcream",
    "mistyrose",
    "moccasin",
    "navajowhite",
    "navy",
    "oldlace",
    "olive",
    "olivedrab",
    "orange",
    "orangered",
    "orchid",
    "palegoldenrod",
    "palegreen",
    "paleturquoise",
    "palevioletred",
    "papayawhip",
    "peachpuff",
    "peru",
    "pink",
    "plum",
    "powderblue",
    "purple",
    "rebeccapurple",
    "red",
    "rosybrown",
    "royalblue",
    "saddlebrown",
    "salmon",
    "sandybrown",
    "seagreen",
    "seashell",
    "sienna",
    "silver",
    "skyblue",
    "slateblue",
    "slategray",
    "slategrey",
    "snow",
    "springgreen",
    "steelblue",
    "tan",
    "teal",
    "thistle",
    "tomato",
    "turquoise",
    "violet",
    "wheat",
    "white",
    "whitesmoke",
    "yellow",
    "yellowgreen",
];

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Scans `text` for `#hex` (3/4/6/8 hex digits), `rgb`/`rgba`/`hsl`/`hsla` calls, and
/// quoted CSS named colours (excluding `"none"` and `"transparent"`).
fn colour_literals(text: &str) -> Vec<(usize, String)> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let line_of = |i: usize| text[..i].bytes().filter(|&b| b == b'\n').count() + 1;

    for i in 0..bytes.len() {
        let after_word = i > 0 && is_word(bytes[i - 1]);
        if bytes[i] == b'#' && !after_word {
            let digits = bytes[i + 1..]
                .iter()
                .take_while(|b| b.is_ascii_hexdigit())
                .count();
            let end = i + 1 + digits;
            let whole = end == bytes.len() || !is_word(bytes[end]);
            if whole && matches!(digits, 3 | 4 | 6 | 8) {
                found.push((line_of(i), text[i..end].to_owned()));
            }
        }
        if !after_word {
            for call in CALLS {
                let Some(rest) = bytes[i..].strip_prefix(call.as_bytes()) else {
                    continue;
                };
                if rest.first().is_some_and(|&b| is_word(b)) {
                    continue;
                }
                if rest.trim_ascii_start().starts_with(b"(") {
                    found.push((line_of(i), format!("{call}(")));
                }
            }
            if let Some(rest) = bytes[i..].strip_prefix(b"Rgba") {
                let trimmed = rest.trim_ascii_start();
                let is_return_ty =
                    trimmed.starts_with(b"{") && bytes[..i].trim_ascii_end().ends_with(b"->");
                if !is_return_ty && (trimmed.starts_with(b"::") || trimmed.starts_with(b"{")) {
                    found.push((line_of(i), "Rgba".to_owned()));
                }
            }
        }
    }

    // Scan string literals for CSS named colours other than `none` / `transparent`.
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let start = i + 1;
            let mut j = start;
            let mut escaped = false;
            while j < bytes.len() {
                if escaped {
                    escaped = false;
                } else if bytes[j] == b'\\' {
                    escaped = true;
                } else if bytes[j] == b'"' {
                    break;
                }
                j += 1;
            }
            if j < bytes.len() {
                let inner = &text[start..j];
                let lower = inner.to_ascii_lowercase();
                if lower != "none"
                    && lower != "transparent"
                    && CSS_COLOURS.contains(&lower.as_str())
                {
                    found.push((line_of(i), format!("\"{inner}\"")));
                }
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }

    found
}

#[test]
fn a2_4_inv6_render_rs_has_no_colour_literals() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/render.rs");
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    let hits = colour_literals(&text);
    assert!(
        hits.is_empty(),
        "INV6: colour literals found in src/render.rs; take colours from omnia-theme tokens only:\n{}",
        hits.into_iter()
            .map(|(line, lit)| format!("{}:{line}: {lit}", path.display()))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn a2_4_inv6_detector_catches_planted_literals_and_ignores_lookalikes() {
    let planted = [
        r##"let c = "#2F6FEB";"##,
        r##"let c = "#fff";"##,
        r##"let c = "#00000022";"##,
        r##"// grid is #1d1d"##,
        r#"let c = rgb(10, 20, 30);"#,
        r#"let c = rgba(10, 20, 30, 0.5);"#,
        r#"let c = hsl(120, 50%, 50%);"#,
        r#"let c = hsla (0.5, 0.5, 0.5, 1.0);"#,
        r#"let c = "red";"#,
        r#"let c = "black";"#,
        r#"let c = "White";"#,
        r#"let c = Rgba::new(1, 2, 3, 4);"#,
        r#"let c = Rgba { r: 1, g: 2, b: 3, a: 4 };"#,
    ];
    for sample in planted {
        assert_eq!(colour_literals(sample).len(), 1, "missed: {sample}");
    }

    let clean = [
        r#"#[derive(Clone)]"#,
        r##"let s = r#"text"#;"##,
        r#"let fill = "none";"#,
        r#"let bg = "transparent";"#,
        r#"fn format_rgba(c: Rgba) {}"#,
        r#"let rgb = theme.stage_ink;"#,
        r#"ThemeName::Gray"#,
    ];
    for sample in clean {
        assert!(
            colour_literals(sample).is_empty(),
            "false positive: {sample}"
        );
    }
}

fn build_golden_circuit(
    svc: &mut AgentService,
) -> (omnia_agent::SessionId, omnia_agent::schema::DocId) {
    let g = GRID_NM;
    let session = svc.open_session();
    let new_req = Request::new(Operation::New(Default::default()), None).unwrap();
    let doc_id = svc.handle(session, &new_req).doc_id().unwrap();

    let ops = vec![
        EditOp::PlacePart {
            symbol: "Resistor-IEEE-Standard".into(),
            at: Point(Pt { x: 0, y: 0 }),
            orient: OrientName(Orient::IDENTITY),
            designator: "R1".into(),
            value: "10k".into(),
        },
        EditOp::PlacePart {
            symbol: "Resistor-IEEE-Standard".into(),
            at: Point(Pt { x: 6 * g, y: 4 * g }),
            orient: OrientName(Orient::ROT_90),
            designator: "R2".into(),
            value: "10k".into(),
        },
        EditOp::PlacePart {
            symbol: "Ground-COM-General".into(),
            at: Point(Pt { x: 6 * g, y: 8 * g }),
            orient: OrientName(Orient::IDENTITY),
            designator: "GND1".into(),
            value: "".into(),
        },
        EditOp::PlacePart {
            symbol: "IC-COM-OpAmp".into(),
            at: Point(Pt {
                x: 14 * g,
                y: 2 * g,
            }),
            orient: OrientName(Orient::IDENTITY),
            designator: "U1".into(),
            value: "OPAMP".into(),
        },
        EditOp::AddWires {
            wires: vec![
                [Point(Pt { x: 2 * g, y: 0 }), Point(Pt { x: 6 * g, y: 0 })],
                [
                    Point(Pt { x: 6 * g, y: 0 }),
                    Point(Pt { x: 6 * g, y: 2 * g }),
                ],
                [Point(Pt { x: 6 * g, y: 0 }), Point(Pt { x: 9 * g, y: 0 })],
                [
                    Point(Pt { x: 6 * g, y: 6 * g }),
                    Point(Pt { x: 6 * g, y: 8 * g }),
                ],
            ],
        },
        EditOp::AddLabel {
            at: Point(Pt { x: 6 * g, y: 0 }),
            text: "VREF".into(),
        },
    ];
    let apply_req = Request::new(
        Operation::Apply(ApplyArgs {
            doc_id,
            expected_revision: 0,
            operations: ops,
            preview_id: None,
            circuit: None,
        }),
        None,
    )
    .unwrap();
    let resp = svc.handle(session, &apply_req);
    assert!(resp.outcome().is_ok(), "apply failed: {resp:?}");
    (session, doc_id)
}

#[test]
fn a2_4_golden_svg_graphite_and_gray() {
    let mut svc = AgentService::headless();
    let (session, doc_id) = build_golden_circuit(&mut svc);
    let golden_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let bless = std::env::var_os("OMNIA_BLESS_GOLDEN").is_some();

    for (theme, filename) in [
        (ThemeName::Graphite, "a2_4_graphite.svg"),
        (ThemeName::Gray, "a2_4_gray.svg"),
    ] {
        let req = Request::new(
            Operation::RenderSvg(RenderSvgArgs {
                doc_id,
                area: None,
                theme,
            }),
            None,
        )
        .unwrap();
        let resp = svc.handle(session, &req);
        let Ok(Output::RenderSvg(result)) = resp.outcome() else {
            panic!("expected RenderSvg output for {filename}");
        };
        let path = golden_dir.join(filename);
        if bless {
            fs::create_dir_all(&golden_dir).unwrap();
            fs::write(&path, &result.svg).unwrap();
        } else {
            let expected = fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("missing golden {}: {e}", path.display()));
            assert_eq!(
                result.svg,
                expected.trim_end_matches(&['\r', '\n'][..]),
                "golden SVG mismatch for {filename}"
            );
        }
    }
}
