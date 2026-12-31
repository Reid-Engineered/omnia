//! Integration, validation, determinism, and teardown tests for Level 0 declarative content
//! bundles (`E1.3`: `ED1`, `ED8`, `ED12`, `EINV1`, `EINV8`, `EINV9`, `ETC-bundle-load`, `UINV4`).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use omnia_doc::{Command, Doc, Label, Orient, Pt, Wire};
use omnia_parts::{Catalog, LibraryError, PartQuery, pack_olib};
use omnia_plugin::{
    BindingSource, BundleError, DiscoveryConfig, KeyBindingSpec, KeyChord, KeyContextName,
    KeymapConflictPolicy, KeymapConflictReason, Level0Registry, LoadedBundle, PluginDirs,
    PluginHost, PluginId, PluginSource, PluginSourceKind, PluginState, TrustStore,
    default_builtin_bindings, pack_oplugin, resolve_keymap_preset, resolve_keymap_presets,
    validate_theme_colors,
};
use omnia_symbols::SymbolLibrary;
use omnia_theme::{GRAPHITE, GRAY, Theme};
use proptest::prelude::*;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "omnia-e13-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("failed to create scratch dir: {err}"),
            }
        }
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_file(root: &Path, rel: &str, bytes: &[u8]) {
    let dest = root.join(rel);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(dest, bytes).unwrap();
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    let mut entries: Vec<_> = fs::read_dir(src).unwrap().map(|e| e.unwrap()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let file_type = entry.file_type().unwrap();
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&entry.path(), &target);
        } else if file_type.is_file() {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn starter_bundle_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("examples/plugins/starter-bundle")
}

fn build_starter_olib_source(dir: &Path) {
    write_file(
        dir,
        "manifest.toml",
        br#"schema = 1
id = "starter"
name = "Starter Bundle Parts"
version = "0.1.0"
description = "Three starter parts for example.omnia.starter-bundle"
license = "CC0-1.0"
"#,
    );
    write_file(
        dir,
        "parts/passives/resistor-precision.toml",
        br#"schema = 1
id = "resistor-precision"
name = "Precision Resistor 1k"
category = "Passives"
description = "1% metal-film two-terminal resistor"
tags = ["passive", "resistor", "precision"]
designator_prefix = "R"
primary_param = "resistance"

[symbol]
builtin = "Resistor-IEEE-Standard"

[[pins]]
number = "1"
name = "a"
role = "passive"

[[pins]]
number = "2"
name = "b"
role = "passive"

[params.resistance]
kind = "real"
unit = "ohm"
default = "1k"
min = "1e-6"
label = "Resistance"

[params.tc1]
kind = "real"
unit = "1/K"
default = "5e-5"
label = "Linear tempco"
optional = true

[sim]
kind = "primitive"
primitive = "resistor"
pins = ["1", "2"]

[license]
spdx = "CC0-1.0"
"#,
    );
    write_file(
        dir,
        "parts/passives/capacitor-film.toml",
        br#"schema = 1
id = "capacitor-film"
name = "Film Capacitor 100n"
category = "Passives"
description = "Polyester film non-polarized capacitor"
tags = ["passive", "capacitor", "film"]
designator_prefix = "C"
primary_param = "capacitance"

[symbol]
builtin = "Capacitor-IEEE-NonPolarized"

[[pins]]
number = "1"
name = "a"
role = "passive"

[[pins]]
number = "2"
name = "b"
role = "passive"

[params.capacitance]
kind = "real"
unit = "F"
default = "100n"
min = "1e-18"
label = "Capacitance"

[sim]
kind = "primitive"
primitive = "capacitor"
pins = ["1", "2"]

[license]
spdx = "CC0-1.0"
"#,
    );
    write_file(
        dir,
        "parts/diodes/diode-schottky.toml",
        br#"schema = 1
id = "diode-schottky"
name = "Schottky Barrier Diode"
category = "Diodes"
description = "Low-forward-drop Schottky barrier rectifier diode"
tags = ["diode", "schottky", "rectifier"]
designator_prefix = "D"

[symbol]
builtin = "Diode-COM-Standard"

[[pins]]
number = "1"
name = "a"
role = "passive"

[[pins]]
number = "2"
name = "k"
role = "passive"

[sim]
kind = "model"
spice_prefix = "D"
file = "models/diodes/schottky.lib"
entry = "DIODE_SCHOTTKY"
pins = ["1", "2"]

[license]
spdx = "CC0-1.0"
source = "models/diodes/schottky.lib"
"#,
    );
    write_file(
        dir,
        "models/diodes/schottky.lib",
        br#"* SPDX-License-Identifier: CC0-1.0
* Generic low-drop Schottky diode model authored for Omnia starter bundle
.model DIODE_SCHOTTKY D(
+ IS=3.0e-7 N=1.08 RS=0.25 CJO=18e-12 VJ=0.45 M=0.35
+ TT=5e-9 BV=40 IBV=1e-4)
"#,
    );
}

fn pt(x: i32, y: i32) -> Pt {
    Pt::new(x, y).unwrap()
}

