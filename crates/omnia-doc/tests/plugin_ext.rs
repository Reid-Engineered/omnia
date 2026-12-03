//! Integration and property tests for `E2.1`: `DocExt`, `Command::PluginPatch`,
//! RON `version: 4`, `EK2`/`EK6`/`EK7`, `EQ2`/`EQ3`, `EINV2`–`EINV5`, `EINV9`, `EINV12`,
//! `ETC-patch-atomic`, `ETC-patch-offline-undo`, `ETC-ext-missing-plugin`, and
//! `PTC-version-refuse` (doc half).

use std::{io, process::Command as ProcessCommand, sync::Arc};

use omnia_doc::{
    Command, CommandError, Doc, EmbeddedParamSpec, EmbeddedPartDef, EmbeddedPin,
    EmbeddedSimBinding, ExtEntry, ExtOp, ExtPayload, ExtTarget, FiniteF64, GRID_NM, ItemId, Label,
    MAX_EXT_NAMESPACE_BYTES, MAX_EXT_NAMESPACES, MAX_EXT_TOTAL_BYTES, Orient, ParamKind,
    ParamValue, Params, Part, PartId, PinRole, PlaceDef, PluginNamespace, PrimitiveKind, Pt, Rect,
    SHEET_LIMIT_NM, SymbolId, TextField, UnsupportedVersionError, Wire, WireId, parse_value,
    prefs::FollowPolicy,
};
use proptest::prelude::*;

fn proptest_cfg(default_cases: u32) -> ProptestConfig {
    let mut cfg = ProptestConfig::default();
    if std::env::var_os("PROPTEST_CASES").is_none() {
        cfg.cases = default_cases;
    } else {
        cfg.cases = cfg.cases.max(default_cases);
    }
    cfg
}

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect::from_points(Pt { x: x0, y: y0 }, Pt { x: x1, y: y1 }).unwrap()
}

fn ns(text: &str) -> PluginNamespace {
    PluginNamespace::parse(text).unwrap()
}

fn text_entry(ver: u32, text: &str) -> ExtEntry {
    ExtEntry {
        schema_version: ver,
        payload: ExtPayload::Text(Arc::from(text)),
    }
}

fn bytes_entry(ver: u32, bytes: &[u8]) -> ExtEntry {
    ExtEntry {
        schema_version: ver,
        payload: ExtPayload::Bytes(Arc::from(bytes)),
    }
}

fn place_unmodelled(x: i32, y: i32, designator: &str) -> Command {
    Command::PlacePart {
        part: Part {
            symbol: SymbolId(0),
            at: Pt { x, y },
            orient: Orient::IDENTITY,
            designator: designator.into(),
            value: "10k".into(),
        },
        local_pins: vec![Pt { x: -GRID_NM, y: 0 }, Pt { x: GRID_NM, y: 0 }],
        local_bounds: rect(-GRID_NM, -GRID_NM / 2, GRID_NM, GRID_NM / 2),
        def: PlaceDef::Unmodelled,
        params: Params::new(),
    }
}

fn resistor_def(designator_prefix: &str, default_val: &str) -> EmbeddedPartDef {
    let f = |v: f64| FiniteF64::new(v).unwrap();
    let real = |raw: &str| ParamValue::Real {
        raw: raw.into(),
        value: parse_value(raw, Some("ohm")).unwrap(),
    };
    EmbeddedPartDef {
        source_id: "builtin:resistor".into(),
        content_hash: Some([0x11; 32]),
        name: "Resistor".into(),
        category: "Passives".into(),
        description: "Test resistor".into(),
        designator_prefix: designator_prefix.into(),
        symbol: SymbolId(0),
        local_pins: vec![Pt { x: -GRID_NM, y: 0 }, Pt { x: GRID_NM, y: 0 }],
        local_bounds: rect(-GRID_NM, -GRID_NM / 2, GRID_NM, GRID_NM / 2),
        pins: vec![
            EmbeddedPin {
                number: "1".into(),
                name: "a".into(),
                role: PinRole::Passive,
            },
            EmbeddedPin {
                number: "2".into(),
                name: "b".into(),
                role: PinRole::Passive,
            },
        ],
        params: vec![EmbeddedParamSpec {
            name: "resistance".into(),
            label: "Resistance".into(),
            kind: ParamKind::Real {
                unit: Some("ohm".into()),
                min: Some(f(1e-6)),
                max: Some(f(1e12)),
            },
            default: real(default_val),
            optional: false,
        }],
        primary_param: Some("resistance".into()),
        sim: EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::Resistor,
            terminals: vec![0, 1],
        },
    }
}

fn detach_policy() -> FollowPolicy {
    FollowPolicy::new(false, 10, false).unwrap()
}

fn assert_no_orphaned_ext(doc: &Doc) {
    let mut part_ids: Vec<_> = doc.parts().map(|(id, _)| ItemId::Part(id)).collect();
    let mut wire_ids: Vec<_> = doc.wires().map(|(id, _)| ItemId::Wire(id)).collect();
    let mut label_ids: Vec<_> = doc.labels().map(|(id, _)| ItemId::Label(id)).collect();
    part_ids.sort();
    wire_ids.sort();
    label_ids.sort();

    let namespaces: Vec<String> = doc.doc_ext_namespaces().map(str::to_owned).collect();
    let mut sorted_namespaces = namespaces.clone();
    sorted_namespaces.sort();
    sorted_namespaces.dedup();
    assert_eq!(namespaces, sorted_namespaces, "EINV9: sorted namespaces");

    for ns_name in &namespaces {
        let has_doc = doc.doc_ext(ns_name).is_some();
        let mut item_count = 0usize;
        for (item, _) in doc.ext().item_entries(ns_name) {
            item_count += 1;
            let live = match item {
                ItemId::Part(_) => part_ids.binary_search(&item).is_ok(),
                ItemId::Wire(_) => wire_ids.binary_search(&item).is_ok(),
                ItemId::Label(_) => label_ids.binary_search(&item).is_ok(),
            };
            assert!(live, "EINV12: orphaned ext on dead item {item:?}");
        }
        assert!(
            has_doc || item_count > 0,
            "empty namespace {ns_name} must be pruned"
        );
    }
}

#[test]
fn einv2_omnia_doc_has_no_plugin_runtime_dependencies() {
    let output = ProcessCommand::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "tree",
            "--locked",
            "--offline",
            "--all-features",
            "--target",
            "all",
            "--edges",
            "normal,build,dev",
            "--prefix",
            "none",
            "--format",
            "{p}",
            "-p",
            "omnia-doc",
        ])
        .output()
        .expect("run cargo tree for EINV2");
    assert!(
        output.status.success(),
        "cargo tree failed for omnia-doc: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let forbidden = [
        "omnia-plugin",
        "omnia-plugin-wasm",
        "omnia-plugin-ipc",
        "omnia-plugin-sdk",
        "wasmtime",
        "wasmtime-wasi",
        "toml",
        "zip",
        "sha2",
        "gpui",
        "gpui_platform",
        "omnia-canvas",
        "omnia-app",
    ];
    for name in String::from_utf8(output.stdout)
        .expect("UTF-8 cargo tree output")
        .lines()
        .filter_map(|line| line.split_whitespace().next())
    {
        assert!(
            !name.starts_with("omnia-plugin")
                && !name.starts_with("wasmtime")
                && !name.starts_with("gpui")
                && !forbidden.contains(&name),
            "EINV2 violated: omnia-doc depends on {name}"
        );
    }
}

#[test]
fn ek2_plugin_namespace_grammar_and_reserved() {
    for valid in [
        "a.b",
        "org.example.layout",
        "example.omnia.bom-csv",
        "a1.b2.c3.d4.e5.f6",
        "omnia.internal",
        "org.omnia.workbench",
    ] {
        let parsed = PluginNamespace::parse(valid).unwrap();
        assert_eq!(parsed.as_str(), valid);
    }
    assert!(ns("omnia.internal").is_reserved());
    assert!(ns("org.omnia.workbench").is_reserved());
    assert!(!ns("example.omnia.bom-csv").is_reserved());
    assert!(!ns("org.example.layout").is_reserved());

    // Exact length boundaries: 3 and 128 accepted; 2 and 129 refused.
    assert!(PluginNamespace::parse("a.b").is_ok());
    let seg32 = "a".repeat(32);
    let len128 = format!("{seg32}.{seg32}.{seg32}.{}", "a".repeat(29));
    assert_eq!(len128.len(), 128);
    assert!(PluginNamespace::parse(&len128).is_ok());

    let len129 = format!("{seg32}.{seg32}.{seg32}.{}", "a".repeat(30));
    assert_eq!(len129.len(), 129);
    assert_eq!(
        PluginNamespace::parse(&len129),
        Err(CommandError::InvalidPluginNamespace)
    );

    let seg33 = format!("{}.b", "a".repeat(33));
    for invalid in [
        "",
        "a",
        "a.",
        ".a",
        "a..b",
        "a.b.c.d.e.f.g", // 7 segments
        "1a.b",          // leading digit
        "-a.b",          // leading hyphen
        "A.b",           // uppercase
        "a.b_c",         // underscore
        "a.b/c",         // slash
        "a.é",           // non-ASCII
        &seg33,          // 33-char segment
    ] {
        assert_eq!(
            PluginNamespace::parse(invalid),
            Err(CommandError::InvalidPluginNamespace),
            "expected InvalidPluginNamespace for {invalid:?}"
        );
    }
}