fn build_rc_lowpass_doc_bytes() -> Vec<u8> {
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();

    // Source-COM-AC IDENTITY: pin 1 (+) at (+5.08mm, 0), pin 2 (-) at (-5.08mm, 0).
    // Resistor IDENTITY: pin 1 at (-5.08mm, 0), pin 2 at (+5.08mm, 0).
    // Capacitor IDENTITY: pin 1 at (-5.08mm, 0), pin 2 at (+5.08mm, 0).
    // Ground IDENTITY: pin 1 at (0, 0).
    let cmds = [
        catalog
            .place_command(
                "vsource-ac",
                pt(-25_400_000, 0),
                Orient::IDENTITY,
                "V1".into(),
            )
            .unwrap(),
        catalog
            .place_command("resistor", pt(-5_080_000, 0), Orient::IDENTITY, "R1".into())
            .unwrap(),
        catalog
            .place_command(
                "capacitor",
                pt(15_240_000, 0),
                Orient::IDENTITY,
                "C1".into(),
            )
            .unwrap(),
        catalog
            .place_command(
                "ground",
                pt(25_400_000, 7_620_000),
                Orient::IDENTITY,
                "".into(),
            )
            .unwrap(),
        catalog
            .place_command(
                "ground",
                pt(-35_560_000, 7_620_000),
                Orient::IDENTITY,
                "".into(),
            )
            .unwrap(),
    ];
    for cmd in cmds {
        doc.apply(cmd).unwrap();
    }
    let wires = [
        // V1(-) (-30480000, 0) -> ground (-35560000, 7620000)
        Wire {
            a: pt(-30_480_000, 0),
            b: pt(-35_560_000, 0),
        },
        Wire {
            a: pt(-35_560_000, 0),
            b: pt(-35_560_000, 7_620_000),
        },
        // V1(+) (-20320000, 0) -> R1(1) (-10160000, 0)
        Wire {
            a: pt(-20_320_000, 0),
            b: pt(-10_160_000, 0),
        },
        // R1(2) (0, 0) -> C1(1) (10160000, 0)
        Wire {
            a: pt(0, 0),
            b: pt(10_160_000, 0),
        },
        // C1(2) (20320000, 0) -> ground (25400000, 7620000)
        Wire {
            a: pt(20_320_000, 0),
            b: pt(25_400_000, 0),
        },
        Wire {
            a: pt(25_400_000, 0),
            b: pt(25_400_000, 7_620_000),
        },
    ];
    doc.apply(Command::AddWires(wires.into_iter().collect()))
        .unwrap();
    doc.apply(Command::AddLabel(Label {
        at: pt(-15_240_000, -1_270_000),
        text: "IN".into(),
    }))
    .unwrap();
    doc.apply(Command::AddLabel(Label {
        at: pt(5_080_000, -1_270_000),
        text: "OUT".into(),
    }))
    .unwrap();
    doc.save_to_bytes().unwrap()
}

#[test]
fn starter_bundle_fixture_assets_are_valid_and_match_builders() {
    let root = starter_bundle_dir();
    let scratch = Scratch::new();

    // 1. Verify starter.olib unpacks to the expected 3 parts with matching PK5 hashes.
    let olib_src_dir = scratch.path().join("olib_src");
    build_starter_olib_source(&olib_src_dir);
    let expected_olib_path = scratch.path().join("expected.olib");
    pack_olib(&olib_src_dir, &expected_olib_path).unwrap();

    let committed_olib_path = root.join("assets/parts/starter.olib");
    let mut cat_committed = Catalog::builtin();
    let summary_committed = cat_committed.mount_olib(&committed_olib_path).unwrap();
    let mut cat_expected = Catalog::builtin();
    let summary_expected = cat_expected.mount_olib(&expected_olib_path).unwrap();
    assert_eq!(summary_committed.part_count, 3);
    assert_eq!(summary_expected.part_count, 3);
    assert_eq!(summary_committed.manifest.id, summary_expected.manifest.id);
    for id in [
        "starter/resistor-precision",
        "starter/capacitor-film",
        "starter/diode-schottky",
    ] {
        let a = cat_committed.resolve(id).unwrap();
        let b = cat_expected.resolve(id).unwrap();
        assert_eq!(a.content_hash, b.content_hash, "PK5 mismatch for {id}");
        assert_eq!(a.embedded, b.embedded, "EmbeddedPartDef mismatch for {id}");
    }

    // 2. Verify rc-lowpass.omnia loads and matches the canonical Doc model.
    let committed_tpl_bytes = fs::read(root.join("assets/templates/rc-lowpass.omnia")).unwrap();
    let expected_tpl_bytes = build_rc_lowpass_doc_bytes();
    let committed_doc = Doc::load(committed_tpl_bytes.as_slice()).unwrap();
    let expected_doc = Doc::load(expected_tpl_bytes.as_slice()).unwrap();
    assert_eq!(committed_doc, expected_doc);
    SymbolLibrary::builtin().check_doc(&committed_doc).unwrap();
}

// ============================================================================
// ETC-bundle-load: unpacked dir & packed .oplugin + enable/disable teardown
// ============================================================================

fn assert_starter_bundle_lifecycle(source_path: &Path, expected_kind: PluginSourceKind) {
    let scratch = Scratch::new();
    let config_dir = scratch.path().join("config");
    let user_plugins_dir = config_dir.join("plugins");
    fs::create_dir_all(&user_plugins_dir).unwrap();

    let installed_path = match expected_kind {
        PluginSourceKind::Directory => {
            let dest = user_plugins_dir.join("starter-bundle");
            copy_dir_recursive(source_path, &dest);
            dest
        }
        PluginSourceKind::ZipArchive => {
            let dest = user_plugins_dir.join("starter-bundle.oplugin");
            fs::copy(source_path, &dest).unwrap();
            dest
        }
    };

    let trust = TrustStore::new();
    let cfg = DiscoveryConfig::default().with_user_plugins_dir(&user_plugins_dir);
    let mut host = PluginHost::discover(cfg, trust).unwrap();
    assert!(
        host.diagnostics().is_empty(),
        "unexpected discovery diagnostics: {:?}",
        host.diagnostics()
    );

    let bundle_id = PluginId::parse("example.omnia.starter-bundle").unwrap();
    let rec = host.get(&bundle_id).expect("starter-bundle discovered");
    assert_eq!(rec.source_kind, expected_kind);
    assert_eq!(rec.path, std::path::absolute(&installed_path).unwrap());
    // Level 0 user-global bundles require zero consent prompts and start Ready (`ED7`).
    assert_eq!(rec.state, PluginState::Ready);

    let mut registry = Level0Registry::new();
    let sync_errors = registry.sync_from_host(&host);
    assert!(sync_errors.is_empty(), "sync errors: {sync_errors:?}");
    assert!(registry.is_enabled(&bundle_id));

    // 1. Parts appear in omnia-parts::Catalog and resolve cleanly.
    let baseline_len = Catalog::builtin().len();
    assert_eq!(registry.catalog().len(), baseline_len + 3);
    let baseline_schottky = Catalog::builtin()
        .search(&PartQuery {
            text: Some("schottky".to_owned()),
            ..PartQuery::default()
        })
        .len();
    let hits = registry.catalog().search(&PartQuery {
        text: Some("schottky".to_owned()),
        ..PartQuery::default()
    });
    assert_eq!(hits.len(), baseline_schottky + 1);
    assert!(
        hits.iter()
            .any(|hit| &*hit.source_id == "starter/diode-schottky"),
        "starter/diode-schottky must appear in search hits"
    );
    for source_id in [
        "starter/resistor-precision",
        "starter/capacitor-film",
        "starter/diode-schottky",
    ] {
        let def = registry.catalog().resolve(source_id).unwrap();
        assert!(def.embedded.content_hash.is_some());
    }

    // 2. Theme registers under `<plugin_id>:<theme_id>`, switches dark/light without invalid
    //    colours, and does not overwrite built-in GRAPHITE / GRAY.
    let theme_id = "example.omnia.starter-bundle:slate";
    let theme_bundle = registry.theme(theme_id).expect("starter slate theme");
    assert!(theme_bundle.has_dark());
    assert!(theme_bundle.has_light());
    assert!(validate_theme_colors(theme_bundle.resolve(true)));
    assert!(validate_theme_colors(theme_bundle.resolve(false)));

    registry.select_theme(Some(theme_id)).unwrap();
    let active_dark = *registry.resolve_active_theme(true);
    let active_light = *registry.resolve_active_theme(false);
    assert_ne!(active_dark, GRAPHITE);
    assert_ne!(active_light, GRAY);
    assert_ne!(active_dark, active_light);
    assert!(validate_theme_colors(&active_dark));
    assert!(validate_theme_colors(&active_light));

    // Built-in themes remain intact when deselected.
    registry.select_theme(None).unwrap();
    assert_eq!(registry.resolve_active_theme(true), &GRAPHITE);
    assert_eq!(registry.resolve_active_theme(false), &GRAY);
    registry.select_theme(Some(theme_id)).unwrap();

    // 3. Template opens cleanly as a validated Doc.
    let tpl_id = "example.omnia.starter-bundle:rc-lowpass";
    let tpl = registry.template(tpl_id).expect("rc-lowpass template");
    assert_eq!(tpl.part_count, 5);
    let opened_doc = tpl.open_doc().unwrap();
    assert_eq!(opened_doc.parts().count(), 5);
    assert_eq!(opened_doc.labels().count(), 2);
    SymbolLibrary::builtin().check_doc(&opened_doc).unwrap();

    // 4. Keymap preset is opt-in and selectable; before opt-in, active_keymap has only built-ins.
    assert_eq!(registry.selected_keymap_id(), None);
    let default_km = registry.active_keymap();
    assert!(
        default_km
            .bindings
            .iter()
            .all(|b| matches!(b.source, BindingSource::Builtin))
    );

    let keymap_id = "example.omnia.starter-bundle:cad";
    let preset = registry.keymap(keymap_id).expect("cad keymap preset");
    assert_eq!(preset.bindings.len(), 3);
    let resolved_km = registry
        .select_keymap(Some(keymap_id), KeymapConflictPolicy::SelectedPresetWins)
        .unwrap();
    assert!(
        resolved_km.conflicts.is_empty(),
        "starter cad preset has no conflicts"
    );
    assert!(resolved_km.bindings.iter().any(|b| {
        matches!(&b.source, BindingSource::Plugin { preset_id } if preset_id == keymap_id)
            && b.binding.keys.canonical_string() == "f9"
            && b.binding.action == "view.zoom_fit"
    }));

    // 5. Disabling the plugin removes all four assets cleanly (`ETC-bundle-load`).
    host.disable(&bundle_id).unwrap();
    let sync_errors = registry.sync_from_host(&host);
    assert!(sync_errors.is_empty());
    assert!(!registry.is_enabled(&bundle_id));

    assert_eq!(registry.catalog().len(), baseline_len);
    assert!(matches!(
        registry.catalog().resolve("starter/diode-schottky"),
        Err(LibraryError::MissingEntry(_))
    ));
    assert!(registry.themes().is_empty());
    assert_eq!(registry.active_theme_id(), None);
    assert_eq!(registry.resolve_active_theme(true), &GRAPHITE);
    assert!(registry.templates().is_empty());
    assert!(registry.keymaps().is_empty());
    assert_eq!(registry.selected_keymap_id(), None);
    assert!(
        registry
            .active_keymap()
            .bindings
            .iter()
            .all(|b| matches!(b.source, BindingSource::Builtin))
    );
}

#[test]
fn etc_bundle_load_unpacked_dir_and_packed_oplugin_match_and_teardown() {
    let dir = starter_bundle_dir();
    assert_starter_bundle_lifecycle(&dir, PluginSourceKind::Directory);

    let scratch = Scratch::new();
    let oplugin_path = scratch.path().join("example.omnia.starter-bundle.oplugin");
    pack_oplugin(&dir, &oplugin_path).unwrap();
    assert_starter_bundle_lifecycle(&oplugin_path, PluginSourceKind::ZipArchive);

    // Directory source and packed .oplugin source yield identical Level 0 payloads (`EINV9`, `ED8`).
    let dir_src = PluginSource::open(&dir).unwrap();
    let zip_src = PluginSource::open(&oplugin_path).unwrap();
    let from_dir = LoadedBundle::from_source(&dir_src).unwrap();
    let from_zip = LoadedBundle::from_source(&zip_src).unwrap();
    assert_eq!(from_dir.manifest, from_zip.manifest);
    assert_eq!(from_dir.part_source_ids, from_zip.part_source_ids);
    assert_eq!(from_dir.themes, from_zip.themes);
    assert_eq!(from_dir.templates, from_zip.templates);
    assert_eq!(from_dir.keymaps, from_zip.keymaps);
}