#[test]
fn ek6_caps_enforced_on_patch_and_load() {
    // 1. Max 32 distinct namespaces per document; 33rd refused without mutating Doc.
    let mut doc = Doc::new();
    for i in 0..MAX_EXT_NAMESPACES {
        let namespace = ns(&format!("org.example.ns{i}"));
        doc.apply(Command::PluginPatch {
            namespace,
            label: "seed".into(),
            schematic_ops: Vec::new(),
            ext_ops: vec![ExtOp::SetDoc(text_entry(1, "x"))],
        })
        .unwrap();
    }
    assert_eq!(doc.ext().namespace_count(), MAX_EXT_NAMESPACES);
    let before = doc.fork();
    let err = doc
        .apply(Command::PluginPatch {
            namespace: ns("org.example.ns32"),
            label: "overflow".into(),
            schematic_ops: vec![place_unmodelled(0, 0, "R1")],
            ext_ops: vec![ExtOp::SetDoc(text_entry(1, "x"))],
        })
        .unwrap_err();
    assert_eq!(err, CommandError::ExtLimitExceeded);
    assert_eq!(doc, before);

    // 2. Per-namespace 256 KiB cap (exact boundary acceptance + 1-byte overflow refusal).
    let mut single = Doc::new();
    let probe_ns = ns("org.example.cap");
    single
        .apply(Command::PluginPatch {
            namespace: probe_ns.clone(),
            label: "probe".into(),
            schematic_ops: Vec::new(),
            ext_ops: vec![ExtOp::SetDoc(text_entry(1, ""))],
        })
        .unwrap();
    let base_len = single.ext().namespace_serialized_bytes(probe_ns.as_str());
    let fill_len = MAX_EXT_NAMESPACE_BYTES - base_len;
    let exact_text = "a".repeat(fill_len);
    single
        .apply(Command::PluginPatch {
            namespace: probe_ns.clone(),
            label: "exact".into(),
            schematic_ops: Vec::new(),
            ext_ops: vec![ExtOp::SetDoc(text_entry(1, &exact_text))],
        })
        .unwrap();
    assert_eq!(
        single.ext().namespace_serialized_bytes(probe_ns.as_str()),
        MAX_EXT_NAMESPACE_BYTES
    );

    let before_single = single.fork();
    let over_text = "a".repeat(fill_len + 1);
    let err = single
        .apply(Command::PluginPatch {
            namespace: probe_ns.clone(),
            label: "over".into(),
            schematic_ops: vec![place_unmodelled(0, 0, "R1")],
            ext_ops: vec![ExtOp::SetDoc(text_entry(1, &over_text))],
        })
        .unwrap_err();
    assert_eq!(err, CommandError::ExtLimitExceeded);
    assert_eq!(single, before_single);

    // Raw Bytes entry > 256 KiB also refused before touching schematic_ops.
    let err = single
        .apply(Command::PluginPatch {
            namespace: probe_ns,
            label: "over bytes".into(),
            schematic_ops: vec![place_unmodelled(0, 0, "R2")],
            ext_ops: vec![ExtOp::SetDoc(bytes_entry(1, &vec![0x5a; 200_000]))],
        })
        .unwrap_err();
    assert_eq!(err, CommandError::ExtLimitExceeded);
    assert_eq!(single, before_single);

    // 3. Document-wide 1 MiB cap across multiple namespaces.
    let mut total_doc = Doc::new();
    let mut idx = 0usize;
    loop {
        let candidate_ns = ns(&format!("org.example.chunk{idx}"));
        let payload = "b".repeat(200_000);
        match total_doc.apply(Command::PluginPatch {
            namespace: candidate_ns,
            label: "chunk".into(),
            schematic_ops: vec![place_unmodelled((idx as i32) * GRID_NM, 0, "R1")],
            ext_ops: vec![ExtOp::SetDoc(text_entry(1, &payload))],
        }) {
            Ok(_) => {
                assert!(total_doc.ext().serialized_bytes() <= MAX_EXT_TOTAL_BYTES);
                idx += 1;
            }
            Err(CommandError::ExtLimitExceeded) => break,
            Err(other) => panic!("unexpected error: {other}"),
        }
    }
    assert_eq!(idx, 5, "5 * ~200 KiB fits under 1 MiB, 6th overflows");

    // 4. Doc::load enforces the same 32-namespace, 256 KiB per-ns and 1 MiB total caps.
    let saved = total_doc.save_to_bytes().unwrap();
    assert_eq!(Doc::load(saved.as_slice()).unwrap(), total_doc);

    let big_b64 = "AAAA".repeat((MAX_EXT_NAMESPACE_BYTES / 4) + 100);
    let ron_over_ns = format!(
        "(version:4,revision:0,part_defs:[],parts:[],wires:[],labels:[],ext:{{\"org.example.big\":(doc:Some((schema_version:1,payload:Bytes(\"{big_b64}\"))),items:{{}})}})"
    );
    assert_eq!(
        Doc::load(ron_over_ns.as_bytes()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );

    let mut ron_33_entries = String::new();
    for i in 0..=MAX_EXT_NAMESPACES {
        if i > 0 {
            ron_33_entries.push(',');
        }
        ron_33_entries.push_str(&format!(
            "\"org.example.n{i}\":(doc:Some((schema_version:1,payload:Text(\"x\"))),items:{{}})"
        ));
    }
    let ron_33 = format!(
        "(version:4,revision:0,part_defs:[],parts:[],wires:[],labels:[],ext:{{{ron_33_entries}}})"
    );
    assert_eq!(
        Doc::load(ron_33.as_bytes()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );

    // Total > 1 MiB crafted across 5 valid <256 KiB namespaces.
    let chunk_text = "c".repeat(230_000);
    let mut ron_over_total = String::new();
    for i in 0..5 {
        if i > 0 {
            ron_over_total.push(',');
        }
        ron_over_total.push_str(&format!(
            "\"org.example.t{i}\":(doc:Some((schema_version:1,payload:Text(\"{chunk_text}\"))),items:{{}})"
        ));
    }
    let ron_total = format!(
        "(version:4,revision:0,part_defs:[],parts:[],wires:[],labels:[],ext:{{{ron_over_total}}})"
    );
    assert_eq!(
        Doc::load(ron_total.as_bytes()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn eq2_base64_roundtrip_and_strict_canonical_decode() {
    // Empty, 1/2/3/4 bytes, and all 256 byte values round-trip identically through RON v4.
    let all_bytes: Vec<u8> = (0..=255).collect();
    for sample in [
        &[][..],
        &[0x00],
        &[0xff],
        &[0x01, 0x02],
        &[0x01, 0x02, 0x03],
        &[0x01, 0x02, 0x03, 0x04],
        all_bytes.as_slice(),
    ] {
        let mut doc = Doc::new();
        doc.apply(Command::PluginPatch {
            namespace: ns("org.example.bin"),
            label: "bin".into(),
            schematic_ops: Vec::new(),
            ext_ops: vec![ExtOp::SetDoc(bytes_entry(7, sample))],
        })
        .unwrap();
        let saved = doc.save_to_bytes().unwrap();
        let loaded = Doc::load(saved.as_slice()).unwrap();
        assert_eq!(loaded, doc);
        assert_eq!(
            loaded.doc_ext("org.example.bin"),
            Some(&bytes_entry(7, sample))
        );
    }

    // Strict canonical RFC 4648 decode rejects bad length, non-canonical pad bits, mid '=',
    // whitespace, and non-alphabet chars.
    for bad_b64 in [
        "AA",       // unpadded / bad length
        "AAA",      // unpadded / bad length
        "AB==",     // non-canonical padding bits (low 4 bits != 0)
        "AAB=",     // non-canonical padding bits (low 2 bits != 0)
        "AA=A",     // '=' before end
        "AA==AA==", // '=' inside stream
        "====",     // invalid padding
        "A===",     // invalid padding
        "AA =\n",   // whitespace
        "AA-_",     // URL-safe base64 rejected
    ] {
        let ron = format!(
            "(version:4,revision:0,part_defs:[],parts:[],wires:[],labels:[],ext:{{\"org.example.bin\":(doc:Some((schema_version:1,payload:Bytes(\"{bad_b64}\"))),items:{{}})}})"
        );
        assert_eq!(
            Doc::load(ron.as_bytes()).unwrap_err().kind(),
            io::ErrorKind::InvalidData,
            "expected refusal for base64 {bad_b64:?}"
        );
    }
}

#[test]
fn eq3_version_selection_and_golden_compat() {
    // Empty ext writes v3 (`EQ3`).
    let mut doc = Doc::new();
    let v3_bytes = doc.save_to_bytes().unwrap();
    let v3_str = std::str::from_utf8(&v3_bytes).unwrap();
    assert!(v3_str.contains("version: 3"));
    assert!(!v3_str.contains("ext:"));

    // Non-empty ext writes v4 (`EK7`, `EQ3`).
    doc.apply(Command::PluginPatch {
        namespace: ns("org.example.meta"),
        label: "add ext".into(),
        schematic_ops: Vec::new(),
        ext_ops: vec![ExtOp::SetDoc(text_entry(1, "hello"))],
    })
    .unwrap();
    let v4_bytes = doc.save_to_bytes().unwrap();
    let v4_str = std::str::from_utf8(&v4_bytes).unwrap();
    assert!(v4_str.contains("version: 4"));
    assert!(v4_str.contains("ext:"));
    assert_eq!(Doc::load(v4_bytes.as_slice()).unwrap(), doc);

    // Clearing ext returns Doc::save to v3 (`EQ3`).
    doc.apply(Command::PluginPatch {
        namespace: ns("org.example.meta"),
        label: "clear ext".into(),
        schematic_ops: Vec::new(),
        ext_ops: vec![ExtOp::RemoveDoc],
    })
    .unwrap();
    assert!(doc.ext().is_empty());
    let back_to_v3 = doc.save_to_bytes().unwrap();
    assert!(
        std::str::from_utf8(&back_to_v3)
            .unwrap()
            .contains("version: 3")
    );

    // v4 with `ext: {}` loads cleanly and saves as v3 (`EQ3`).
    let empty_v4 = "(version:4,revision:5,part_defs:[],parts:[],wires:[],labels:[],ext:{})";
    let loaded_empty_v4 = Doc::load(empty_v4.as_bytes()).unwrap();
    assert_eq!(loaded_empty_v4.revision(), 5);
    assert!(loaded_empty_v4.ext().is_empty());
    assert!(
        std::str::from_utf8(&loaded_empty_v4.save_to_bytes().unwrap())
            .unwrap()
            .contains("version: 3")
    );

    // Existing v2 golden sheets load unchanged and save as v3 (`PTC-v2-compat`, `EQ3`).
    for golden in [
        include_str!("../../../tests/golden/inverting-amp.ron"),
        include_str!("../../../tests/golden/wien-oscillator.ron"),
    ] {
        let gdoc = Doc::load(golden.as_bytes()).unwrap();
        let saved = gdoc.save_to_bytes().unwrap();
        assert!(std::str::from_utf8(&saved).unwrap().contains("version: 3"));
        assert_eq!(Doc::load(saved.as_slice()).unwrap(), gdoc);
    }

    // `PTC-version-refuse` (doc half): v1 and v5+ return `UnsupportedVersionError`.
    for (ver, text) in [
        (1u32, "(version:1,parts:[],wires:[],labels:[])"),
        (
            5u32,
            "(version:5,revision:0,part_defs:[],parts:[],wires:[],labels:[],ext:{})",
        ),
        (
            99u32,
            "(revision:0,version:99,part_defs:[],parts:[],wires:[],labels:[],ext:{})",
        ),
    ] {
        let err = Doc::load(text.as_bytes()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let typed = err
            .get_ref()
            .and_then(|e| e.downcast_ref::<UnsupportedVersionError>());
        assert_eq!(typed, Some(&UnsupportedVersionError { version: ver }));
    }
}

#[test]
fn etc_patch_atomic_and_einv3() {
    let mut doc = Doc::new();
    doc.apply(place_unmodelled(0, 0, "R0")).unwrap();
    let existing_part = ItemId::Part(PartId(0));
    doc.apply(Command::PluginPatch {
        namespace: ns("org.example.seed"),
        label: "seed".into(),
        schematic_ops: Vec::new(),
        ext_ops: vec![ExtOp::SetItem {
            target: ExtTarget::Existing(existing_part),
            entry: text_entry(1, "keep"),
        }],
    })
    .unwrap();
    let before = doc.fork();
    let rev_before = doc.revision();
    let cursor_before = doc.history_cursor();

    // Exact `ETC-patch-atomic`: 3 parts, 2 wires, doc ext, and 1 invalid out-of-bounds wire.
    let oob_wire = Wire {
        a: Pt {
            x: SHEET_LIMIT_NM,
            y: 0,
        },
        b: Pt {
            x: SHEET_LIMIT_NM + GRID_NM,
            y: 0,
        },
    };
    let err = doc
        .apply(Command::PluginPatch {
            namespace: ns("org.example.tool"),
            label: "Atomic fail".into(),
            schematic_ops: vec![
                place_unmodelled(2 * GRID_NM, 0, "R1"),
                place_unmodelled(4 * GRID_NM, 0, "R2"),
                place_unmodelled(6 * GRID_NM, 0, "R3"),
                Command::AddWires(vec![
                    Wire {
                        a: Pt { x: 0, y: GRID_NM },
                        b: Pt {
                            x: GRID_NM,
                            y: GRID_NM,
                        },
                    },
                    Wire {
                        a: Pt {
                            x: GRID_NM,
                            y: GRID_NM,
                        },
                        b: Pt {
                            x: 2 * GRID_NM,
                            y: GRID_NM,
                        },
                    },
                    oob_wire,
                ]),
            ],
            ext_ops: vec![ExtOp::SetDoc(text_entry(1, "never"))],
        })
        .unwrap_err();
    assert_eq!(err, CommandError::OutOfBounds);
    assert_eq!(doc, before);
    assert_eq!(doc.revision(), rev_before);
    assert_eq!(doc.history_cursor(), cursor_before);
    assert_eq!(doc.part_count(), 1);
    assert_eq!(doc.wires().count(), 0);
    assert_eq!(doc.doc_ext("org.example.tool"), None);

    // Failure during `ext_ops` rolls back earlier `schematic_ops` (including Delete of part
    // carrying `ext`, and newly embedded part defs).
    let def = Arc::new(resistor_def("R", "10k"));
    let err = doc
        .apply(Command::PluginPatch {
            namespace: ns("org.example.tool"),
            label: "Ext fail rollback".into(),
            schematic_ops: vec![
                Command::Delete {
                    items: vec![existing_part],
                    with_wires: false,
                },
                Command::PlacePart {
                    part: Part {
                        symbol: def.symbol,
                        at: Pt {
                            x: 0,
                            y: 4 * GRID_NM,
                        },
                        orient: Orient::IDENTITY,
                        designator: "R9".into(),
                        value: "10k".into(),
                    },
                    local_pins: def.local_pins.clone(),
                    local_bounds: def.local_bounds,
                    def: PlaceDef::Embed(Arc::clone(&def)),
                    params: Params::new(),
                },
            ],
            ext_ops: vec![ExtOp::SetItem {
                target: ExtTarget::Existing(existing_part), // deleted by schematic_ops[0]!
                entry: text_entry(1, "boom"),
            }],
        })
        .unwrap_err();
    assert_eq!(err, CommandError::InvalidExtTarget);
    assert_eq!(doc, before);
    assert_eq!(doc.revision(), rev_before);
    assert_eq!(
        doc.item_ext(existing_part, "org.example.seed"),
        Some(&text_entry(1, "keep"))
    );

    // Nested `PluginPatch` forbidden directly, inside Batch in schematic_ops, and inside top-level Batch.
    let nested_direct = Command::PluginPatch {
        namespace: ns("org.example.outer"),
        label: "outer".into(),
        schematic_ops: vec![Command::PluginPatch {
            namespace: ns("org.example.inner"),
            label: "inner".into(),
            schematic_ops: Vec::new(),
            ext_ops: Vec::new(),
        }],
        ext_ops: Vec::new(),
    };
    assert_eq!(
        doc.apply(nested_direct),
        Err(CommandError::NestedPluginPatch)
    );
    assert_eq!(doc, before);

    let nested_via_batch = Command::PluginPatch {
        namespace: ns("org.example.outer"),
        label: "outer".into(),
        schematic_ops: vec![Command::Batch(vec![Command::PluginPatch {
            namespace: ns("org.example.inner"),
            label: "inner".into(),
            schematic_ops: Vec::new(),
            ext_ops: Vec::new(),
        }])],
        ext_ops: Vec::new(),
    };
    assert_eq!(
        doc.apply(nested_via_batch),
        Err(CommandError::NestedPluginPatch)
    );
    assert_eq!(doc, before);

    let top_batch_nesting = Command::Batch(vec![Command::PluginPatch {
        namespace: ns("org.example.inner"),
        label: "inner".into(),
        schematic_ops: Vec::new(),
        ext_ops: Vec::new(),
    }]);
    assert_eq!(
        doc.apply(top_batch_nesting),
        Err(CommandError::NestedPluginPatch)
    );
    assert_eq!(doc, before);
}

#[test]
fn etc_patch_offline_undo_and_einv5() {
    let mut doc = Doc::new();
    let patch_ns = ns("example.omnia.ladder-gen");

    // Exact `ETC-patch-offline-undo`: place a part, attach item ext via `Created { op_index: 0 }`,
    // and set doc ext; then undo/redo cleanly in `omnia-doc` with zero plugin runtime.
    let c1 = doc
        .apply(Command::PluginPatch {
            namespace: patch_ns.clone(),
            label: "Generate Ladder".into(),
            schematic_ops: vec![place_unmodelled(0, 0, "R1")],
            ext_ops: vec![
                ExtOp::SetItem {
                    target: ExtTarget::Created { op_index: 0 },
                    entry: text_entry(1, "rung=0"),
                },
                ExtOp::SetDoc(bytes_entry(2, &[1, 2, 3, 4])),
            ],
        })
        .unwrap();
    let p0 = ItemId::Part(PartId(0));
    assert_eq!(c1.added, vec![p0]);
    assert!(c1.ext_changed);
    assert_eq!(doc.undo_label(), Some("Generate Ladder"));
    assert_eq!(doc.redo_label(), None);
    assert_eq!(
        doc.item_ext(p0, patch_ns.as_str()),
        Some(&text_entry(1, "rung=0"))
    );
    assert_eq!(
        doc.doc_ext(patch_ns.as_str()),
        Some(&bytes_entry(2, &[1, 2, 3, 4]))
    );

    let after_apply = doc.fork();
    let u1 = doc.undo().unwrap();
    assert!(u1.ext_changed);
    assert_eq!(u1.removed, vec![p0]);
    assert_eq!(doc.part_count(), 0);
    assert!(doc.ext().is_empty());
    assert_eq!(doc.undo_label(), None);
    assert_eq!(doc.redo_label(), Some("Generate Ladder"));

    let r1 = doc.redo().unwrap();
    assert!(r1.ext_changed);
    assert_eq!(r1.added, vec![p0]);
    assert!(doc.content_eq(&after_apply));
    assert_eq!(doc.undo_label(), Some("Generate Ladder"));

    // `ext`-only `PluginPatch` advances revision by 1 with `dirty == None`, `ext_changed == true`,
    // and empty schematic delta lists (`ED6`).
    let rev_before = doc.revision();
    let ext_only = doc
        .apply(Command::PluginPatch {
            namespace: patch_ns.clone(),
            label: "Update Metadata".into(),
            schematic_ops: Vec::new(),
            ext_ops: vec![ExtOp::SetDoc(text_entry(3, "v3"))],
        })
        .unwrap();
    assert_eq!(doc.revision(), rev_before + 1);
    assert_eq!(ext_only.dirty, None);
    assert!(ext_only.ext_changed);
    assert!(ext_only.added.is_empty());
    assert!(ext_only.removed.is_empty());
    assert!(ext_only.modified.is_empty());
    assert!(ext_only.edited_parts.is_empty());
    assert!(ext_only.modified_wires.is_empty());
    assert!(ext_only.modified_labels.is_empty());
    assert!(!ext_only.nets_changed);
    assert!(ext_only.net_delta.is_empty());
    assert_eq!(doc.undo_label(), Some("Update Metadata"));

    // Validated no-op `PluginPatch` (setting identical ext / removing absent entry) changes nothing
    // and preserves redo stack when present.
    let cursor_before_noop = doc.history_cursor();
    let rev_before_noop = doc.revision();
    let noop = doc
        .apply(Command::PluginPatch {
            namespace: patch_ns.clone(),
            label: "Noop".into(),
            schematic_ops: Vec::new(),
            ext_ops: vec![ExtOp::SetDoc(text_entry(3, "v3"))],
        })
        .unwrap();
    assert_eq!(noop.dirty, None);
    assert!(!noop.ext_changed);
    assert_eq!(doc.revision(), rev_before_noop);
    assert_eq!(doc.history_cursor(), cursor_before_noop);

    // Undo and redo the `ext`-only patch cleanly (`EINV5`).
    let u_ext = doc.undo().unwrap();
    assert_eq!(u_ext.dirty, None);
    assert!(u_ext.ext_changed);
    assert_eq!(
        doc.doc_ext(patch_ns.as_str()),
        Some(&bytes_entry(2, &[1, 2, 3, 4]))
    );
    let r_ext = doc.redo().unwrap();
    assert_eq!(r_ext.dirty, None);
    assert!(r_ext.ext_changed);
    assert_eq!(doc.doc_ext(patch_ns.as_str()), Some(&text_entry(3, "v3")));

    // `ExtTarget::Created` also supports `AddLabel`, single-wire `AddWires`, and 1-item `Paste`.
    let clip = doc.copy(&[p0]);
    assert_eq!(clip.item_count(), 1);
    let c_targets = doc
        .apply(Command::PluginPatch {
            namespace: patch_ns.clone(),
            label: "Create multi targets".into(),
            schematic_ops: vec![
                Command::AddLabel(Label {
                    at: Pt { x: 0, y: GRID_NM },
                    text: "NET1".into(),
                }),
                Command::AddWires(vec![Wire {
                    a: Pt {
                        x: 0,
                        y: 2 * GRID_NM,
                    },
                    b: Pt {
                        x: GRID_NM,
                        y: 2 * GRID_NM,
                    },
                }]),
                Command::Paste {
                    clip,
                    at: Pt {
                        x: 4 * GRID_NM,
                        y: 0,
                    },
                },
            ],
            ext_ops: vec![
                ExtOp::SetItem {
                    target: ExtTarget::Created { op_index: 0 },
                    entry: text_entry(1, "lbl"),
                },
                ExtOp::SetItem {
                    target: ExtTarget::Created { op_index: 1 },
                    entry: text_entry(1, "wire"),
                },
                ExtOp::SetItem {
                    target: ExtTarget::Created { op_index: 2 },
                    entry: text_entry(1, "pasted"),
                },
            ],
        })
        .unwrap();
    assert_eq!(c_targets.added.len(), 3);
    for added_item in c_targets.added {
        assert!(doc.item_ext(added_item, patch_ns.as_str()).is_some());
    }
    doc.undo().unwrap();
    doc.redo().unwrap();

    // Ambiguous / non-creating `Created { op_index }` targets are refused atomically.
    let before_invalid = doc.fork();
    for bad_op in [
        // Out-of-range op_index
        ExtTarget::Created { op_index: 9 },
        // Move creates no item
        ExtTarget::Created { op_index: 0 },
    ] {
        let err = doc
            .apply(Command::PluginPatch {
                namespace: patch_ns.clone(),
                label: "bad".into(),
                schematic_ops: vec![Command::Move {
                    items: vec![p0],
                    delta: Pt { x: GRID_NM, y: 0 },
                    follow: detach_policy(),
                }],
                ext_ops: vec![ExtOp::SetItem {
                    target: bad_op,
                    entry: text_entry(1, "x"),
                }],
            })
            .unwrap_err();
        assert_eq!(err, CommandError::InvalidExtTarget);
        assert_eq!(doc, before_invalid);
    }
    // Multi-wire AddWires is ambiguous for `Created`.
    let err = doc
        .apply(Command::PluginPatch {
            namespace: patch_ns.clone(),
            label: "two wires".into(),
            schematic_ops: vec![Command::AddWires(vec![
                Wire {
                    a: Pt {
                        x: 0,
                        y: 5 * GRID_NM,
                    },
                    b: Pt {
                        x: GRID_NM,
                        y: 5 * GRID_NM,
                    },
                },
                Wire {
                    a: Pt {
                        x: 0,
                        y: 6 * GRID_NM,
                    },
                    b: Pt {
                        x: GRID_NM,
                        y: 6 * GRID_NM,
                    },
                },
            ])],
            ext_ops: vec![ExtOp::SetItem {
                target: ExtTarget::Created { op_index: 0 },
                entry: text_entry(1, "ambig"),
            }],
        })
        .unwrap_err();
    assert_eq!(err, CommandError::InvalidExtTarget);
    assert_eq!(doc, before_invalid);

    // Command::Batch is refused as an `ExtTarget::Created` source even with one PlacePart.
    let err = doc
        .apply(Command::PluginPatch {
            namespace: patch_ns,
            label: "batch".into(),
            schematic_ops: vec![Command::Batch(vec![place_unmodelled(
                10 * GRID_NM,
                0,
                "R99",
            )])],
            ext_ops: vec![ExtOp::SetItem {
                target: ExtTarget::Created { op_index: 0 },
                entry: text_entry(1, "batch"),
            }],
        })
        .unwrap_err();
    assert_eq!(err, CommandError::InvalidExtTarget);
    assert_eq!(doc, before_invalid);
}

#[test]
fn ext_target_created_handles_wire_splits_and_paste_interiors() {
    let ns_wire = ns("org.example.wire");
    let wire_a = Wire {
        a: Pt { x: 0, y: 0 },
        b: Pt {
            x: 10 * GRID_NM,
            y: 0,
        },
    };
    let wire_b = Wire {
        a: Pt {
            x: 10 * GRID_NM,
            y: 0,
        },
        b: Pt {
            x: 20 * GRID_NM,
            y: 0,
        },
    };
    let wire_v = Wire {
        a: Pt {
            x: 20 * GRID_NM,
            y: -5 * GRID_NM,
        },
        b: Pt {
            x: 20 * GRID_NM,
            y: 5 * GRID_NM,
        },
    };

    // 1. AddWires adding B that merges into A and T-splits V: B did not get a fresh wire ID,
    //    and V's split tail must NOT be treated as created by the patch.
    let mut doc = Doc::new();
    doc.apply(Command::AddWires(vec![wire_a, wire_v])).unwrap();
    let snap = doc.fork();
    let err = doc
        .apply(Command::PluginPatch {
            namespace: ns_wire.clone(),
            label: "merge-split-add".into(),
            schematic_ops: vec![Command::AddWires(vec![wire_b])],
            ext_ops: vec![ExtOp::SetItem {
                target: ExtTarget::Created { op_index: 0 },
                entry: text_entry(1, "must-fail"),
            }],
        })
        .unwrap_err();
    assert_eq!(err, CommandError::InvalidExtTarget);
    assert_eq!(doc, snap);

    // 2. One-wire Paste of B that merges into A and T-splits V: also refused and rolled back.
    let mut donor_wire = Doc::new();
    let c_w = donor_wire.apply(Command::AddWires(vec![wire_b])).unwrap();
    let clip_wire = donor_wire.copy(&c_w.added);
    let at_wire = Pt {
        x: 15 * GRID_NM,
        y: 0,
    };
    let err = doc
        .apply(Command::PluginPatch {
            namespace: ns_wire.clone(),
            label: "merge-split-paste".into(),
            schematic_ops: vec![Command::Paste {
                clip: clip_wire,
                at: at_wire,
            }],
            ext_ops: vec![ExtOp::SetItem {
                target: ExtTarget::Created { op_index: 0 },
                entry: text_entry(1, "must-fail"),
            }],
        })
        .unwrap_err();
    assert_eq!(err, CommandError::InvalidExtTarget);
    assert_eq!(doc, snap);

    // 3. Standalone AddWires adding B that T-splits V (no A to absorb B): succeeds and attaches
    //    `ext` specifically to B (NOT to V's split tail).
    let mut standalone = Doc::new();
    standalone.apply(Command::AddWires(vec![wire_v])).unwrap();
    let ch = standalone
        .apply(Command::PluginPatch {
            namespace: ns_wire.clone(),
            label: "t-split-new".into(),
            schematic_ops: vec![Command::AddWires(vec![wire_b])],
            ext_ops: vec![ExtOp::SetItem {
                target: ExtTarget::Created { op_index: 0 },
                entry: text_entry(1, "created-b"),
            }],
        })
        .unwrap();
    let tagged_wires: Vec<WireId> = standalone
        .wires()
        .filter(|(wid, _)| {
            standalone
                .item_ext(ItemId::Wire(*wid), ns_wire.as_str())
                .is_some()
        })
        .map(|(wid, _)| wid)
        .collect();
    assert_eq!(tagged_wires.len(), 1);
    let expected_norm_b = Wire {
        a: Pt {
            x: 10 * GRID_NM,
            y: 0,
        },
        b: Pt {
            x: 20 * GRID_NM,
            y: 0,
        },
    };
    assert_eq!(standalone.wire(tagged_wires[0]), Some(&expected_norm_b));
    assert!(ch.ext_changed);
    standalone.undo().unwrap();
    assert!(standalone.wires().all(|(wid, _)| {
        standalone
            .item_ext(ItemId::Wire(wid), ns_wire.as_str())
            .is_none()
    }));
    standalone.redo().unwrap();
    assert_eq!(
        standalone.item_ext(ItemId::Wire(tagged_wires[0]), ns_wire.as_str()),
        Some(&text_entry(1, "created-b"))
    );

    // 4. Pasting a single label onto V's strict interior succeeds and targets the label.
    let mut donor_label = Doc::new();
    let c_lbl = donor_label
        .apply(Command::AddLabel(Label {
            at: Pt::ZERO,
            text: "TAP".into(),
        }))
        .unwrap();
    let clip_label = donor_label.copy(&c_lbl.added);
    let mut doc_lbl = Doc::new();
    doc_lbl.apply(Command::AddWires(vec![wire_v])).unwrap();
    let c_paste_lbl = doc_lbl
        .apply(Command::PluginPatch {
            namespace: ns_wire.clone(),
            label: "paste-label-on-wire".into(),
            schematic_ops: vec![Command::Paste {
                clip: clip_label,
                at: Pt {
                    x: 20 * GRID_NM,
                    y: 0,
                },
            }],
            ext_ops: vec![ExtOp::SetItem {
                target: ExtTarget::Created { op_index: 0 },
                entry: text_entry(1, "on-label"),
            }],
        })
        .unwrap();
    let pasted_label = c_paste_lbl
        .added
        .iter()
        .copied()
        .find(|id| matches!(id, ItemId::Label(_)))
        .expect("pasted label");
    assert_eq!(
        doc_lbl.item_ext(pasted_label, ns_wire.as_str()),
        Some(&text_entry(1, "on-label"))
    );
    assert!(doc_lbl.wires().all(|(wid, _)| {
        doc_lbl
            .item_ext(ItemId::Wire(wid), ns_wire.as_str())
            .is_none()
    }));

    // 5. Pasting a single part whose pin lands on V's strict interior succeeds and targets the part.
    let mut donor_part = Doc::new();
    let c_part = donor_part.apply(place_unmodelled(0, 0, "R1")).unwrap();
    let clip_part = donor_part.copy(&c_part.added);
    let mut doc_part = Doc::new();
    doc_part.apply(Command::AddWires(vec![wire_v])).unwrap();
    let c_paste_part = doc_part
        .apply(Command::PluginPatch {
            namespace: ns_wire.clone(),
            label: "paste-part-on-wire".into(),
            schematic_ops: vec![Command::Paste {
                clip: clip_part,
                at: Pt {
                    x: 19 * GRID_NM,
                    y: 0,
                },
            }],
            ext_ops: vec![ExtOp::SetItem {
                target: ExtTarget::Created { op_index: 0 },
                entry: text_entry(1, "on-part"),
            }],
        })
        .unwrap();
    let pasted_part = c_paste_part
        .added
        .iter()
        .copied()
        .find(|id| matches!(id, ItemId::Part(_)))
        .expect("pasted part");
    assert_eq!(
        doc_part.item_ext(pasted_part, ns_wire.as_str()),
        Some(&text_entry(1, "on-part"))
    );
    assert!(doc_part.wires().all(|(wid, _)| {
        doc_part
            .item_ext(ItemId::Wire(wid), ns_wire.as_str())
            .is_none()
    }));
}

#[test]
fn etc_ext_missing_plugin_and_einv4_einv12() {
    // Prepare a v4 document with `org.example.layout` doc + part ext and an unrelated resistor,
    // saved to RON v4 and reloaded cleanly (`ETC-ext-missing-plugin`, `EINV4`).
    let mut seed = Doc::new();
    let def = Arc::new(resistor_def("R", "10k"));
    let ns_layout = ns("org.example.layout");
    let ns_other = ns("org.example.other");

    seed.apply(Command::PlacePart {
        part: Part {
            symbol: def.symbol,
            at: Pt::ZERO,
            orient: Orient::IDENTITY,
            designator: "R1".into(),
            value: "10k".into(),
        },
        local_pins: def.local_pins.clone(),
        local_bounds: def.local_bounds,
        def: PlaceDef::Embed(Arc::clone(&def)),
        params: Params::new(),
    })
    .unwrap();
    seed.apply(Command::PlacePart {
        part: Part {
            symbol: def.symbol,
            at: Pt {
                x: 4 * GRID_NM,
                y: 0,
            },
            orient: Orient::IDENTITY,
            designator: "R2".into(),
            value: "10k".into(),
        },
        local_pins: def.local_pins.clone(),
        local_bounds: def.local_bounds,
        def: PlaceDef::Existing(seed.part_def_id(PartId(0)).unwrap()),
        params: Params::new(),
    })
    .unwrap();
    seed.apply(Command::PluginPatch {
        namespace: ns_layout.clone(),
        label: "Layout tags".into(),
        schematic_ops: Vec::new(),
        ext_ops: vec![
            ExtOp::SetDoc(text_entry(2, "{\"layer\":1}")),
            ExtOp::SetItem {
                target: ExtTarget::Existing(ItemId::Part(PartId(1))),
                entry: bytes_entry(2, &[0xde, 0xad, 0xbe, 0xef]),
            },
        ],
    })
    .unwrap();
    seed.apply(Command::PluginPatch {
        namespace: ns_other.clone(),
        label: "Other tags".into(),
        schematic_ops: Vec::new(),
        ext_ops: vec![ExtOp::SetItem {
            target: ExtTarget::Existing(ItemId::Part(PartId(1))),
            entry: text_entry(1, "also-on-r2"),
        }],
    })
    .unwrap();
    let v4_saved = seed.save_to_bytes().unwrap();

    // Open on a "machine without that plugin" (pure `omnia-doc`, zero plugins loaded).
    let mut doc = Doc::load(v4_saved.as_slice()).unwrap();
    assert_eq!(doc, seed);

    // Move unrelated resistor R1; R2's item ext and doc ext stay intact.
    let mv = doc
        .apply(Command::Move {
            items: vec![ItemId::Part(PartId(0))],
            delta: Pt { x: 0, y: GRID_NM },
            follow: detach_policy(),
        })
        .unwrap();
    assert!(!mv.ext_changed);

    // Transform, Reorient, SetText, SetParam, UpdatePartDef on R2 also preserve its item ext.
    doc.apply(Command::Transform {
        items: vec![ItemId::Part(PartId(1))],
        delta: Pt { x: GRID_NM, y: 0 },
        pivot: Pt {
            x: 4 * GRID_NM,
            y: 0,
        },
        by: Orient::ROT_90,
        follow: detach_policy(),
    })
    .unwrap();
    assert_eq!(
        doc.item_ext(ItemId::Part(PartId(1)), ns_layout.as_str()),
        Some(&bytes_entry(2, &[0xde, 0xad, 0xbe, 0xef]))
    );
    doc.undo().unwrap();
    assert_eq!(
        doc.item_ext(ItemId::Part(PartId(1)), ns_layout.as_str()),
        Some(&bytes_entry(2, &[0xde, 0xad, 0xbe, 0xef]))
    );
    doc.apply(Command::SetText {
        item: ItemId::Part(PartId(1)),
        field: TextField::Designator,
        text: "R20".into(),
    })
    .unwrap();
    doc.apply(Command::SetParam {
        part: PartId(1),
        name: "resistance".into(),
        value: Some(ParamValue::Real {
            raw: "22k".into(),
            value: parse_value("22k", Some("ohm")).unwrap(),
        }),
    })
    .unwrap();
    let new_def = resistor_def("R", "4.7k");
    doc.apply(Command::UpdatePartDef {
        from: doc.part_def_id(PartId(1)).unwrap(),
        to: Arc::new(new_def),
    })
    .unwrap();
    assert_eq!(
        doc.item_ext(ItemId::Part(PartId(1)), ns_layout.as_str()),
        Some(&bytes_entry(2, &[0xde, 0xad, 0xbe, 0xef]))
    );

    // Delete R2 (which carries item ext across two namespaces): pruned atomically (`EINV12`).
    let del = doc
        .apply(Command::Delete {
            items: vec![ItemId::Part(PartId(1))],
            with_wires: false,
        })
        .unwrap();
    assert!(del.ext_changed);
    assert_eq!(
        doc.item_ext(ItemId::Part(PartId(1)), ns_layout.as_str()),
        None
    );
    assert_eq!(
        doc.item_ext(ItemId::Part(PartId(1)), ns_other.as_str()),
        None
    );
    assert_eq!(
        doc.doc_ext(ns_layout.as_str()),
        Some(&text_entry(2, "{\"layer\":1}"))
    );
    assert_no_orphaned_ext(&doc);

    // Undo the delete: item ext in both namespaces is restored byte-identically (`EINV12`).
    let undo_del = doc.undo().unwrap();
    assert!(undo_del.ext_changed);
    assert_eq!(
        doc.item_ext(ItemId::Part(PartId(1)), ns_layout.as_str()),
        Some(&bytes_entry(2, &[0xde, 0xad, 0xbe, 0xef]))
    );
    assert_eq!(
        doc.item_ext(ItemId::Part(PartId(1)), ns_other.as_str()),
        Some(&text_entry(1, "also-on-r2"))
    );

    // Save and reload: `ext["org.example.layout"]` round-trips byte-identically (`EINV4`).
    let saved_after = doc.save_to_bytes().unwrap();
    let reloaded_after = Doc::load(saved_after.as_slice()).unwrap();
    assert_eq!(reloaded_after, doc);
    let saved_again = reloaded_after.save_to_bytes().unwrap();
    assert_eq!(saved_after, saved_again);

    // Redo the delete and re-check no orphaned ext survives in memory or on disk.
    let redo_del = doc.redo().unwrap();
    assert!(redo_del.ext_changed);
    assert_no_orphaned_ext(&doc);

    // Collinear wire merge absorbing a wire carrying item `ext` prunes absorbed wire's `ext`
    // (`EINV12`) and restores it on undo while preserving surviving wire's `ext`.
    let mut wire_doc = Doc::new();
    wire_doc
        .apply(Command::AddWires(vec![Wire {
            a: Pt::ZERO,
            b: Pt { x: GRID_NM, y: 0 },
        }]))
        .unwrap();
    wire_doc
        .apply(Command::AddWires(vec![Wire {
            a: Pt {
                x: 2 * GRID_NM,
                y: 0,
            },
            b: Pt {
                x: 3 * GRID_NM,
                y: 0,
            },
        }]))
        .unwrap();
    wire_doc
        .apply(Command::PluginPatch {
            namespace: ns_layout.clone(),
            label: "tag wires".into(),
            schematic_ops: Vec::new(),
            ext_ops: vec![
                ExtOp::SetItem {
                    target: ExtTarget::Existing(ItemId::Wire(WireId(0))),
                    entry: text_entry(1, "keeper"),
                },
                ExtOp::SetItem {
                    target: ExtTarget::Existing(ItemId::Wire(WireId(1))),
                    entry: text_entry(1, "absorbed"),
                },
            ],
        })
        .unwrap();
    // Bridging wire merges WireId(0) and WireId(1) into WireId(0), genuinely removing WireId(1).
    let merge = wire_doc
        .apply(Command::AddWires(vec![Wire {
            a: Pt { x: GRID_NM, y: 0 },
            b: Pt {
                x: 2 * GRID_NM,
                y: 0,
            },
        }]))
        .unwrap();
    assert!(merge.ext_changed);
    assert_eq!(
        wire_doc.item_ext(ItemId::Wire(WireId(0)), ns_layout.as_str()),
        Some(&text_entry(1, "keeper"))
    );
    assert_eq!(
        wire_doc.item_ext(ItemId::Wire(WireId(1)), ns_layout.as_str()),
        None
    );
    assert_no_orphaned_ext(&wire_doc);

    let undo_merge = wire_doc.undo().unwrap();
    assert!(undo_merge.ext_changed);
    assert_eq!(
        wire_doc.item_ext(ItemId::Wire(WireId(1)), ns_layout.as_str()),
        Some(&text_entry(1, "absorbed"))
    );
    let redo_merge = wire_doc.redo().unwrap();
    assert!(redo_merge.ext_changed);
    assert_eq!(
        wire_doc.item_ext(ItemId::Wire(WireId(1)), ns_layout.as_str()),
        None
    );
    assert_no_orphaned_ext(&wire_doc);
}

#[test]
fn einv9_deterministic_ext_serialization() {
    // Hand-crafted out-of-order RON v4 re-saves identically to canonical sorted construction.
    let unordered_ron = r#"(
        ext: {
            "org.z.plugin": (
                doc: Some((schema_version: 1, payload: Text("z"))),
                items: {
                    Wire(0): (schema_version: 2, payload: Text("w")),
                    Part(0): (schema_version: 1, payload: Bytes("AQID")),
                },
            ),
            "org.a.plugin": (
                doc: Some((schema_version: 1, payload: Text("a"))),
                items: {},
            ),
        },
        labels: [],
        wires: [Some(((0, 0), (10000, 0)))],
        parts: [Some((
            symbol: 0,
            at: (0, 0),
            orient: 0,
            designator: "R1",
            value: "10k",
            def: 0,
            params: {},
        ))],
        part_defs: [Some((
            source_id: "legacy:0",
            content_hash: None,
            name: "",
            category: "",
            description: "",
            designator_prefix: "",
            symbol: 0,
            local_pins: [(0, 0)],
            local_bounds: ((0, 0), (0, 0)),
            pins: [],
            params: [],
            primary_param: None,
            sim: None,
        ))],
        revision: 3,
        version: 4,
    )"#;
    let loaded = Doc::load(unordered_ron.as_bytes()).unwrap();
    let saved = loaded.save_to_bytes().unwrap();
    let text = std::str::from_utf8(&saved).unwrap();
    let pos_a = text.find("\"org.a.plugin\"").unwrap();
    let pos_z = text.find("\"org.z.plugin\"").unwrap();
    assert!(pos_a < pos_z);
    let pos_part = text.find("Part(0)").unwrap();
    let pos_wire = text.find("Wire(0)").unwrap();
    assert!(pos_part < pos_wire);

    // Build same state in reverse insertion order and confirm byte-identical serialization.
    let mut doc = Doc::new();
    doc.apply(Command::PlacePart {
        part: Part {
            symbol: SymbolId(0),
            at: Pt::ZERO,
            orient: Orient::IDENTITY,
            designator: "R1".into(),
            value: "10k".into(),
        },
        local_pins: vec![Pt::ZERO],
        local_bounds: rect(0, 0, 0, 0),
        def: PlaceDef::Unmodelled,
        params: Params::new(),
    })
    .unwrap();
    doc.apply(Command::AddWires(vec![Wire {
        a: Pt::ZERO,
        b: Pt { x: 10000, y: 0 },
    }]))
    .unwrap();
    doc.apply(Command::PluginPatch {
        namespace: ns("org.z.plugin"),
        label: "z".into(),
        schematic_ops: Vec::new(),
        ext_ops: vec![
            ExtOp::SetItem {
                target: ExtTarget::Existing(ItemId::Wire(WireId(0))),
                entry: text_entry(2, "w"),
            },
            ExtOp::SetItem {
                target: ExtTarget::Existing(ItemId::Part(PartId(0))),
                entry: bytes_entry(1, &[1, 2, 3]),
            },
            ExtOp::SetDoc(text_entry(1, "z")),
        ],
    })
    .unwrap();
    doc.apply(Command::PluginPatch {
        namespace: ns("org.a.plugin"),
        label: "a".into(),
        schematic_ops: Vec::new(),
        ext_ops: vec![ExtOp::SetDoc(text_entry(1, "a"))],
    })
    .unwrap();
    // Revisions differ (4 vs 3), so compare normalized save after advancing loaded once or match rev.
    let mut doc_same_rev = Doc::load(saved.as_slice()).unwrap();
    // Apply a no-op set vs reload: easiest is checking `Doc::load(&saved)` vs re-saving loaded.
    assert_eq!(doc_same_rev.save_to_bytes().unwrap(), saved);
    // And applying in reverse order on two fresh docs produces identical bytes.
    let mut doc2 = Doc::new();
    doc2.apply(Command::PlacePart {
        part: Part {
            symbol: SymbolId(0),
            at: Pt::ZERO,
            orient: Orient::IDENTITY,
            designator: "R1".into(),
            value: "10k".into(),
        },
        local_pins: vec![Pt::ZERO],
        local_bounds: rect(0, 0, 0, 0),
        def: PlaceDef::Unmodelled,
        params: Params::new(),
    })
    .unwrap();
    doc2.apply(Command::AddWires(vec![Wire {
        a: Pt::ZERO,
        b: Pt { x: 10000, y: 0 },
    }]))
    .unwrap();
    doc2.apply(Command::PluginPatch {
        namespace: ns("org.a.plugin"),
        label: "a".into(),
        schematic_ops: Vec::new(),
        ext_ops: vec![ExtOp::SetDoc(text_entry(1, "a"))],
    })
    .unwrap();
    doc2.apply(Command::PluginPatch {
        namespace: ns("org.z.plugin"),
        label: "z".into(),
        schematic_ops: Vec::new(),
        ext_ops: vec![
            ExtOp::SetDoc(text_entry(1, "z")),
            ExtOp::SetItem {
                target: ExtTarget::Existing(ItemId::Part(PartId(0))),
                entry: bytes_entry(1, &[1, 2, 3]),
            },
            ExtOp::SetItem {
                target: ExtTarget::Existing(ItemId::Wire(WireId(0))),
                entry: text_entry(2, "w"),
            },
        ],
    })
    .unwrap();
    assert_eq!(doc.save_to_bytes().unwrap(), doc2.save_to_bytes().unwrap());
    let _ = &mut doc_same_rev;
}

#[test]
fn load_v4_rejects_malformed_and_hostile() {
    let base_body = "version:4,revision:0,part_defs:[],parts:[],wires:[],labels:[]";

    // Duplicate namespace keys.
    let dup_ns = format!(
        "({base_body},ext:{{\"org.example.a\":(doc:Some((schema_version:1,payload:Text(\"1\"))),items:{{}}),\"org.example.a\":(doc:Some((schema_version:1,payload:Text(\"2\"))),items:{{}})}})"
    );
    assert_eq!(
        Doc::load(dup_ns.as_bytes()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );

    // Invalid EK2 namespace key.
    let bad_ns = format!(
        "({base_body},ext:{{\"Bad.Namespace\":(doc:Some((schema_version:1,payload:Text(\"1\"))),items:{{}})}})"
    );
    assert_eq!(
        Doc::load(bad_ns.as_bytes()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );

    // Empty namespace block `(doc: None, items: {})`.
    let empty_ns = format!("({base_body},ext:{{\"org.example.a\":(doc:None,items:{{}})}})");
    assert_eq!(
        Doc::load(empty_ns.as_bytes()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );

    // Orphaned ItemId (missing part id 0).
    let orphan_missing = format!(
        "({base_body},ext:{{\"org.example.a\":(doc:None,items:{{Part(0):(schema_version:1,payload:Text(\"x\"))}})}})"
    );
    assert_eq!(
        Doc::load(orphan_missing.as_bytes()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );

    // Orphaned ItemId targeting a reserved `None` slot.
    let orphan_none_slot = "(version:4,revision:1,part_defs:[],parts:[None],wires:[],labels:[],ext:{\"org.example.a\":(doc:None,items:{Part(0):(schema_version:1,payload:Text(\"x\"))})})";
    assert_eq!(
        Doc::load(orphan_none_slot.as_bytes()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );

    // Duplicate item keys in one namespace.
    let dup_item = "(version:4,revision:1,part_defs:[],parts:[],wires:[Some(((0,0),(1000,0)))],labels:[],ext:{\"org.example.a\":(doc:None,items:{Wire(0):(schema_version:1,payload:Text(\"1\")),Wire(0):(schema_version:1,payload:Text(\"2\"))})})";
    assert_eq!(
        Doc::load(dup_item.as_bytes()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[derive(Debug, Clone)]
enum PropOp {
    PatchPlaceWithExt {
        x: i32,
        y: i32,
        ns_idx: usize,
        text: String,
    },
    PatchInvalidTarget {
        x: i32,
        y: i32,
    },
    AddWire {
        x: i32,
        y: i32,
        horiz: bool,
    },
    AttachExisting {
        pick: usize,
        ns_idx: usize,
        is_bytes: bool,
        data: Vec<u8>,
    },
    RemoveDocExt {
        ns_idx: usize,
    },
    MoveOne {
        pick: usize,
        dx: i32,
    },
    TransformOne {
        pick: usize,
    },
    DeleteOne {
        pick: usize,
    },
    Undo,
    Redo,
}

fn gen_prop_op() -> impl Strategy<Value = PropOp> {
    prop_oneof![
        3 => (-4i32..=4, -4i32..=4, 0usize..3, "[a-z0-9 ]{0,16}")
            .prop_map(|(x, y, ns_idx, text)| PropOp::PatchPlaceWithExt {
                x: x * GRID_NM,
                y: y * GRID_NM,
                ns_idx,
                text,
            }),
        1 => (-4i32..=4, -4i32..=4)
            .prop_map(|(x, y)| PropOp::PatchInvalidTarget {
                x: x * GRID_NM,
                y: y * GRID_NM,
            }),
        2 => (-4i32..=4, -4i32..=4, any::<bool>())
            .prop_map(|(x, y, horiz)| PropOp::AddWire {
                x: x * GRID_NM,
                y: y * GRID_NM,
                horiz,
            }),
        3 => (0usize..16, 0usize..3, any::<bool>(), prop::collection::vec(any::<u8>(), 0..24))
            .prop_map(|(pick, ns_idx, is_bytes, data)| PropOp::AttachExisting {
                pick,
                ns_idx,
                is_bytes,
                data,
            }),
        1 => (0usize..3).prop_map(|ns_idx| PropOp::RemoveDocExt { ns_idx }),
        2 => (0usize..16, -2i32..=2).prop_map(|(pick, dx)| PropOp::MoveOne {
            pick,
            dx: dx * GRID_NM,
        }),
        2 => (0usize..16).prop_map(|pick| PropOp::TransformOne { pick }),
        2 => (0usize..16).prop_map(|pick| PropOp::DeleteOne { pick }),
        3 => Just(PropOp::Undo),
        2 => Just(PropOp::Redo),
    ]
}

proptest! {
    #![proptest_config(proptest_cfg(64))]

    /// Verifies `EINV3`, `EINV4`, `EINV5`, `EINV9`, and `EINV12` jointly over random command,
    /// `PluginPatch`, `Undo`, `Redo`, and RON v3/v4 save/load round-trips.
    #[test]
    fn einv3_einv4_einv5_einv12_proptest_roundtrip(
        ops in prop::collection::vec(gen_prop_op(), 1..40),
    ) {
        let namespaces = [
            ns("org.example.alpha"),
            ns("org.example.beta"),
            ns("org.example.gamma"),
        ];
        let mut doc = Doc::new();
        for op in ops {
            let live: Vec<ItemId> = doc
                .parts()
                .map(|(id, _)| ItemId::Part(id))
                .chain(doc.wires().map(|(id, _)| ItemId::Wire(id)))
                .chain(doc.labels().map(|(id, _)| ItemId::Label(id)))
                .collect();
            let before = doc.fork();
            match op {
                PropOp::PatchPlaceWithExt { x, y, ns_idx, text } => {
                    let cmd = Command::PluginPatch {
                        namespace: namespaces[ns_idx].clone(),
                        label: "place+ext".into(),
                        schematic_ops: vec![place_unmodelled(x, y, "R1")],
                        ext_ops: vec![
                            ExtOp::SetItem {
                                target: ExtTarget::Created { op_index: 0 },
                                entry: text_entry(1, &text),
                            },
                            ExtOp::SetDoc(text_entry(1, &text)),
                        ],
                    };
                    let snap = doc.fork();
                    let c = doc.apply(cmd).unwrap();
                    prop_assert!(c.ext_changed);
                    let u = doc.undo().unwrap();
                    prop_assert!(doc.content_eq(&snap));
                    prop_assert!(u.ext_changed);
                    doc.redo().unwrap();
                }
                PropOp::PatchInvalidTarget { x, y } => {
                    let err = doc.apply(Command::PluginPatch {
                        namespace: namespaces[0].clone(),
                        label: "fail".into(),
                        schematic_ops: vec![place_unmodelled(x, y, "R_BAD")],
                        ext_ops: vec![ExtOp::SetItem {
                            target: ExtTarget::Existing(ItemId::Part(PartId(99_999))),
                            entry: text_entry(1, "nope"),
                        }],
                    });
                    prop_assert_eq!(err, Err(CommandError::InvalidExtTarget));
                    prop_assert_eq!(&doc, &before);
                }
                PropOp::AddWire { x, y, horiz } => {
                    let b = if horiz {
                        Pt { x: x + GRID_NM, y }
                    } else {
                        Pt { x, y: y + GRID_NM }
                    };
                    let _ = doc.apply(Command::AddWires(vec![Wire { a: Pt { x, y }, b }]));
                }
                PropOp::AttachExisting { pick, ns_idx, is_bytes, data } => {
                    if !live.is_empty() {
                        let item = live[pick % live.len()];
                        let entry = if is_bytes {
                            bytes_entry(2, &data)
                        } else {
                            let s: String = data.into_iter().map(|b| char::from(b'a' + (b % 26))).collect();
                            text_entry(2, &s)
                        };
                        let snap = doc.fork();
                        let res = doc.apply(Command::PluginPatch {
                            namespace: namespaces[ns_idx].clone(),
                            label: "attach".into(),
                            schematic_ops: Vec::new(),
                            ext_ops: vec![ExtOp::SetItem {
                                target: ExtTarget::Existing(item),
                                entry,
                            }],
                        });
                        if let Ok(change) = res
                            && change.ext_changed
                        {
                            doc.undo().unwrap();
                            prop_assert!(doc.content_eq(&snap));
                            doc.redo().unwrap();
                        }
                    }
                }
                PropOp::RemoveDocExt { ns_idx } => {
                    let _ = doc.apply(Command::PluginPatch {
                        namespace: namespaces[ns_idx].clone(),
                        label: "rm-doc".into(),
                        schematic_ops: Vec::new(),
                        ext_ops: vec![ExtOp::RemoveDoc],
                    });
                }
                PropOp::MoveOne { pick, dx } => {
                    if !live.is_empty() {
                        let item = live[pick % live.len()];
                        let _ = doc.apply(Command::Move {
                            items: vec![item],
                            delta: Pt { x: dx, y: 0 },
                            follow: detach_policy(),
                        });
                    }
                }
                PropOp::TransformOne { pick } => {
                    if !live.is_empty() {
                        let item = live[pick % live.len()];
                        let _ = doc.apply(Command::Transform {
                            items: vec![item],
                            delta: Pt { x: GRID_NM, y: 0 },
                            pivot: Pt::ZERO,
                            by: Orient::ROT_90,
                            follow: detach_policy(),
                        });
                    }
                }
                PropOp::DeleteOne { pick } => {
                    if !live.is_empty() {
                        let item = live[pick % live.len()];
                        let snap = doc.fork();
                        if doc.apply(Command::Delete {
                            items: vec![item],
                            with_wires: false,
                        }).is_ok() {
                            prop_assert!(!doc.ext().namespaces().any(|n| doc.item_ext(item, n).is_some()));
                            doc.undo().unwrap();
                            prop_assert!(doc.content_eq(&snap));
                            doc.redo().unwrap();
                        }
                    }
                }
                PropOp::Undo => {
                    let _ = doc.undo();
                }
                PropOp::Redo => {
                    let _ = doc.redo();
                }
            }

            assert_no_orphaned_ext(&doc);
            let saved = doc.save_to_bytes().unwrap();
            let reloaded = Doc::load(saved.as_slice()).unwrap();
            prop_assert_eq!(&reloaded, &doc);
            prop_assert_eq!(reloaded.save_to_bytes().unwrap(), saved);
        }
    }
}

proptest! {
    #![proptest_config(proptest_cfg(64))]

    /// `EQ2`: arbitrary byte slices round-trip identically through RON v4 base64.
    #[test]
    fn eq2_base64_proptest_roundtrip(data in prop::collection::vec(any::<u8>(), 0..512)) {
        let mut doc = Doc::new();
        doc.apply(Command::PluginPatch {
            namespace: ns("org.example.propbin"),
            label: "bin".into(),
            schematic_ops: Vec::new(),
            ext_ops: vec![ExtOp::SetDoc(bytes_entry(1, &data))],
        })
        .unwrap();
        let saved = doc.save_to_bytes().unwrap();
        let reloaded = Doc::load(saved.as_slice()).unwrap();
        prop_assert_eq!(&reloaded, &doc);
        prop_assert_eq!(reloaded.doc_ext("org.example.propbin"), Some(&bytes_entry(1, &data)));
    }

    /// `EINV9`: shuffled namespace and item insertion order produces byte-identical RON v4 output.
    #[test]
    fn einv9_shuffled_ext_insertion_order_is_byte_identical(
        seed_order in any::<[u8; 4]>(),
    ) {
        let mut pairs = [
            (ns("org.example.d"), text_entry(1, "d")),
            (ns("org.example.a"), bytes_entry(2, &[10, 20, 30, 40])),
            (ns("org.example.c"), text_entry(3, "c")),
            (ns("org.example.b"), bytes_entry(4, &[255, 0, 127])),
        ];
        let mut doc1 = Doc::new();
        for (namespace, entry) in &pairs {
            doc1.apply(Command::PluginPatch {
                namespace: namespace.clone(),
                label: "set".into(),
                schematic_ops: Vec::new(),
                ext_ops: vec![ExtOp::SetDoc(entry.clone())],
            })
            .unwrap();
        }
        // Deterministic Fisher-Yates shuffle driven by `seed_order`.
        for i in (1..4).rev() {
            let j = (seed_order[i] as usize) % (i + 1);
            pairs.swap(i, j);
        }
        let mut doc2 = Doc::new();
        for (namespace, entry) in pairs {
            doc2.apply(Command::PluginPatch {
                namespace,
                label: "set".into(),
                schematic_ops: Vec::new(),
                ext_ops: vec![ExtOp::SetDoc(entry)],
            })
            .unwrap();
        }
        prop_assert_eq!(doc1.save_to_bytes().unwrap(), doc2.save_to_bytes().unwrap());
    }
}