// ============================================================================
// ED12: Deterministic keymap conflict resolution & UINV4 bare-key enforcement
// ============================================================================

#[test]
fn ed12_default_builtins_have_no_internal_conflicts() {
    let builtins = default_builtin_bindings();
    assert!(!builtins.is_empty());
    let resolved = resolve_keymap_preset(None, KeymapConflictPolicy::BuiltinWins);
    assert!(resolved.conflicts.is_empty());
    assert_eq!(resolved.bindings.len(), builtins.len());
}

#[test]
fn ed12_keymap_conflict_resolution_builtin_wins_vs_selected_preset_wins() {
    let scratch = Scratch::new();
    let dir = scratch.path().join("conflict-keymap-bundle");
    write_file(
        &dir,
        "plugin.toml",
        br#"schema = 1
id = "example.omnia.keymap-conflicts"
name = "Conflict Keymap Test"
version = "0.1.0"
api = "^0.1"
level = "bundle"

[permissions]
capabilities = ["bundle.keymaps"]

[contributions.bundles]
keymaps = ["assets/keymaps/mixed.toml"]
"#,
    );
    write_file(
        &dir,
        "assets/keymaps/mixed.toml",
        br#"schema = 1
id = "mixed"
name = "Mixed Preset"

# 1. Exact conflict with built-in Workspace ctrl-s
[[bindings]]
keys = "ctrl-s"
action = "file.save_as"
context = "Workspace"

# 2. Co-active parent Shell conflict with built-in Workspace ctrl-z
[[bindings]]
keys = "ctrl-z"
action = "edit.redo"
context = "Shell"

# 3. Chord prefix conflict with built-in Shell ctrl-n
[[bindings]]
keys = "ctrl-n k"
action = "file.open"
context = "Shell"

# 4. UINV4 bare-key violation (unmodified letter in Workspace)
[[bindings]]
keys = "r"
action = "edit.rotate"
context = "Workspace"

# 5. Valid non-conflicting binding
[[bindings]]
keys = "f9"
action = "view.zoom_fit"
context = "Workspace"

# 6. Duplicate/conflicting second binding for f9 inside the same preset (modifier normalization)
[[bindings]]
keys = "shift-ctrl-s"
action = "file.save"
context = "Workspace"

[[bindings]]
keys = "ctrl-shift-s"
action = "file.close_tab"
context = "Workspace"
"#,
    );

    let source = PluginSource::open(&dir).unwrap();
    let mut registry = Level0Registry::new();
    registry.enable_from_source(&source).unwrap();

    let preset_id = "example.omnia.keymap-conflicts:mixed";
    let preset = registry.keymap(preset_id).unwrap();

    // Policy A: BuiltinWins -> all built-in conflicts and UINV4 violations are skipped and logged;
    // only non-conflicting `f9` is admitted.
    let builtin_wins = resolve_keymap_preset(Some(preset), KeymapConflictPolicy::BuiltinWins);
    assert!(
        builtin_wins.bindings.iter().any(|b| {
            matches!(&b.source, BindingSource::Plugin { preset_id: pid } if pid == preset_id)
                && b.binding.keys.canonical_string() == "f9"
                && b.binding.action == "view.zoom_fit"
        }),
        "non-conflicting f9 binding must be admitted"
    );
    assert!(
        builtin_wins.bindings.iter().any(|b| {
            matches!(b.source, BindingSource::Builtin)
                && b.binding.keys.canonical_string() == "ctrl-s"
                && b.binding.action == "file.save"
        }),
        "built-in ctrl-s must win under BuiltinWins"
    );
    assert_eq!(builtin_wins.conflicts.len(), 6);
    assert_eq!(
        builtin_wins.conflicts[0].reason,
        KeymapConflictReason::ConflictWithBuiltin
    );
    assert_eq!(
        builtin_wins.conflicts[3].reason,
        KeymapConflictReason::BareKeyDisallowed
    );

    // Policy B: SelectedPresetWins -> valid non-UINV4-violating preset bindings override built-ins
    // (logging OverriddenBuiltin), while intra-preset conflicts (ctrl-shift-s after shift-ctrl-s)
    // and UINV4 bare-key violations are still skipped deterministically!
    let preset_wins = registry
        .select_keymap(Some(preset_id), KeymapConflictPolicy::SelectedPresetWins)
        .unwrap();
    assert!(preset_wins.bindings.iter().any(|b| {
        matches!(&b.source, BindingSource::Plugin { preset_id: pid } if pid == preset_id)
            && b.binding.keys.canonical_string() == "ctrl-s"
            && b.binding.action == "file.save_as"
    }));
    assert!(preset_wins.bindings.iter().any(|b| {
        matches!(&b.source, BindingSource::Plugin { preset_id: pid } if pid == preset_id)
            && b.binding.keys.canonical_string() == "ctrl-shift-s"
            && b.binding.action == "file.save"
    }));
    assert!(!preset_wins.bindings.iter().any(|b| {
        matches!(&b.source, BindingSource::Plugin { .. }) && b.binding.action == "file.close_tab"
    }));
    assert!(
        preset_wins
            .conflicts
            .iter()
            .any(|c| c.reason == KeymapConflictReason::OverriddenBuiltin && c.keys == "ctrl-s")
    );
    assert!(preset_wins.conflicts.iter().any(|c| {
        c.reason == KeymapConflictReason::ConflictWithPresetBinding
            && c.skipped_action == "file.close_tab"
    }));
    assert!(
        preset_wins
            .conflicts
            .iter()
            .any(|c| c.reason == KeymapConflictReason::BareKeyDisallowed && c.keys == "r")
    );
}

#[test]
fn ed12_multi_preset_resolution_is_order_independent() {
    let make_preset = |plugin: &str, id: &str, action: &str| omnia_plugin::RegisteredKeymap {
        namespaced_id: format!("{plugin}:{id}"),
        plugin_id: PluginId::parse(plugin).unwrap(),
        local_id: id.parse().unwrap(),
        name: id.to_owned(),
        description: String::new(),
        bindings: vec![KeyBindingSpec {
            keys: KeyChord::parse("f9", "test").unwrap(),
            action: action.to_owned(),
            context: Some(KeyContextName::Workspace),
        }],
    };
    let a = make_preset("example.omnia.alpha", "km", "view.zoom_fit");
    let b = make_preset("example.omnia.beta", "km", "view.zoom_area");

    let ab = resolve_keymap_presets(&[&a, &b], KeymapConflictPolicy::BuiltinWins);
    let ba = resolve_keymap_presets(&[&b, &a], KeymapConflictPolicy::BuiltinWins);
    assert_eq!(
        ab, ba,
        "EINV9/ED12: preset input slice order must not matter"
    );
    assert_eq!(ab.conflicts.len(), 1);
    assert_eq!(ab.conflicts[0].winning_action, "view.zoom_fit");
    assert_eq!(ab.conflicts[0].skipped_action, "view.zoom_area");
}

// ============================================================================
// Theme validation & built-in protection
// ============================================================================

#[test]
fn theme_loader_rejects_invalid_tokens_colors_cycles_and_builtin_names() {
    let scratch = Scratch::new();
    let check_bad_theme = |label: &str, theme_toml: &str| -> BundleError {
        let dir = scratch.path().join(label);
        write_file(
            &dir,
            "plugin.toml",
            br#"schema = 1
id = "example.omnia.bad-theme"
name = "Bad Theme"
version = "0.1.0"
api = "^0.1"
level = "bundle"

[permissions]
capabilities = ["bundle.themes"]

[contributions.bundles]
themes = ["assets/themes/bad.toml"]
"#,
        );
        write_file(&dir, "assets/themes/bad.toml", theme_toml.as_bytes());
        let src = PluginSource::open(&dir).unwrap();
        LoadedBundle::from_source(&src).unwrap_err()
    };

    assert!(matches!(
        check_bad_theme(
            "unknown_token",
            "schema = 1\nid = \"t\"\nname = \"T\"\n[tokens]\n\"no/such-token\" = \"#112233\"\n"
        ),
        BundleError::UnknownToken { .. }
    ));

    for bad_hex in ["112233", "#123", "#12345", "#GGGGGG", "rgb(1, 2, 3)"] {
        let toml = format!(
            "schema = 1\nid = \"t\"\nname = \"T\"\n[tokens]\n\"accent/mint\" = \"{bad_hex}\"\n"
        );
        assert!(
            matches!(
                check_bad_theme(&format!("bad_hex_{bad_hex}"), &toml),
                BundleError::InvalidColor { .. }
            ),
            "expected InvalidColor for {bad_hex:?}"
        );
    }

    assert!(matches!(
        check_bad_theme(
            "cycle",
            "schema = 1\nid = \"t\"\nname = \"T\"\n[tokens]\n\"focus/ring\" = \"stage/select\"\n\"stage/select\" = \"focus/ring\"\n"
        ),
        BundleError::TokenCycle { .. }
    ));

    for reserved in ["Graphite", "gray", "System", "Match System"] {
        let toml = format!(
            "schema = 1\nid = \"t\"\nname = \"{reserved}\"\n[tokens]\n\"accent/mint\" = \"#112233\"\n"
        );
        assert!(matches!(
            check_bad_theme(&format!("reserved_{reserved}"), &toml),
            BundleError::ReservedThemeName { .. }
        ));
    }

    assert!(matches!(
        check_bad_theme(
            "missing_none",
            "schema = 1\nid = \"t\"\nname = \"T\"\nbase = \"none\"\n[tokens]\n\"accent/mint\" = \"#112233\"\n"
        ),
        BundleError::InvalidAsset { .. }
    ));
}

#[test]
fn theme_full_39_tokens_base_none_succeeds() {
    let scratch = Scratch::new();
    let dir = scratch.path().join("full-none-theme");
    write_file(
        &dir,
        "plugin.toml",
        br#"schema = 1
id = "example.omnia.full-theme"
name = "Full Theme"
version = "0.1.0"
api = "^0.1"
level = "bundle"

[permissions]
capabilities = ["bundle.themes"]

[contributions.bundles]
themes = ["assets/themes/full.toml"]
"#,
    );
    let mut toml = String::from(
        "schema = 1\nid = \"full\"\nname = \"Full Custom\"\nbase = \"none\"\n\n[tokens]\n",
    );
    for (name, _) in Theme::tokens(&GRAPHITE) {
        toml.push_str(&format!("\"{name}\" = \"#123456\"\n"));
    }
    write_file(&dir, "assets/themes/full.toml", toml.as_bytes());
    let src = PluginSource::open(&dir).unwrap();
    let bundle = LoadedBundle::from_source(&src).unwrap();
    let registered = &bundle.themes[0];
    let resolved = registered.resolve(true);
    for (_, c) in resolved.tokens() {
        assert!((c.r - f32::from(0x12u8) / 255.0).abs() < 1e-6);
        assert!((c.g - f32::from(0x34u8) / 255.0).abs() < 1e-6);
        assert!((c.b - f32::from(0x56u8) / 255.0).abs() < 1e-6);
        assert!((c.a - 1.0).abs() < 1e-6);
    }
}

// ============================================================================
// Security, atomicity, workspace trust (EINV8), and duplicate refusal
// ============================================================================

#[test]
fn einv8_untrusted_workspace_bundle_refused_until_trusted() {
    let scratch = Scratch::new();
    let workspace = scratch.path().join("ws");
    let ws_bundle_dir = PluginDirs::workspace_plugins_dir(&workspace).join("starter-bundle");
    copy_dir_recursive(&starter_bundle_dir(), &ws_bundle_dir);

    let cfg = DiscoveryConfig::default().with_workspace_root(&workspace);
    let mut host = PluginHost::discover(cfg, TrustStore::new()).unwrap();
    let bundle_id = PluginId::parse("example.omnia.starter-bundle").unwrap();
    assert_eq!(
        host.get(&bundle_id).unwrap().state,
        PluginState::UntrustedWorkspace
    );

    let mut registry = Level0Registry::new();
    let errors = registry.sync_from_host(&host);
    assert!(errors.is_empty());
    assert!(!registry.is_enabled(&bundle_id));
    assert_eq!(registry.catalog().len(), Catalog::builtin().len());
    assert!(matches!(
        registry.enable_record(host.get(&bundle_id).unwrap(), host.config().load_options),
        Err(BundleError::PluginNotRunnable { .. })
    ));

    host.trust_workspace().unwrap();
    assert_eq!(host.get(&bundle_id).unwrap().state, PluginState::Ready);
    let errors = registry.sync_from_host(&host);
    assert!(errors.is_empty());
    assert!(registry.is_enabled(&bundle_id));
    assert_eq!(registry.catalog().len(), Catalog::builtin().len() + 3);
}

#[test]
fn hostile_parts_bad_template_and_atomic_enable_refusal() {
    let scratch = Scratch::new();
    let mut registry = Level0Registry::new();

    // Enable the valid starter bundle first.
    let starter_src = PluginSource::open(&starter_bundle_dir()).unwrap();
    registry.enable_from_source(&starter_src).unwrap();
    let before_len = registry.catalog().len();

    // Build a second bundle with a hostile `.olib` containing `.control` in SPICE (`PK10`).
    let bad_part_toml = br#"schema = 1
id = "bad-diode"
name = "Bad Diode"
category = "Diodes"
[symbol]
builtin = "Diode-COM-Standard"
[[pins]]
number = "1"
name = "a"
role = "passive"
[[pins]]
number = "2"
name = "k"
role = "passive"
[sim]
kind = "model"
spice_prefix = "D"
entry = "D1"
spice = ".model D1 D(IS=1e-14)\n.control\nshell rm -rf /\n.endc\n"
pins = ["1", "2"]
"#;
    let bad_bundle_dir = scratch.path().join("bad-bundle");
    write_file(
        &bad_bundle_dir,
        "plugin.toml",
        br#"schema = 1
id = "example.omnia.hostile-bundle"
name = "Hostile Bundle"
version = "0.1.0"
api = "^0.1"
level = "bundle"
[permissions]
capabilities = ["bundle.parts", "bundle.themes"]
[contributions.bundles]
parts = ["assets/parts/bad.olib"]
themes = ["assets/themes/ok.toml"]
"#,
    );
    fs::create_dir_all(bad_bundle_dir.join("assets/parts")).unwrap();
    {
        use std::io::Write;
        use zip::write::SimpleFileOptions;
        use zip::{CompressionMethod, ZipWriter};

        let file = fs::File::create(bad_bundle_dir.join("assets/parts/bad.olib")).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("manifest.toml", opts).unwrap();
        zip.write_all(b"schema = 1\nid = \"badpack\"\nname = \"Bad Pack\"\nversion = \"0.1.0\"\n")
            .unwrap();
        zip.start_file("parts/diodes/bad.toml", opts).unwrap();
        zip.write_all(bad_part_toml).unwrap();
        zip.finish().unwrap();
    }
    write_file(
        &bad_bundle_dir,
        "assets/themes/ok.toml",
        b"schema = 1\nid = \"ok\"\nname = \"OK\"\n[tokens]\n\"accent/mint\" = \"#112233\"\n",
    );

    let bad_src = PluginSource::open(&bad_bundle_dir).unwrap();
    assert!(registry.enable_from_source(&bad_src).is_err());
    // Atomic refusal: starter bundle remains mounted and `ok` theme was never registered.
    assert_eq!(registry.catalog().len(), before_len);
    assert!(registry.theme("example.omnia.hostile-bundle:ok").is_none());

    // Template referencing unknown SymbolId(999) is refused cleanly.
    let bad_tpl_dir = scratch.path().join("bad-tpl");
    write_file(
        &bad_tpl_dir,
        "plugin.toml",
        br#"schema = 1
id = "example.omnia.bad-tpl"
name = "Bad Template"
version = "0.1.0"
api = "^0.1"
level = "bundle"
[permissions]
capabilities = ["bundle.templates"]
[contributions.bundles]
templates = ["assets/templates/broken.omnia"]
"#,
    );
    write_file(
        &bad_tpl_dir,
        "assets/templates/broken.omnia",
        br#"(
    version: 2,
    revision: 0,
    parts: [
        Some((
            symbol: 999,
            at: (0, 0),
            orient: 0,
            designator: "U1",
            value: "",
            local_pins: [(0, 0)],
            local_bounds: ((0, 0), (0, 0)),
        )),
    ],
    wires: [],
    labels: [],
)"#,
    );
    let bad_tpl_src = PluginSource::open(&bad_tpl_dir).unwrap();
    assert!(matches!(
        LoadedBundle::from_source(&bad_tpl_src),
        Err(BundleError::UnknownTemplateSymbol { .. })
    ));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]

    #[test]
    fn einv9_shuffled_enable_order_produces_identical_registry_state(reverse in any::<bool>()) {
        let scratch = Scratch::new();
        let make_bundle = |folder: &str, id: &str, theme_id: &str| -> PathBuf {
            let dir = scratch.path().join(folder);
            write_file(
                &dir,
                "plugin.toml",
                format!(
                    "schema = 1\nid = \"{id}\"\nname = \"Bundle {id}\"\nversion = \"0.1.0\"\napi = \"^0.1\"\nlevel = \"bundle\"\n[permissions]\ncapabilities = [\"bundle.themes\", \"bundle.keymaps\"]\n[contributions.bundles]\nthemes = [\"assets/themes/{theme_id}.toml\"]\nkeymaps = [\"assets/keymaps/km.toml\"]\n"
                ).as_bytes(),
            );
            write_file(
                &dir,
                &format!("assets/themes/{theme_id}.toml"),
                format!("schema = 1\nid = \"{theme_id}\"\nname = \"Theme {theme_id}\"\n[tokens]\n\"accent/mint\" = \"#22AA88\"\n").as_bytes(),
            );
            write_file(
                &dir,
                "assets/keymaps/km.toml",
                b"schema = 1\nid = \"km\"\nname = \"KM\"\n[[bindings]]\nkeys = \"f9\"\naction = \"view.zoom_fit\"\ncontext = \"Workspace\"\n",
            );
            dir
        };

        let a_dir = make_bundle("b_a", "example.omnia.bundle-a", "alpha");
        let b_dir = make_bundle("b_b", "example.omnia.bundle-b", "beta");

        let mut reg = Level0Registry::new();
        let src_a = PluginSource::open(&a_dir).unwrap();
        let src_b = PluginSource::open(&b_dir).unwrap();
        if reverse {
            reg.enable_from_source(&src_b).unwrap();
            reg.enable_from_source(&src_a).unwrap();
        } else {
            reg.enable_from_source(&src_a).unwrap();
            reg.enable_from_source(&src_b).unwrap();
        }

        let enabled: Vec<String> = reg.enabled_plugins().map(|id| id.to_string()).collect();
        prop_assert_eq!(enabled, vec![
            "example.omnia.bundle-a".to_owned(),
            "example.omnia.bundle-b".to_owned(),
        ]);
        let theme_keys: Vec<String> = reg.themes().keys().cloned().collect();
        prop_assert_eq!(theme_keys, vec![
            "example.omnia.bundle-a:alpha".to_owned(),
            "example.omnia.bundle-b:beta".to_owned(),
        ]);
        let km_keys: Vec<String> = reg.keymaps().keys().cloned().collect();
        prop_assert_eq!(km_keys, vec![
            "example.omnia.bundle-a:km".to_owned(),
            "example.omnia.bundle-b:km".to_owned(),
        ]);
        let _unused: BTreeSet<()> = BTreeSet::new();
    }
}

#[test]
fn opart_bundle_mounts_resolves_and_tears_down_cleanly() {
    use omnia_parts::pack_opart;

    let scratch = Scratch::new();
    let opart_src = scratch.path().join("opart_src");
    write_file(
        &opart_src,
        "part.toml",
        br#"schema = 1
id = "custom-resistor"
name = "Custom Precision Resistor"
category = "Passives"
designator_prefix = "R"
primary_param = "resistance"

[symbol]
builtin = "Resistor-IEEE-Standard"

[[pins]]
number = "1"
name = "a"
role = "passive"

[[pins]]
number = "2"
name = "b"
role = "passive"

[params.resistance]
kind = "real"
unit = "ohm"
default = "4.7k"
min = "1e-6"

[sim]
kind = "primitive"
primitive = "resistor"
pins = ["1", "2"]
"#,
    );

    let bundle_dir = scratch.path().join("opart-bundle");
    write_file(
        &bundle_dir,
        "plugin.toml",
        br#"schema = 1
id = "example.omnia.opart-bundle"
name = "Opart Bundle"
version = "0.1.0"
api = "^0.1"
level = "bundle"

[permissions]
capabilities = ["bundle.parts"]

[contributions.bundles]
parts = ["assets/parts/custom-resistor.opart"]
"#,
    );
    fs::create_dir_all(bundle_dir.join("assets/parts")).unwrap();
    pack_opart(
        &opart_src,
        &bundle_dir.join("assets/parts/custom-resistor.opart"),
    )
    .unwrap();

    let src = PluginSource::open(&bundle_dir).unwrap();
    let mut registry = Level0Registry::new();
    registry.enable_from_source(&src).unwrap();
    let part = registry
        .catalog()
        .resolve("custom:custom-resistor")
        .unwrap();
    assert_eq!(&*part.embedded.name, "Custom Precision Resistor");

    let id = PluginId::parse("example.omnia.opart-bundle").unwrap();
    assert!(registry.disable(&id).unwrap());
    assert!(!registry.disable(&id).unwrap());
    assert!(matches!(
        registry.catalog().resolve("custom:custom-resistor"),
        Err(LibraryError::MissingEntry(_))
    ));
}

#[test]
fn review_p1_1_split_light_theme_defaults_to_gray_base() {
    let scratch = Scratch::new();
    let dir = scratch.path().join("split-default-base");
    write_file(
        &dir,
        "plugin.toml",
        br#"schema = 1
id = "example.omnia.split-base"
name = "Split Base Theme"
version = "0.1.0"
api = "^0.1"
level = "bundle"

[permissions]
capabilities = ["bundle.themes"]

[contributions.bundles]
themes = ["assets/themes/split.toml"]
"#,
    );
    write_file(
        &dir,
        "assets/themes/split.toml",
        br##"schema = 1
id = "split"
name = "Split Defaults"

[dark.tokens]
"accent/mint" = "#4EE0A8"

[light.tokens]
"accent/mint" = "#1E7A56"
"##,
    );

    let src = PluginSource::open(&dir).unwrap();
    let bundle = LoadedBundle::from_source(&src).unwrap();
    let theme = &bundle.themes[0];
    let dark = theme.resolve(true);
    let light = theme.resolve(false);

    // Omitting `base` under `[dark]` inherits GRAPHITE; omitting `base` under `[light]` inherits
    // GRAY (not GRAPHITE).
    assert_eq!(dark.bg_backdrop, GRAPHITE.bg_backdrop);
    assert_eq!(dark.text_primary, GRAPHITE.text_primary);
    assert_eq!(light.bg_backdrop, GRAY.bg_backdrop);
    assert_eq!(light.text_primary, GRAY.text_primary);
    assert_ne!(light.bg_backdrop, GRAPHITE.bg_backdrop);
}

#[test]
fn review_p1_2_einv8_post_discovery_tamper_or_swap_refused_in_enable_record_and_sync() {
    let scratch = Scratch::new();
    let plugins_dir = scratch.path().join("plugins");
    let bundle_dir = plugins_dir.join("tamper-bundle");

    write_file(
        &bundle_dir,
        "plugin.toml",
        br#"schema = 1
id = "example.omnia.tamper-test"
name = "Tamper Test"
version = "0.1.0"
api = "^0.1"
level = "bundle"

[permissions]
capabilities = ["bundle.themes"]

[contributions.bundles]
themes = ["assets/themes/slate.toml"]
"#,
    );
    write_file(
        &bundle_dir,
        "assets/themes/slate.toml",
        b"schema = 1\nid = \"slate\"\nname = \"Slate\"\n[tokens]\n\"accent/mint\" = \"#112233\"\n",
    );

    let cfg = DiscoveryConfig::default().with_user_plugins_dir(&plugins_dir);
    let host = PluginHost::discover(cfg, TrustStore::new()).unwrap();
    let id = PluginId::parse("example.omnia.tamper-test").unwrap();
    let rec = host.get(&id).unwrap().clone();
    assert_eq!(rec.state, PluginState::Ready);

    // Case 1: Tamper with an asset file on disk after discovery (same plugin_id, changed tree_digest).
    write_file(
        &bundle_dir,
        "assets/themes/slate.toml",
        b"schema = 1\nid = \"slate\"\nname = \"Slate\"\n[tokens]\n\"accent/mint\" = \"#445566\"\n",
    );

    let mut registry = Level0Registry::new();
    assert!(matches!(
        registry.enable_record(&rec, host.config().load_options),
        Err(BundleError::SourceMismatch { .. })
    ));
    let sync_errors = registry.sync_from_host(&host);
    assert!(matches!(
        sync_errors.get(&id),
        Some(BundleError::SourceMismatch { .. })
    ));
    assert!(!registry.is_enabled(&id));
    assert!(registry.themes().is_empty());

    // Case 2: Swap manifest `id` at `record.path` after discovery.
    write_file(
        &bundle_dir,
        "plugin.toml",
        br#"schema = 1
id = "example.omnia.swapped-id"
name = "Swapped"
version = "0.1.0"
api = "^0.1"
level = "bundle"

[permissions]
capabilities = ["bundle.themes"]

[contributions.bundles]
themes = ["assets/themes/slate.toml"]
"#,
    );
    assert!(matches!(
        registry.enable_record(&rec, host.config().load_options),
        Err(BundleError::SourceMismatch { .. })
    ));
    let sync_errors = registry.sync_from_host(&host);
    assert!(matches!(
        sync_errors.get(&id),
        Some(BundleError::SourceMismatch { .. })
    ));
    assert!(!registry.is_enabled(&id));
    assert!(registry.themes().is_empty());
}

#[test]
fn duplicate_asset_ids_within_bundle_are_refused() {
    let scratch = Scratch::new();

    let dup_theme = scratch.path().join("dup-theme");
    write_file(
        &dup_theme,
        "plugin.toml",
        br#"schema = 1
id = "example.omnia.dup-theme"
name = "Dup Theme"
version = "0.1.0"
api = "^0.1"
level = "bundle"
[permissions]
capabilities = ["bundle.themes"]
[contributions.bundles]
themes = ["assets/themes/a.toml", "assets/themes/b.toml"]
"#,
    );
    write_file(
        &dup_theme,
        "assets/themes/a.toml",
        b"schema = 1\nid = \"same\"\nname = \"Same A\"\n[tokens]\n\"accent/mint\" = \"#112233\"\n",
    );
    write_file(
        &dup_theme,
        "assets/themes/b.toml",
        b"schema = 1\nid = \"same\"\nname = \"Same B\"\n[tokens]\n\"accent/mint\" = \"#445566\"\n",
    );
    let src = PluginSource::open(&dup_theme).unwrap();
    assert!(matches!(
        LoadedBundle::from_source(&src),
        Err(BundleError::DuplicateAssetId { kind: "theme", .. })
    ));

    let dup_keymap = scratch.path().join("dup-keymap");
    write_file(
        &dup_keymap,
        "plugin.toml",
        br#"schema = 1
id = "example.omnia.dup-keymap"
name = "Dup Keymap"
version = "0.1.0"
api = "^0.1"
level = "bundle"
[permissions]
capabilities = ["bundle.keymaps"]
[contributions.bundles]
keymaps = ["assets/keymaps/a.toml", "assets/keymaps/b.toml"]
"#,
    );
    write_file(
        &dup_keymap,
        "assets/keymaps/a.toml",
        b"schema = 1\nid = \"same\"\nname = \"Same A\"\n",
    );
    write_file(
        &dup_keymap,
        "assets/keymaps/b.toml",
        b"schema = 1\nid = \"same\"\nname = \"Same B\"\n",
    );
    let src = PluginSource::open(&dup_keymap).unwrap();
    assert!(matches!(
        LoadedBundle::from_source(&src),
        Err(BundleError::DuplicateAssetId { kind: "keymap", .. })
    ));

    let dup_tpl = scratch.path().join("dup-tpl");
    write_file(
        &dup_tpl,
        "plugin.toml",
        br#"schema = 1
id = "example.omnia.dup-tpl"
name = "Dup Template"
version = "0.1.0"
api = "^0.1"
level = "bundle"
[permissions]
capabilities = ["bundle.templates"]
[contributions.bundles]
templates = ["assets/templates/a/rc.omnia", "assets/templates/b/rc.omnia"]
"#,
    );
    let doc_bytes = build_rc_lowpass_doc_bytes();
    write_file(&dup_tpl, "assets/templates/a/rc.omnia", &doc_bytes);
    write_file(&dup_tpl, "assets/templates/b/rc.omnia", &doc_bytes);
    let src = PluginSource::open(&dup_tpl).unwrap();
    assert!(matches!(
        LoadedBundle::from_source(&src),
        Err(BundleError::DuplicateAssetId {
            kind: "template",
            ..
        })
    ));
}
