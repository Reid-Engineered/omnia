//! Integration, security and determinism tests for `omnia-plugin` (`E1.1`: `EINV1`, `EINV9`,
//! `EINV10`, `ETC-hostile-oplugin`, `EK1`–`EK4`, `ED8`, `ED12`).

use std::fs;
use std::io::{self, Cursor, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

use omnia_plugin::{
    ApiRequirement, ArchiveLimits, Capability, HOST_API_VERSION, LoadOptions, LocalId,
    MAX_ARCHIVE_STANDARD, MAX_ENTRIES, MAX_PATH_BYTES, MAX_PATH_DEPTH, MAX_TOTAL_PATH_BYTES,
    ManifestOptions, PluginError, PluginId, PluginLevel, PluginManifest, PluginSource,
    PluginSourceKind, SCHEMA_VERSION, Sha256Digest, hash_directory_tree, pack_oplugin,
    pack_oplugin_bytes, pack_oplugin_with_options, sha256_bytes,
};
use proptest::prelude::*;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

const BUNDLE_MANIFEST: &str = r#"
schema = 1
id = "example.omnia.starter-bundle"
name = "Starter Bundle"
version = "0.1.0"
api = "^0.1"
level = "bundle"
description = "Declarative starter bundle for tests"
license = "MIT"
categories = ["themes", "libraries"]

[permissions]
capabilities = ["bundle.parts", "bundle.themes", "bundle.templates", "bundle.keymaps"]

[contributions.bundles]
parts = ["assets/parts/starter.olib"]
themes = ["assets/themes/slate.toml"]
templates = ["assets/templates/amp.omnia"]
keymaps = ["assets/keymaps/cad.toml"]
"#;

const WASM_MANIFEST: &str = r#"
schema = 1
id = "example.omnia.bom-csv"
name = "BOM CSV Exporter"
version = "0.2.1"
api = "^0.1"
level = "wasm"
description = "Exports deterministic BOM CSV"
author = "Omnia Contributors"
license = "Apache-2.0"
homepage = "https://example.org/bom-csv"
repository = "https://example.org/bom-csv.git"
categories = ["exporters", "erc"]

[permissions]
capabilities = ["doc.read", "circuit.read", "erc.contribute", "fs.export", "ui.panel"]
net.hosts = ["Example.ORG", "api.example.org"]
memory_mib = 128

[[contributions.commands]]
id = "export-bom"
title = "Export BOM"
description = "Writes a deterministic CSV BOM"

[[contributions.erc]]
id = "missing-value"
title = "Missing component value"

[[contributions.exporters]]
id = "csv"
title = "CSV BOM"
extension = "csv"

[[contributions.panels]]
id = "bom-preview"
title = "BOM Preview"
"#;

const SIDECAR_MANIFEST: &str = r#"
schema = 1
id = "org.reid-engineered.spectare"
name = "Spectare Workbench"
version = "0.1.0"
api = "^0.1"
level = "sidecar"
description = "Out-of-process native workbench"
license = "MIT"

[sidecar.targets]
linux-x86_64 = "spectare-sidecar"
windows-x86_64 = "spectare-sidecar.exe"

[signature]
algorithm = "ed25519"
key_id = "reid-2026"
value = "deadbeef"

[permissions]
capabilities = ["doc.read", "ui.workbench", "sidecar.exec", "sidecar.surface"]

[[contributions.workbenches]]
id = "spectare"
title = "Spectare"
surface = true
"#;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "omnia-e11-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("{error}"),
            }
        }
    }

    fn populate<'a>(
        &self,
        dir: &str,
        files: impl IntoIterator<Item = (&'a str, &'a [u8])>,
    ) -> PathBuf {
        let root = self.0.join(dir);
        fs::create_dir_all(&root).unwrap();
        for (name, bytes) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        root
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn zip_bytes<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a [u8])>,
    method: CompressionMethod,
    date: DateTime,
) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        .compression_method(method)
        .last_modified_time(date);
    for (path, bytes) in files {
        zip.start_file(path, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn stored<'a>(files: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> Vec<u8> {
    zip_bytes(files, CompressionMethod::Stored, DateTime::default())
}

struct DirectoryLink(PathBuf);

impl DirectoryLink {
    fn new(link: PathBuf, target: &Path) -> Self {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, &link).unwrap();
        #[cfg(windows)]
        {
            let output = Command::new("cmd.exe")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(&link)
                .arg(target)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        Self(link)
    }
}

impl Drop for DirectoryLink {
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = fs::remove_file(&self.0);
        #[cfg(windows)]
        let _ = fs::remove_dir(&self.0);
    }
}

#[test]
fn einv1_dependency_boundaries() {
    let forbidden = ["gpui", "gpui_platform", "omnia-canvas", "omnia-app"];
    let output = Command::new(env!("CARGO"))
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
            "omnia-plugin",
        ])
        .output()
        .expect("run cargo tree for EINV1");
    assert!(
        output.status.success(),
        "cargo tree failed for omnia-plugin: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    for name in String::from_utf8(output.stdout)
        .expect("UTF-8 cargo tree output")
        .lines()
        .filter_map(|line| line.split_whitespace().next())
    {
        assert!(
            name != "gpui" && !name.starts_with("gpui_") && !forbidden.contains(&name),
            "EINV1 violated: omnia-plugin depends on {name}"
        );
    }
}

#[test]
fn etc_hostile_oplugin() {
    // 1. Path traversal entry: ../escape.wasm
    let traversal = stored([
        ("plugin.toml", WASM_MANIFEST.as_bytes()),
        ("../escape.wasm", b"\0asm\x01\0\0\0"),
    ]);
    assert!(matches!(
        PluginSource::from_zip(traversal.as_slice()),
        Err(PluginError::UnsafePath(path)) if path == "../escape.wasm"
    ));

    // 2. 150:1 zero-filled ZIP bomb (150 KiB of zeroes deflates well past 100:1)
    let zeroes = vec![0u8; 150_000];
    let bomb = zip_bytes(
        [
            ("plugin.toml", WASM_MANIFEST.as_bytes()),
            ("wasm/plugin.wasm", zeroes.as_slice()),
        ],
        CompressionMethod::Deflated,
        DateTime::default(),
    );
    assert!(matches!(
        PluginSource::from_zip(bomb.as_slice()),
        Err(PluginError::ExpansionRatio { path, max_ratio: 100 }) if path == "wasm/plugin.wasm"
    ));

    // 3. Symlink entry inside ZIP
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.start_file("plugin.toml", options).unwrap();
    zip.write_all(WASM_MANIFEST.as_bytes()).unwrap();
    zip.add_symlink("wasm/plugin.wasm", "../outside.wasm", options)
        .unwrap();
    let with_symlink = zip.finish().unwrap().into_inner();
    assert!(matches!(
        PluginSource::from_zip(with_symlink.as_slice()),
        Err(PluginError::Link(path)) if path == "wasm/plugin.wasm"
    ));

    // 4. Invalid plugin_id (EK2)
    let bad_id_manifest = WASM_MANIFEST.replace("example.omnia.bom-csv", "Bad_Plugin");
    let bad_id = stored([
        ("plugin.toml", bad_id_manifest.as_bytes()),
        ("wasm/plugin.wasm", b"\0asm\x01\0\0\0"),
    ]);
    assert!(matches!(
        PluginSource::from_zip(bad_id.as_slice()),
        Err(PluginError::InvalidPluginId(id)) if id == "Bad_Plugin"
    ));

    // 5. Unknown schema = 99 (including unknown future fields)
    let future_schema = r#"
schema = 99
id = "example.omnia.future"
name = "Future Plugin"
version = "1.0.0"
api = "^0.1"
level = "bundle"
future_only_field = "must still report UnsupportedSchemaVersion"
"#;
    let bad_schema = stored([("plugin.toml", future_schema.as_bytes())]);
    assert!(matches!(
        PluginSource::from_zip(bad_schema.as_slice()),
        Err(PluginError::UnsupportedSchemaVersion(99))
    ));
}

#[test]
fn einv10_rejects_unsafe_paths_depth_duplicates_and_bad_zip() {
    for path in [
        "../escape.wasm",
        "assets/../escape.wasm",
        "/escape.wasm",
        "C:/escape.wasm",
        "x:y",
        "sub\\file",
        "sub//file",
        "sub/./file",
        "sub/\x07bell",
    ] {
        let zip = stored([
            ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
            (path, &b""[..]),
        ]);
        assert!(
            matches!(
                PluginSource::from_zip(zip.as_slice()),
                Err(PluginError::UnsafePath(_))
            ),
            "expected UnsafePath for {path:?}"
        );
    }

    // Depth 8 is allowed (8 components); depth 9 is refused (EK3).
    let depth8 = "a/b/c/d/e/f/g/h";
    let ok_depth = stored([("plugin.toml", BUNDLE_MANIFEST.as_bytes()), (depth8, b"ok")]);
    assert!(PluginSource::from_zip(ok_depth.as_slice()).is_ok());

    let depth9 = "a/b/c/d/e/f/g/h/i";
    let too_deep = stored([
        ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
        (depth9, b"deep"),
    ]);
    assert!(matches!(
        PluginSource::from_zip(too_deep.as_slice()),
        Err(PluginError::PathTooDeep { depth: 9, max, .. }) if max == MAX_PATH_DEPTH
    ));

    // Exact duplicate ZIP path
    let mut duplicate = stored([
        ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
        ("aa", &b""[..]),
        ("bb", &b""[..]),
    ]);
    for (offset, marker) in [(30, b"PK\x03\x04"), (46, b"PK\x01\x02")] {
        let start = duplicate
            .windows(4)
            .rposition(|bytes| bytes == marker)
            .unwrap()
            + offset;
        duplicate[start..start + 2].copy_from_slice(b"aa");
    }
    assert!(matches!(
        PluginSource::from_zip(duplicate.as_slice()),
        Err(PluginError::DuplicatePath(_))
    ));

    // Case-insensitive collision
    let case_collision = stored([
        ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
        ("assets/Theme.toml", b"a"),
        ("assets/theme.toml", b"b"),
    ]);
    assert!(matches!(
        PluginSource::from_zip(case_collision.as_slice()),
        Err(PluginError::DuplicatePath(_))
    ));

    // File vs directory prefix collision
    let prefix_collision = stored([
        ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
        ("assets", b"file"),
        ("assets/sub", b"nested"),
    ]);
    assert!(matches!(
        PluginSource::from_zip(prefix_collision.as_slice()),
        Err(PluginError::DuplicatePath(_))
    ));

    // Malformed / truncated ZIP
    let mut truncated = stored([("plugin.toml", BUNDLE_MANIFEST.as_bytes())]);
    truncated.truncate(truncated.len() - 10);
    assert!(matches!(
        PluginSource::from_zip(truncated.as_slice()),
        Err(PluginError::Zip(_))
    ));
    assert!(matches!(
        PluginSource::from_zip(&b"not a ZIP"[..]),
        Err(PluginError::Zip(_))
    ));
}

#[test]
fn einv10_rejects_entry_count_size_forged_header_and_utf8() {
    // 1,025 entries exceeds MAX_ENTRIES (1,024).
    let names: Vec<_> = (0..=MAX_ENTRIES).map(|i| format!("f{i}")).collect();
    let many = stored(names.iter().map(|p| (p.as_str(), &b""[..])));
    assert!(matches!(
        PluginSource::from_zip(many.as_slice()),
        Err(PluginError::TooManyEntries { limit }) if limit == MAX_ENTRIES
    ));

    // Compressed stream exceeding 16 MiB Standard limit is refused before reading past limit.
    let oversized_stream = vec![0u8; MAX_ARCHIVE_STANDARD as usize + 1];
    assert!(matches!(
        PluginSource::from_zip(oversized_stream.as_slice()),
        Err(PluginError::ArchiveTooLarge { limit, .. }) if limit == MAX_ARCHIVE_STANDARD
    ));

    // Forged uncompressed header claiming > 32 MiB entry (zero allocation of 33 MiB!).
    let mut forged_entry = stored([
        ("plugin.toml", WASM_MANIFEST.as_bytes()),
        ("wasm/plugin.wasm", b"small"),
    ]);
    let fake_size: u32 = (33 * 1024 * 1024) as u32;
    let lfh_pos = forged_entry
        .windows(4)
        .rposition(|b| b == b"PK\x03\x04")
        .unwrap();
    let cdh_pos = forged_entry
        .windows(4)
        .rposition(|b| b == b"PK\x01\x02")
        .unwrap();
    forged_entry[lfh_pos + 22..lfh_pos + 26].copy_from_slice(&fake_size.to_le_bytes());
    forged_entry[cdh_pos + 24..cdh_pos + 28].copy_from_slice(&fake_size.to_le_bytes());
    assert!(matches!(
        PluginSource::from_zip(forged_entry.as_slice()),
        Err(PluginError::EntryTooLarge { path, .. }) if path == "wasm/plugin.wasm"
    ));

    // Forged smaller uncompressed size in header (claims 1 byte, stream has 80 KiB).
    let payload = vec![b'A'; 80_000];
    let mut forged_small = zip_bytes(
        [
            ("plugin.toml", WASM_MANIFEST.as_bytes()),
            ("wasm/plugin.wasm", payload.as_slice()),
        ],
        CompressionMethod::Deflated,
        DateTime::default(),
    );
    let lfh_pos = forged_small
        .windows(4)
        .rposition(|b| b == b"PK\x03\x04")
        .unwrap();
    let cdh_pos = forged_small
        .windows(4)
        .rposition(|b| b == b"PK\x01\x02")
        .unwrap();
    forged_small[lfh_pos + 22..lfh_pos + 26].copy_from_slice(&1u32.to_le_bytes());
    forged_small[cdh_pos + 24..cdh_pos + 28].copy_from_slice(&1u32.to_le_bytes());
    assert!(matches!(
        PluginSource::from_zip(forged_small.as_slice()),
        Err(PluginError::SizeMismatch(_))
    ));

    // Total uncompressed overflow via custom tight limit (no huge allocation).
    let tight = ArchiveLimits {
        max_compressed: 1024 * 1024,
        max_uncompressed_total: 2048,
        max_entry_uncompressed: 1500,
        max_entries: 16,
        max_ratio: 100,
        max_path_depth: 8,
    };
    let blob = vec![b'x'; 1200];
    let total_over = stored([
        ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
        ("a.bin", blob.as_slice()),
        ("b.bin", blob.as_slice()),
    ]);
    assert!(matches!(
        PluginSource::from_zip_with_limits(total_over.as_slice(), tight),
        Err(PluginError::TotalTooLarge { limit: 2048, .. })
    ));

    // Invalid UTF-8 in plugin.toml
    let bad_utf8 = stored([("plugin.toml", &b"\xff\xfe"[..])]);
    assert!(matches!(
        PluginSource::from_zip(bad_utf8.as_slice()),
        Err(PluginError::NotUtf8 { path, offset: 0 }) if path == "plugin.toml"
    ));

    // Corrupt directory entry in ZIP reports its path
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.add_directory("assets/", opts).unwrap();
    zip.start_file("plugin.toml", opts).unwrap();
    zip.write_all(BUNDLE_MANIFEST.as_bytes()).unwrap();
    let mut bytes = zip.finish().unwrap().into_inner();
    let central = bytes.windows(4).position(|p| p == b"PK\x01\x02").unwrap();
    bytes[14] = 1;
    bytes[central + 16] = 1;
    assert!(matches!(
        PluginSource::from_zip(bytes.as_slice()),
        Err(PluginError::CorruptEntry { path, .. }) if path == "assets"
    ));
}

#[test]
fn einv10_rejects_links_inside_root_and_accepts_links_above_root() {
    let scratch = Scratch::new();
    let original = scratch.populate(
        "parent/plugin",
        [
            ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
            ("assets/parts/starter.olib", b"olib"),
            ("assets/themes/slate.toml", b"theme"),
            ("assets/templates/amp.omnia", b"template"),
            ("assets/keymaps/cad.toml", b"keymap"),
        ],
    );
    let alias = DirectoryLink::new(scratch.0.join("alias"), original.parent().unwrap());
    let root = alias.0.join("plugin");
    let source = PluginSource::open(&root).unwrap();
    assert_eq!(source.kind(), PluginSourceKind::Directory);
    assert_eq!(source.read("assets/themes/slate.toml").unwrap(), b"theme");

    let out = alias.0.join("starter.oplugin");
    let summary = pack_oplugin(&root, &out).unwrap();
    let packed = PluginSource::open(&out).unwrap();
    assert_eq!(packed.kind(), PluginSourceKind::ZipArchive);
    assert_eq!(packed.tree_digest().unwrap(), summary.tree_digest);

    // Now place a junction/symlink inside the plugin directory: must be refused on open & read.
    let target = scratch.populate("outside", [("secret.txt", &b"secret"[..])]);
    let inside_root = scratch.populate(
        "inside",
        [
            ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
            ("nested/file.txt", b"ok"),
        ],
    );
    let open_before = PluginSource::open(&inside_root).unwrap();
    let nested = inside_root.join("nested");
    fs::rename(&nested, scratch.0.join("moved")).unwrap();
    let link = DirectoryLink::new(nested, &target);

    assert!(matches!(
        PluginSource::open(&link.0),
        Err(PluginError::Link(_))
    ));
    assert!(matches!(
        PluginSource::open(&inside_root),
        Err(PluginError::Link(_))
    ));
    assert!(matches!(
        open_before.read("nested/file.txt"),
        Err(PluginError::Link(_))
    ));
    assert!(matches!(
        hash_directory_tree(&inside_root),
        Err(PluginError::Link(_))
    ));
}

#[test]
fn ek3_level2_archive_above_16mib_succeeds_while_level1_is_refused() {
    let scratch = Scratch::new();
    // Build an incompressible 17 MiB payload so the archive itself is > 16 MiB on disk.
    let mut payload = vec![0u8; 17 * 1024 * 1024];
    let mut state = 0x1234_5678u32;
    for byte in &mut payload {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        *byte = state as u8;
    }

    let sidecar_path = scratch.0.join("spectare.oplugin");
    {
        let mut zip = ZipWriter::new(fs::File::create(&sidecar_path).unwrap());
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("plugin.toml", opts).unwrap();
        zip.write_all(SIDECAR_MANIFEST.as_bytes()).unwrap();
        zip.start_file("bin/linux-x86_64/spectare-sidecar", opts)
            .unwrap();
        zip.write_all(&payload).unwrap();
        zip.start_file("bin/windows-x86_64/spectare-sidecar.exe", opts)
            .unwrap();
        zip.write_all(b"MZ").unwrap();
        zip.finish().unwrap();
    }
    assert!(fs::metadata(&sidecar_path).unwrap().len() > MAX_ARCHIVE_STANDARD);
    let sidecar = PluginSource::open(&sidecar_path).unwrap();
    assert_eq!(sidecar.manifest().level, PluginLevel::Sidecar);
    assert!(sidecar.verify_layout().is_ok());
    let raw_bytes = fs::read(&sidecar_path).unwrap();
    assert_eq!(
        sidecar.archive_digest().unwrap(),
        Some(sha256_bytes(&raw_bytes))
    );

    // Same 17 MiB file with a Level 1 Wasm manifest must be refused as ArchiveTooLarge.
    let wasm_path = scratch.0.join("oversized-wasm.oplugin");
    {
        let mut zip = ZipWriter::new(fs::File::create(&wasm_path).unwrap());
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("plugin.toml", opts).unwrap();
        zip.write_all(WASM_MANIFEST.as_bytes()).unwrap();
        zip.start_file("wasm/plugin.wasm", opts).unwrap();
        zip.write_all(&payload).unwrap();
        zip.finish().unwrap();
    }
    assert!(matches!(
        PluginSource::open(&wasm_path),
        Err(PluginError::ArchiveTooLarge { limit, .. }) if limit == MAX_ARCHIVE_STANDARD
    ));
}

#[test]
fn canonical_tree_and_subtree_digests_match_across_dir_and_oplugin() {
    let scratch = Scratch::new();
    let dir = scratch.populate(
        "spectare",
        [
            ("plugin.toml", SIDECAR_MANIFEST.as_bytes()),
            ("LICENSE", b"MIT\n"),
            ("bin/linux-x86_64/spectare-sidecar", b"\x7fELF-bin"),
            ("bin/linux-x86_64/librender.so", b"\x7fELF-lib"),
            ("bin/windows-x86_64/spectare-sidecar.exe", b"MZ-bin"),
        ],
    );
    let out = scratch.0.join("spectare.oplugin");
    let summary = pack_oplugin(&dir, &out).unwrap();
    let dir_src = PluginSource::open(&dir).unwrap();
    let zip_src = PluginSource::open(&out).unwrap();

    // Whole tree digest agrees across Directory, ZipArchive, PackSummary, and hash_directory_tree.
    let expected_tree = hash_directory_tree(&dir).unwrap();
    assert_eq!(summary.tree_digest, expected_tree);
    assert_eq!(dir_src.tree_digest().unwrap(), expected_tree);
    assert_eq!(zip_src.tree_digest().unwrap(), expected_tree);

    // Archive digest is Some for ZipArchive and None for Directory.
    assert_eq!(dir_src.archive_digest().unwrap(), None);
    assert_eq!(
        zip_src.archive_digest().unwrap(),
        Some(summary.archive_digest)
    );
    assert_eq!(
        summary.archive_digest,
        sha256_bytes(&fs::read(&out).unwrap())
    );

    // Subtree digest of bin/linux-x86_64 matches hash_directory_tree of that exact directory
    // (enabling E1.2/E4.1 cache staging verification).
    let expected_bin = hash_directory_tree(&dir.join("bin/linux-x86_64")).unwrap();
    assert_eq!(
        dir_src.subtree_digest("bin/linux-x86_64").unwrap(),
        expected_bin
    );
    assert_eq!(
        zip_src.subtree_digest("bin/linux-x86_64").unwrap(),
        expected_bin
    );
    assert_eq!(
        zip_src.subtree_digest("bin/linux-x86_64/").unwrap(),
        expected_bin
    );

    // Flipping 1 byte in a bundled shared library changes subtree_digest and tree_digest.
    fs::write(dir.join("bin/linux-x86_64/librender.so"), b"\x7fELF-lic").unwrap();
    let modified_bin = hash_directory_tree(&dir.join("bin/linux-x86_64")).unwrap();
    assert_ne!(modified_bin, expected_bin);
    assert_ne!(hash_directory_tree(&dir).unwrap(), expected_tree);

    // Digest hex formatting and round-trip.
    let hex = expected_bin.to_hex();
    assert_eq!(hex.len(), 64);
    assert_eq!(Sha256Digest::from_hex(&hex), Some(expected_bin));
    assert_eq!(Sha256Digest::from_hex(&hex.to_ascii_uppercase()), None);
    assert_eq!(Sha256Digest::from_hex("abcd"), None);
}

#[test]
fn pack_oplugin_falls_back_to_stored_for_high_ratio_files_and_refuses_overwrite() {
    let scratch = Scratch::new();
    let zeroes = vec![0u8; 200_000];
    let dir = scratch.populate(
        "compressible",
        [
            ("plugin.toml", WASM_MANIFEST.as_bytes()),
            ("wasm/plugin.wasm", zeroes.as_slice()),
        ],
    );
    let out = scratch.0.join("bom.oplugin");
    let summary = pack_oplugin(&dir, &out).unwrap();
    assert_eq!(summary.file_count, 2);

    // Packed archive must reload cleanly without triggering ExpansionRatio.
    let reopened = PluginSource::open(&out).unwrap();
    assert_eq!(reopened.read("wasm/plugin.wasm").unwrap(), zeroes);

    // Overwriting an existing .oplugin must fail.
    assert!(matches!(pack_oplugin(&dir, &out), Err(PluginError::Io(_))));

    // Wrong output extension must fail.
    let bad_ext = scratch.0.join("bom.zip");
    assert!(matches!(
        pack_oplugin(&dir, &bad_ext),
        Err(PluginError::InvalidContainer(_))
    ));
}

#[test]
fn manifest_schema_ids_capabilities_and_rules() {
    // EK2 valid & invalid ids, reserved prefix handling
    for valid in [
        "a.b",
        "org.reid-engineered.spectare",
        "example.omnia.bom-csv",
        "a1.b2.c3.d4.e5.f6",
    ] {
        let id = PluginId::parse(valid).unwrap();
        assert_eq!(id.as_str(), valid);
        assert!(!id.is_reserved());
        assert!(id.check_not_reserved().is_ok());
    }
    for reserved in ["omnia.core", "org.omnia.builtin"] {
        let id = PluginId::parse(reserved).unwrap();
        assert!(id.is_reserved());
        assert!(matches!(
            id.check_not_reserved(),
            Err(PluginError::ReservedPluginId(_))
        ));
    }
    for invalid in [
        "",
        "ab",
        "single",
        "Upper.case",
        "1num.start",
        "a.1num",
        "a..b",
        "a.b.",
        ".a.b",
        "a.b_c",
        "a.b.c.d.e.f.g",                  // 7 segments (> 6)
        &format!("{}.b", "a".repeat(33)), // segment > 32
        &format!(
            "{}.{}.{}.{}.{}",
            "a".repeat(30),
            "b".repeat(30),
            "c".repeat(30),
            "d".repeat(30),
            "e".repeat(10)
        ), // > 128 chars
    ] {
        assert!(
            matches!(
                PluginId::parse(invalid),
                Err(PluginError::InvalidPluginId(_))
            ),
            "expected InvalidPluginId for {invalid:?}"
        );
    }

    // EK4: every Capability round-trips through Display / FromStr.
    assert_eq!(Capability::ALL.len(), 20);
    for &cap in Capability::ALL {
        assert_eq!(Capability::from_str(cap.as_str()).unwrap(), cap);
    }

    // EK12 API requirement matching
    let (major, minor, patch) = HOST_API_VERSION;
    assert!(
        ApiRequirement::parse("^0.1")
            .unwrap()
            .matches(major, minor, patch)
    );
    assert!(ApiRequirement::parse("^0.1.0").unwrap().matches(0, 1, 5));
    assert!(!ApiRequirement::parse("^0.2").unwrap().matches(0, 1, 0));
    assert!(!ApiRequirement::parse("^1.0").unwrap().matches(0, 1, 0));
    assert!(ApiRequirement::parse("^1.2").unwrap().matches(1, 5, 0));
    assert!(ApiRequirement::parse("0.1").unwrap().matches(0, 1, 9));
    assert!(!ApiRequirement::parse("0.1.1").unwrap().matches(0, 1, 0));
    assert!(ApiRequirement::parse("bad").is_err());

    // Valid manifests across all 3 levels
    let bundle = PluginManifest::parse(BUNDLE_MANIFEST).unwrap();
    assert_eq!(bundle.schema, SCHEMA_VERSION);
    assert_eq!(bundle.level, PluginLevel::Bundle);
    assert_eq!(bundle.level.level_number(), 0);
    assert!(bundle.is_api_compatible_with_host());
    assert_eq!(bundle.wasm_module_path(), None);

    let wasm = PluginManifest::parse(WASM_MANIFEST).unwrap();
    assert_eq!(wasm.level, PluginLevel::Wasm);
    assert_eq!(wasm.wasm_module_path(), Some("wasm/plugin.wasm"));
    assert_eq!(wasm.wasm_memory_mib(), Some(128));
    assert!(
        wasm.permissions
            .capabilities
            .contains(&Capability::NetHosts)
    );
    assert!(wasm.permissions.net_hosts.contains("example.org"));
    assert_eq!(
        wasm.namespaced_id(&LocalId::parse("missing-value").unwrap()),
        "example.omnia.bom-csv:missing-value"
    );

    let sidecar = PluginManifest::parse(SIDECAR_MANIFEST).unwrap();
    assert_eq!(sidecar.level, PluginLevel::Sidecar);
    assert_eq!(
        sidecar.sidecar_executable_path("linux-x86_64").as_deref(),
        Some("bin/linux-x86_64/spectare-sidecar")
    );

    // Level 0 refusing non-bundle capabilities
    let bad_bundle = BUNDLE_MANIFEST.replace("\"bundle.keymaps\"", "\"doc.read\"");
    assert!(matches!(
        PluginManifest::parse(&bad_bundle),
        Err(PluginError::InvalidField { field, .. }) if field == "permissions.capabilities"
    ));

    // Level 1 refusing sidecar.exec
    let bad_wasm = WASM_MANIFEST.replace("\"ui.panel\"", "\"sidecar.exec\"");
    assert!(matches!(
        PluginManifest::parse(&bad_wasm),
        Err(PluginError::InvalidField { field, .. }) if field == "permissions.capabilities"
    ));

    // Level 2 refusing missing sidecar.exec
    let bad_sidecar = SIDECAR_MANIFEST.replace("\"sidecar.exec\", ", "");
    assert!(matches!(
        PluginManifest::parse(&bad_sidecar),
        Err(PluginError::InvalidField { field, .. }) if field == "permissions.capabilities"
    ));

    // net.hosts declared without host list
    let empty_net = r#"
schema = 1
id = "example.omnia.net"
name = "Net"
version = "0.1.0"
api = "^0.1"
level = "wasm"
[permissions]
capabilities = ["net.hosts"]
"#;
    assert!(matches!(
        PluginManifest::parse(empty_net),
        Err(PluginError::InvalidField { field, .. }) if field == "permissions.net.hosts"
    ));

    // memory_mib > 256 refused (EK5)
    let bad_mem = WASM_MANIFEST.replace("memory_mib = 128", "memory_mib = 512");
    assert!(matches!(
        PluginManifest::parse(&bad_mem),
        Err(PluginError::InvalidField { field, .. }) if field == "permissions.memory_mib"
    ));

    // Contribution declared without matching capability refused
    let missing_cap = WASM_MANIFEST.replace("\"erc.contribute\", ", "");
    assert!(matches!(
        PluginManifest::parse(&missing_cap),
        Err(PluginError::InvalidField { field, .. }) if field == "contributions.erc"
    ));
}

proptest! {
    #[test]
    fn einv9_archive_and_directory_order_do_not_affect_digest_or_packed_bytes(
        dir_order in Just(vec![0, 1, 2, 3, 4, 5]).prop_shuffle(),
        zip_order in Just(vec![0, 1, 2, 3, 4, 5]).prop_shuffle(),
        year in 1981u16..=2107,
        use_deflate in any::<bool>(),
    ) {
        let files: [(&str, &[u8]); 6] = [
            ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
            ("LICENSE", b"MIT\n"),
            ("assets/parts/starter.olib", b"olib-data-123456"),
            ("assets/themes/slate.toml", b"name = 'Slate'\n"),
            ("assets/templates/amp.omnia", b"(version: 3)\n"),
            ("assets/keymaps/cad.toml", b"[keys]\n"),
        ];
        let scratch = Scratch::new();
        let ordered = scratch.populate("ordered", files);
        let shuffled = scratch.populate("shuffled", dir_order.into_iter().map(|i| files[i]));

        let out_a = scratch.0.join("ordered.oplugin");
        let out_b = scratch.0.join("shuffled.oplugin");
        let sum_a = pack_oplugin(&ordered, &out_a).unwrap();
        let sum_b = pack_oplugin(&shuffled, &out_b).unwrap();
        let bytes_a = fs::read(&out_a).unwrap();
        let bytes_b = fs::read(&out_b).unwrap();
        prop_assert_eq!(&bytes_a, &bytes_b);
        prop_assert_eq!(&sum_a, &sum_b);

        let method = if use_deflate {
            CompressionMethod::Deflated
        } else {
            CompressionMethod::Stored
        };
        let shuffled_zip = zip_bytes(
            zip_order.into_iter().map(|i| files[i]),
            method,
            DateTime::from_date_and_time(year, 6, 15, 12, 30, 0).unwrap(),
        );
        let dir_src = PluginSource::open(&ordered).unwrap();
        let zip_src = PluginSource::from_zip(shuffled_zip.as_slice()).unwrap();
        prop_assert_eq!(
            dir_src.paths().collect::<Vec<_>>(),
            zip_src.paths().collect::<Vec<_>>()
        );
        prop_assert_eq!(
            dir_src.tree_digest().unwrap(),
            zip_src.tree_digest().unwrap()
        );
        let (repacked_bytes, repacked_sum) = pack_oplugin_bytes(&zip_src).unwrap();
        prop_assert_eq!(bytes_a, repacked_bytes);
        prop_assert_eq!(sum_a, repacked_sum);
    }

    #[test]
    fn einv9_manifest_parsing_is_order_and_line_ending_independent(
        cap_order in Just(vec![0, 1, 2, 3, 4]).prop_shuffle(),
        cat_order in Just(vec![0, 1, 2]).prop_shuffle(),
        host_order in Just(vec![0, 1, 2]).prop_shuffle(),
        cmd_order in Just(vec![0, 1, 2]).prop_shuffle(),
        use_crlf in any::<bool>(),
    ) {
        let caps = ["doc.read", "circuit.read", "erc.contribute", "fs.export", "ui.panel"];
        let cats = ["exporters", "erc", "analysis"];
        let hosts = ["alpha.example.org", "beta.example.org", "gamma.example.org"];
        let cmds = [
            ("alpha", "Alpha Command"),
            ("beta", "Beta Command"),
            ("gamma", "Gamma Command"),
        ];

        let format_list = |items: Vec<&str>| -> String {
            let quoted: Vec<String> = items.into_iter().map(|s| format!("\"{s}\"")).collect();
            format!("[{}]", quoted.join(", "))
        };
        let render = |caps_idx: &[usize], cats_idx: &[usize], hosts_idx: &[usize], cmds_idx: &[usize], crlf: bool| {
            let mut text = format!(
                "schema = 1\nid = \"example.omnia.det\"\nname = \"Det\"\nversion = \"0.1.0\"\napi = \"^0.1\"\nlevel = \"wasm\"\ncategories = {}\n\n[permissions]\ncapabilities = {}\nnet.hosts = {}\n",
                format_list(cats_idx.iter().map(|&i| cats[i]).collect()),
                format_list(caps_idx.iter().map(|&i| caps[i]).collect()),
                format_list(hosts_idx.iter().map(|&i| hosts[i]).collect()),
            );
            for &i in cmds_idx {
                let (id, title) = cmds[i];
                text.push_str(&format!("\n[[contributions.commands]]\nid = \"{id}\"\ntitle = \"{title}\"\n"));
            }
            if crlf {
                text.replace('\n', "\r\n")
            } else {
                text
            }
        };

        let baseline = PluginManifest::parse(&render(&[0, 1, 2, 3, 4], &[0, 1, 2], &[0, 1, 2], &[0, 1, 2], false)).unwrap();
        let shuffled = PluginManifest::parse(&render(&cap_order, &cat_order, &host_order, &cmd_order, use_crlf)).unwrap();
        prop_assert_eq!(baseline, shuffled);
    }
}

/// Crafts a valid ZIP containing `plugin.toml` (Stored) plus one Deflate entry whose compressed
/// region has `padding_len` extra trailing bytes appended after the real Deflate stream.
fn craft_padded_deflate_zip(entry_name: &str, payload: &[u8], padding_len: usize) -> Vec<u8> {
    let base = zip_bytes(
        [
            ("plugin.toml", WASM_MANIFEST.as_bytes()),
            (entry_name, payload),
        ],
        CompressionMethod::Deflated,
        DateTime::default(),
    );
    // Locate the second local file header, the central directory, and the EOCD.
    let lfh2 = base
        .windows(4)
        .rposition(|w| w == b"PK\x03\x04")
        .expect("second local file header");
    let cd_start = base
        .windows(4)
        .position(|w| w == b"PK\x01\x02")
        .expect("central directory start");
    let cd2 = base
        .windows(4)
        .rposition(|w| w == b"PK\x01\x02")
        .expect("second central directory header");
    let eocd = base
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .expect("end of central directory");

    let old_comp = u32::from_le_bytes(base[lfh2 + 18..lfh2 + 22].try_into().unwrap());
    let new_comp = old_comp + u32::try_from(padding_len).unwrap();

    // Insert trailing zero bytes right at the end of entry 2's compressed stream (= cd_start).
    let mut out = Vec::with_capacity(base.len() + padding_len);
    out.extend_from_slice(&base[..cd_start]);
    out.resize(out.len() + padding_len, 0xAA);
    out.extend_from_slice(&base[cd_start..]);

    let new_cd_start = cd_start + padding_len;
    let new_cd2 = cd2 + padding_len;
    let new_eocd = eocd + padding_len;

    // Update compressed_size in both LFH2 and CDH2, and CD offset in EOCD.
    out[lfh2 + 18..lfh2 + 22].copy_from_slice(&new_comp.to_le_bytes());
    out[new_cd2 + 20..new_cd2 + 24].copy_from_slice(&new_comp.to_le_bytes());
    out[new_eocd + 16..new_eocd + 20]
        .copy_from_slice(&(u32::try_from(new_cd_start).unwrap()).to_le_bytes());
    out
}

#[test]
fn review_f1_anchored_directory_survives_root_rename_and_rejects_nested_link_swap() {
    let scratch = Scratch::new();
    let root = scratch.populate(
        "plugin",
        [
            ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
            ("a/b/c.txt", b"original-payload"),
        ],
    );
    let source = PluginSource::open(&root).unwrap();

    // Rename the root directory away and put a link at the old root path: because `source` is
    // anchored to the open root handle, reading still reads the original anchored directory rather
    // than following the new link at the old pathname.
    let relocated = scratch.0.join("plugin-relocated");
    fs::rename(&root, &relocated).unwrap();
    let outside = scratch.populate("outside", [("a/b/c.txt", &b"attacker-payload"[..])]);
    let _root_link = DirectoryLink::new(root.clone(), &outside);
    assert_eq!(source.read("a/b/c.txt").unwrap(), b"original-payload");

    // Now swap an intermediate directory (`a/b`) inside the anchored tree with a link: handle-anchored
    // step-by-step traversal must refuse it with `PluginError::Link`.
    let nested_b = relocated.join("a").join("b");
    fs::rename(&nested_b, scratch.0.join("moved-b")).unwrap();
    let _nested_link = DirectoryLink::new(nested_b, &outside);
    assert!(matches!(
        source.read("a/b/c.txt"),
        Err(PluginError::Link(_))
    ));
}

#[test]
fn review_f2_staged_snapshot_is_immutable_after_open_for_both_small_and_large_archives() {
    let scratch = Scratch::new();

    // 1. Small (<= 16 MiB) on-disk archive mutated after open.
    let small_dir = scratch.populate(
        "small-src",
        [
            ("plugin.toml", WASM_MANIFEST.as_bytes()),
            ("wasm/plugin.wasm", b"\0asm\x01\0\0\0-small"),
        ],
    );
    let small_path = scratch.0.join("small.oplugin");
    let small_summary = pack_oplugin(&small_dir, &small_path).unwrap();
    let small_src = PluginSource::open(&small_path).unwrap();
    fs::write(&small_path, b"corrupted-after-open").unwrap();
    assert_eq!(
        small_src.archive_digest().unwrap(),
        Some(small_summary.archive_digest)
    );
    assert_eq!(small_src.tree_digest().unwrap(), small_summary.tree_digest);
    assert_eq!(
        small_src.read("wasm/plugin.wasm").unwrap(),
        b"\0asm\x01\0\0\0-small"
    );

    // 2. Large (> 16 MiB) Level 2 archive spilled to private temp snapshot, mutated & deleted on
    // disk after open.
    let mut payload = vec![0u8; 17 * 1024 * 1024];
    let mut state = 0xCAFE_BABEu32;
    for byte in &mut payload {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        *byte = state as u8;
    }
    let large_path = scratch.0.join("large-sidecar.oplugin");
    {
        let mut zip = ZipWriter::new(fs::File::create(&large_path).unwrap());
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("plugin.toml", opts).unwrap();
        zip.write_all(SIDECAR_MANIFEST.as_bytes()).unwrap();
        zip.start_file("bin/linux-x86_64/spectare-sidecar", opts)
            .unwrap();
        zip.write_all(&payload).unwrap();
        zip.start_file("bin/windows-x86_64/spectare-sidecar.exe", opts)
            .unwrap();
        zip.write_all(b"MZ").unwrap();
        zip.finish().unwrap();
    }
    let expected_archive_digest = sha256_bytes(&fs::read(&large_path).unwrap());
    let large_src = PluginSource::open(&large_path).unwrap();
    let expected_tree_digest = large_src.tree_digest().unwrap();

    // Mutate and remove the original on-disk archive: staged snapshot must remain intact.
    fs::write(&large_path, b"mutated").unwrap();
    fs::remove_file(&large_path).unwrap();

    assert_eq!(
        large_src.archive_digest().unwrap(),
        Some(expected_archive_digest)
    );
    assert_eq!(large_src.tree_digest().unwrap(), expected_tree_digest);
    assert_eq!(
        large_src
            .read("bin/windows-x86_64/spectare-sidecar.exe")
            .unwrap(),
        b"MZ"
    );
}

#[test]
fn review_f3_custom_limits_cannot_loosen_ek3_and_level_limits_apply_to_streams() {
    let loose = ArchiveLimits {
        max_compressed: u64::MAX,
        max_uncompressed_total: u64::MAX,
        max_entry_uncompressed: u64::MAX,
        max_entries: 100_000,
        max_ratio: 10_000,
        max_path_depth: 100,
    };

    // 1. 150:1 ZIP bomb is still rejected under loose custom limits.
    let zeroes = vec![0u8; 150_000];
    let bomb = zip_bytes(
        [
            ("plugin.toml", WASM_MANIFEST.as_bytes()),
            ("wasm/plugin.wasm", zeroes.as_slice()),
        ],
        CompressionMethod::Deflated,
        DateTime::default(),
    );
    assert!(matches!(
        PluginSource::from_zip_with_limits(bomb.as_slice(), loose),
        Err(PluginError::ExpansionRatio { max_ratio: 100, .. })
    ));

    // 2. Depth 9 is still rejected under loose custom limits.
    let too_deep = stored([
        ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
        ("a/b/c/d/e/f/g/h/i", b"deep"),
    ]);
    assert!(matches!(
        PluginSource::from_zip_with_limits(too_deep.as_slice(), loose),
        Err(PluginError::PathTooDeep {
            depth: 9,
            max: 8,
            ..
        })
    ));

    // 3. 1,025 entries is still rejected under loose custom limits.
    let names: Vec<_> = (0..=MAX_ENTRIES).map(|i| format!("f{i}")).collect();
    let many = stored(names.iter().map(|p| (p.as_str(), &b""[..])));
    assert!(matches!(
        PluginSource::from_zip_with_limits(many.as_slice(), loose),
        Err(PluginError::TooManyEntries { limit: 1024 })
    ));

    // 4. Stream > 16 MiB with Level 1 manifest spills safely and is refused after manifest parse.
    let mut payload = vec![0u8; 17 * 1024 * 1024];
    let mut state = 0x55AA_1234u32;
    for byte in &mut payload {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        *byte = state as u8;
    }
    let big_wasm_zip = stored([
        ("plugin.toml", WASM_MANIFEST.as_bytes()),
        ("wasm/plugin.wasm", payload.as_slice()),
    ]);
    assert!(matches!(
        PluginSource::from_zip_with_limits(big_wasm_zip.as_slice(), ArchiveLimits::SIDECAR),
        Err(PluginError::ArchiveTooLarge { limit, .. }) if limit == MAX_ARCHIVE_STANDARD
    ));
}

#[test]
fn review_f4_directory_enumeration_enforces_entry_count_limit() {
    let scratch = Scratch::new();
    let root = scratch.0.join("many-files");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("plugin.toml"), BUNDLE_MANIFEST.as_bytes()).unwrap();
    for i in 0..20 {
        fs::write(root.join(format!("f{i}.txt")), b"x").unwrap();
    }

    let tight = LoadOptions::default().with_limits(ArchiveLimits {
        max_entries: 5,
        ..ArchiveLimits::STANDARD
    });
    assert!(matches!(
        PluginSource::open_dir_with_options(&root, tight),
        Err(PluginError::TooManyEntries { limit: 5 })
    ));
}

#[test]
fn review_f5_padded_deflate_bomb_and_trailing_deflate_bytes_are_refused() {
    // 1. 200 KiB of zeroes deflates to ~200 bytes (~1000:1 real ratio), then padded with 2,500
    // trailing bytes so declared header ratio is ~74:1 (under 100:1). Bounded-scratch Deflate
    // verification MUST reject it right at `from_zip` without buffering the payload!
    let zeroes = vec![0u8; 200_000];
    let padded_bomb = craft_padded_deflate_zip("wasm/plugin.wasm", &zeroes, 2_500);
    assert!(matches!(
        PluginSource::from_zip(padded_bomb.as_slice()),
        Err(PluginError::ExpansionRatio { path, max_ratio: 100 }) if path == "wasm/plugin.wasm"
    ));

    // 2. Small valid payload with 4 trailing garbage bytes after deflate end-of-stream: rejected
    // right at `from_zip` as CorruptEntry.
    let small_padded = craft_padded_deflate_zip("wasm/plugin.wasm", b"hello-wasm-payload-1234", 4);
    assert!(matches!(
        PluginSource::from_zip(small_padded.as_slice()),
        Err(PluginError::CorruptEntry { path, .. }) if path == "wasm/plugin.wasm"
    ));
}

#[test]
fn review_f6_case_insensitive_file_and_directory_prefix_collisions_are_refused() {
    // File `assets` followed by `Assets/sub`.
    let forward = stored([
        ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
        ("assets", b"file"),
        ("Assets/sub", b"nested"),
    ]);
    assert!(matches!(
        PluginSource::from_zip(forward.as_slice()),
        Err(PluginError::DuplicatePath(_))
    ));

    // Reversed order: `Assets/sub` followed by `assets`.
    let reversed = stored([
        ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
        ("Assets/sub", b"nested"),
        ("assets", b"file"),
    ]);
    assert!(matches!(
        PluginSource::from_zip(reversed.as_slice()),
        Err(PluginError::DuplicatePath(_))
    ));

    // Explicit directory `Assets/` + file `assets`.
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.start_file("plugin.toml", opts).unwrap();
    zip.write_all(BUNDLE_MANIFEST.as_bytes()).unwrap();
    zip.add_directory("Assets/", opts).unwrap();
    zip.start_file("assets", opts).unwrap();
    zip.write_all(b"file").unwrap();
    let dir_and_file = zip.finish().unwrap().into_inner();
    assert!(matches!(
        PluginSource::from_zip(dir_and_file.as_slice()),
        Err(PluginError::DuplicatePath(_))
    ));

    // Divergent casing on shared parent directory (`Assets/a` vs `assets/b`).
    let mixed_parent = stored([
        ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
        ("Assets/a", b"1"),
        ("assets/b", b"2"),
    ]);
    assert!(matches!(
        PluginSource::from_zip(mixed_parent.as_slice()),
        Err(PluginError::DuplicatePath(_))
    ));
}

#[test]
fn review_f7_reserved_plugin_ids_rejected_by_default_and_accepted_on_explicit_opt_in() {
    for reserved_id in ["omnia.core", "org.omnia.builtin"] {
        let manifest_text = BUNDLE_MANIFEST.replace("example.omnia.starter-bundle", reserved_id);

        // 1. Direct manifest parse rejects by default, accepts with explicit opt-in.
        assert!(matches!(
            PluginManifest::parse(&manifest_text),
            Err(PluginError::ReservedPluginId(ref id)) if id == reserved_id
        ));
        let parsed = PluginManifest::parse_with_options(
            &manifest_text,
            ManifestOptions {
                allow_reserved_ids: true,
            },
        )
        .unwrap();
        assert_eq!(parsed.id.as_str(), reserved_id);

        // 2. Directory open & pack reject by default, accept with explicit opt-in.
        let scratch = Scratch::new();
        let dir = scratch.populate(
            "reserved-dir",
            [
                ("plugin.toml", manifest_text.as_bytes()),
                ("assets/parts/starter.olib", b"olib"),
                ("assets/themes/slate.toml", b"theme"),
                ("assets/templates/amp.omnia", b"template"),
                ("assets/keymaps/cad.toml", b"keymap"),
            ],
        );
        assert!(matches!(
            PluginSource::open(&dir),
            Err(PluginError::ReservedPluginId(ref id)) if id == reserved_id
        ));
        assert!(matches!(
            PluginSource::open_dir(&dir),
            Err(PluginError::ReservedPluginId(ref id)) if id == reserved_id
        ));
        let out = scratch.0.join("reserved.oplugin");
        assert!(matches!(
            pack_oplugin(&dir, &out),
            Err(PluginError::ReservedPluginId(ref id)) if id == reserved_id
        ));

        let allow = LoadOptions::default().with_allow_reserved_ids(true);
        let dir_ok = PluginSource::open_dir_with_options(&dir, allow).unwrap();
        assert_eq!(dir_ok.manifest().id.as_str(), reserved_id);
        let summary = pack_oplugin_with_options(&dir, &out, allow).unwrap();
        assert_eq!(summary.manifest.id.as_str(), reserved_id);

        // 3. ZIP open & stream open reject by default, accept with explicit opt-in.
        assert!(matches!(
            PluginSource::open(&out),
            Err(PluginError::ReservedPluginId(ref id)) if id == reserved_id
        ));
        assert!(matches!(
            PluginSource::open_oplugin(&out),
            Err(PluginError::ReservedPluginId(ref id)) if id == reserved_id
        ));
        let zip_raw = fs::read(&out).unwrap();
        assert!(matches!(
            PluginSource::from_zip(zip_raw.as_slice()),
            Err(PluginError::ReservedPluginId(ref id)) if id == reserved_id
        ));

        let zip_ok = PluginSource::open_with_options(&out, allow).unwrap();
        assert_eq!(zip_ok.manifest().id.as_str(), reserved_id);
        let stream_ok = PluginSource::from_zip_with_options(
            zip_raw.as_slice(),
            LoadOptions::standard().with_allow_reserved_ids(true),
        )
        .unwrap();
        assert_eq!(stream_ok.manifest().id.as_str(), reserved_id);
    }
}

#[test]
fn review2_p1_single_pass_zip_rejects_ambiguous_eocd_and_header_mismatch() {
    // 1. Valid inner ZIP followed by a second EOCD claiming 2,000 entries: the single-pass parser
    // reads the trailing EOCD and immediately rejects with `TooManyEntries` instead of falling
    // back to an earlier EOCD.
    let mut dual = stored([("plugin.toml", BUNDLE_MANIFEST.as_bytes())]);
    let mut fake_eocd = [0u8; 22];
    fake_eocd[0..4].copy_from_slice(b"PK\x05\x06");
    fake_eocd[8..10].copy_from_slice(&2000u16.to_le_bytes());
    fake_eocd[10..12].copy_from_slice(&2000u16.to_le_bytes());
    fake_eocd[12..16].copy_from_slice(&0u32.to_le_bytes());
    fake_eocd[16..20].copy_from_slice(&0u32.to_le_bytes());
    dual.extend_from_slice(&fake_eocd);
    assert!(matches!(
        PluginSource::from_zip(dual.as_slice()),
        Err(PluginError::TooManyEntries { limit: 1024 })
    ));

    // 2. Local file header filename mismatch vs Central Directory is refused.
    let mut mismatch = stored([
        ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
        ("assets/a.txt", b"hello"),
    ]);
    let lfh2 = mismatch
        .windows(4)
        .rposition(|w| w == b"PK\x03\x04")
        .unwrap();
    mismatch[lfh2 + 30] = b'z';
    assert!(matches!(
        PluginSource::from_zip(mismatch.as_slice()),
        Err(PluginError::Zip(_))
    ));
}

#[test]
fn review2_p2_trailing_separator_on_root_link_is_refused() {
    let scratch = Scratch::new();
    let target = scratch.populate("real-plugin", [("plugin.toml", BUNDLE_MANIFEST.as_bytes())]);
    let link = DirectoryLink::new(scratch.0.join("link-plugin"), &target);
    let with_slash = PathBuf::from(format!("{}/", link.0.display()));
    assert!(matches!(
        PluginSource::open(&with_slash),
        Err(PluginError::Link(_))
    ));
    assert!(matches!(
        PluginSource::open_dir(&with_slash),
        Err(PluginError::Link(_))
    ));
    #[cfg(windows)]
    {
        let with_backslash = PathBuf::from(format!("{}\\", link.0.display()));
        assert!(matches!(
            PluginSource::open(&with_backslash),
            Err(PluginError::Link(_))
        ));
        assert!(matches!(
            PluginSource::open_dir(&with_backslash),
            Err(PluginError::Link(_))
        ));
    }
}

#[test]
fn review2_p2_unicode_case_folding_rejects_non_ascii_collisions() {
    // Non-ASCII file vs directory prefix collision (`Ä` vs `ä/sub`) in both orders.
    let forward = stored([
        ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
        ("Ä", b"file"),
        ("ä/sub", b"nested"),
    ]);
    assert!(matches!(
        PluginSource::from_zip(forward.as_slice()),
        Err(PluginError::DuplicatePath(_))
    ));
    let reversed = stored([
        ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
        ("ä/sub", b"nested"),
        ("Ä", b"file"),
    ]);
    assert!(matches!(
        PluginSource::from_zip(reversed.as_slice()),
        Err(PluginError::DuplicatePath(_))
    ));

    // Divergent Unicode casing on shared parent directory (`Ä/a` vs `ä/b`).
    let shared = stored([
        ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
        ("Ä/a", b"1"),
        ("ä/b", b"2"),
    ]);
    assert!(matches!(
        PluginSource::from_zip(shared.as_slice()),
        Err(PluginError::DuplicatePath(_))
    ));

    // Multi-byte case-length expansion (`İ` -> `i\u{0307}`) must fold safely without panicking.
    let dotted_i = stored([
        ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
        ("İ/a", b"1"),
        ("i\u{0307}/b", b"2"),
    ]);
    assert!(matches!(
        PluginSource::from_zip(dotted_i.as_slice()),
        Err(PluginError::DuplicatePath(_))
    ));
}

#[test]
fn review2_p2_wide_directory_does_not_exhaust_fds_and_handles_long_unicode_names() {
    let scratch = Scratch::new();
    let root = scratch.0.join("wide-plugin");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("plugin.toml"), BUNDLE_MANIFEST.as_bytes()).unwrap();
    fs::create_dir_all(root.join("assets/parts")).unwrap();
    fs::create_dir_all(root.join("assets/themes")).unwrap();
    fs::create_dir_all(root.join("assets/templates")).unwrap();
    fs::create_dir_all(root.join("assets/keymaps")).unwrap();
    fs::write(root.join("assets/parts/starter.olib"), b"olib").unwrap();
    fs::write(root.join("assets/themes/slate.toml"), b"theme").unwrap();
    fs::write(root.join("assets/templates/amp.omnia"), b"tpl").unwrap();
    fs::write(root.join("assets/keymaps/cad.toml"), b"keys").unwrap();
    // 260 sibling subdirectories with multi-char + Unicode filenames (well under 1,024 entries).
    for i in 0..260 {
        let sub = root.join(format!("dir_{i:03}_übér_long_name"));
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join(format!("entry_{i:03}_data.txt")), b"ok").unwrap();
    }
    let src = PluginSource::open(&root).unwrap();
    assert_eq!(src.file_count(), 265);
    assert!(src.tree_digest().is_ok());
}

#[test]
fn review2_p2_pack_oplugin_with_options_enforces_caller_limits() {
    let scratch = Scratch::new();
    let dir = scratch.populate(
        "caller-limit",
        [
            ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
            (
                "assets/parts/starter.olib",
                b"0123456789abcdef0123456789abcdef",
            ),
            ("assets/themes/slate.toml", b"theme-data"),
            ("assets/templates/amp.omnia", b"template-data"),
            ("assets/keymaps/cad.toml", b"keymap-data"),
        ],
    );
    let out = scratch.0.join("tight.oplugin");
    let tight = LoadOptions::default().with_limits(ArchiveLimits {
        max_compressed: 128,
        ..ArchiveLimits::STANDARD
    });
    assert!(matches!(
        pack_oplugin_with_options(&dir, &out, tight),
        Err(PluginError::ArchiveTooLarge { limit: 128, .. })
    ));
    assert!(!out.exists());
}

#[cfg(windows)]
#[test]
fn review2_p2_windows_open_succeeds_on_no_execute_acl_oplugin() {
    let scratch = Scratch::new();
    let dir = scratch.populate(
        "acl-src",
        [
            ("plugin.toml", WASM_MANIFEST.as_bytes()),
            ("wasm/plugin.wasm", b"\0asm\x01\0\0\0"),
        ],
    );
    let archive_path = scratch.0.join("noexec.oplugin");
    pack_oplugin(&dir, &archive_path).unwrap();

    // Deny execute permission for the current user while keeping read access; `PluginSource::open`
    // must still succeed because it probes attributes before opening with `FILE_READ_DATA` only.
    if let Ok(user) = std::env::var("USERNAME") {
        let deny = Command::new("icacls")
            .arg(&archive_path)
            .args(["/deny", &format!("{user}:(X)")])
            .output()
            .unwrap();
        assert!(
            deny.status.success(),
            "icacls deny failed: {}",
            String::from_utf8_lossy(&deny.stderr)
        );
        let opened = PluginSource::open(&archive_path);
        // Always restore ACL before asserting so Scratch cleanup succeeds.
        let _ = Command::new("icacls")
            .arg(&archive_path)
            .args(["/remove:d", &user])
            .output();
        let src = opened.expect("open must not require FILE_EXECUTE on .oplugin files");
        assert_eq!(src.read("wasm/plugin.wasm").unwrap(), b"\0asm\x01\0\0\0");
    }
}

#[cfg(unix)]
#[test]
fn review2_p1_unix_fifo_does_not_block_root_or_leaf_open() {
    let scratch = Scratch::new();
    let root = scratch.populate(
        "fifo-root",
        [
            ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
            ("leaf.txt", b"regular"),
        ],
    );
    let source = PluginSource::open(&root).unwrap();

    // Swap regular leaf file for a FIFO after open: leaf read must return immediately with
    // `UnsafePath` without blocking.
    let leaf_path = root.join("leaf.txt");
    fs::remove_file(&leaf_path).unwrap();
    let status = Command::new("mkfifo").arg(&leaf_path).status().unwrap();
    assert!(status.success());
    assert!(matches!(
        source.read("leaf.txt"),
        Err(PluginError::UnsafePath(_))
    ));

    // Opening a FIFO directly as root must return immediately with UnsafePath (never block).
    assert!(matches!(
        PluginSource::open(&leaf_path),
        Err(PluginError::UnsafePath(_))
    ));
    // Opening a directory containing a FIFO must also refuse it immediately.
    assert!(matches!(
        PluginSource::open(&root),
        Err(PluginError::UnsafePath(_))
    ));
}

#[test]
fn review3_p1_path_registry_bounds_long_paths_and_total_path_bytes() {
    // 1. Single entry name exceeding MAX_PATH_BYTES (4 KiB) is rejected before folding.
    let long_name = format!("{}.txt", "a".repeat(MAX_PATH_BYTES));
    let too_long_zip = stored([
        ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
        (long_name.as_str(), b"x"),
    ]);
    assert!(matches!(
        PluginSource::from_zip(too_long_zip.as_slice()),
        Err(PluginError::UnsafePath(_))
    ));

    // 2. Cumulative path bytes exceeding MAX_TOTAL_PATH_BYTES (1 MiB) while staying under
    // MAX_ENTRIES (1,024) is rejected cleanly.
    let seg = "x".repeat(500);
    let paths: Vec<String> = (0..450)
        .map(|i| format!("{seg}/{seg}/{seg}/{seg}/{seg}/f{i:04}.txt"))
        .collect();
    assert!(paths.iter().map(String::len).sum::<usize>() > MAX_TOTAL_PATH_BYTES);
    let mut entries: Vec<(&str, &[u8])> = vec![("plugin.toml", BUNDLE_MANIFEST.as_bytes())];
    for p in &paths {
        entries.push((p.as_str(), b""));
    }
    let big_paths_zip = stored(entries);
    assert!(matches!(
        PluginSource::from_zip(big_paths_zip.as_slice()),
        Err(PluginError::TotalTooLarge { limit, .. }) if limit == MAX_TOTAL_PATH_BYTES as u64
    ));
}

#[test]
fn review3_p2_zip_lfh_flags_data_descriptor_and_overlapping_spans() {
    // (a) LFH/CD general-purpose bit flag mismatch (flip UTF-8 bit 0x0800 on LFH only).
    let mut flag_mismatch = stored([("plugin.toml", BUNDLE_MANIFEST.as_bytes())]);
    let orig_flags = u16::from_le_bytes(flag_mismatch[6..8].try_into().unwrap());
    flag_mismatch[6..8].copy_from_slice(&(orig_flags ^ 0x0800).to_le_bytes());
    assert!(matches!(
        PluginSource::from_zip(flag_mismatch.as_slice()),
        Err(PluginError::Zip(_))
    ));

    // (b) Construct a valid single-entry ZIP using bit 3 (data descriptor) with PK\x07\x08.
    let base = stored([("plugin.toml", BUNDLE_MANIFEST.as_bytes())]);
    let cd_start = base.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    let eocd_start = base.windows(4).position(|w| w == b"PK\x05\x06").unwrap();
    let crc = u32::from_le_bytes(base[14..18].try_into().unwrap());
    let comp = u32::from_le_bytes(base[18..22].try_into().unwrap());
    let uncomp = u32::from_le_bytes(base[22..26].try_into().unwrap());

    let build_dd_zip = |zero_lfh: bool, dd_bytes: &[u8]| -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&base[..cd_start]);
        let lfh_flags = u16::from_le_bytes(out[6..8].try_into().unwrap()) | 0x0008;
        out[6..8].copy_from_slice(&lfh_flags.to_le_bytes());
        if zero_lfh {
            out[14..26].fill(0);
        }
        out.extend_from_slice(dd_bytes);
        let new_cd_start = out.len();
        out.extend_from_slice(&base[cd_start..eocd_start]);
        let cd_flags =
            u16::from_le_bytes(out[new_cd_start + 8..new_cd_start + 10].try_into().unwrap())
                | 0x0008;
        out[new_cd_start + 8..new_cd_start + 10].copy_from_slice(&cd_flags.to_le_bytes());
        let new_eocd_start = out.len();
        out.extend_from_slice(&base[eocd_start..]);
        out[new_eocd_start + 16..new_eocd_start + 20]
            .copy_from_slice(&(new_cd_start as u32).to_le_bytes());
        out
    };

    let mut good_dd = Vec::new();
    good_dd.extend_from_slice(b"PK\x07\x08");
    good_dd.extend_from_slice(&crc.to_le_bytes());
    good_dd.extend_from_slice(&comp.to_le_bytes());
    good_dd.extend_from_slice(&uncomp.to_le_bytes());
    let valid_dd_zip = build_dd_zip(true, &good_dd);
    assert!(PluginSource::from_zip(valid_dd_zip.as_slice()).is_ok());

    // Non-zero LFH fields when bit 3 is set must be rejected.
    let nonzero_lfh = build_dd_zip(false, &good_dd);
    assert!(matches!(
        PluginSource::from_zip(nonzero_lfh.as_slice()),
        Err(PluginError::Zip(_))
    ));

    // Mismatched data descriptor CRC must be rejected.
    let mut bad_dd = good_dd.clone();
    bad_dd[4] ^= 0xFF;
    let bad_dd_zip = build_dd_zip(true, &bad_dd);
    assert!(matches!(
        PluginSource::from_zip(bad_dd_zip.as_slice()),
        Err(PluginError::Zip(_))
    ));

    // Missing data descriptor must be rejected.
    let missing_dd_zip = build_dd_zip(true, &[]);
    assert!(matches!(
        PluginSource::from_zip(missing_dd_zip.as_slice()),
        Err(PluginError::Zip(_))
    ));

    // (c) Overlapping local records: two distinct CD entries pointing to overlapping local spans.
    // Craft a ZIP with entry 1 ("plugin.toml") and entry 2 ("b.txt"), then construct a second CD
    // whose second entry's LFH sits inside entry 1's payload.
    let mut inner_lfh = Vec::new();
    inner_lfh.extend_from_slice(b"PK\x03\x04");
    inner_lfh.extend_from_slice(&20u16.to_le_bytes()); // version needed
    inner_lfh.extend_from_slice(&0u16.to_le_bytes()); // flags
    inner_lfh.extend_from_slice(&0u16.to_le_bytes()); // stored
    inner_lfh.extend_from_slice(&0u16.to_le_bytes()); // mod time
    inner_lfh.extend_from_slice(&0u16.to_le_bytes()); // mod date
    inner_lfh.extend_from_slice(&0u32.to_le_bytes()); // crc of empty
    inner_lfh.extend_from_slice(&0u32.to_le_bytes()); // comp
    inner_lfh.extend_from_slice(&0u32.to_le_bytes()); // uncomp
    inner_lfh.extend_from_slice(&5u16.to_le_bytes()); // name len ("b.txt")
    inner_lfh.extend_from_slice(&0u16.to_le_bytes()); // extra len
    inner_lfh.extend_from_slice(b"b.txt");

    let mut payload_with_lfh = Vec::new();
    payload_with_lfh.extend_from_slice(b"# ");
    let embedded_rel_offset = payload_with_lfh.len();
    payload_with_lfh.extend_from_slice(&inner_lfh);
    // Build outer ZIP with entry 1 ("a.bin" containing the embedded LFH) and "plugin.toml".
    let two = stored([
        ("a.bin", payload_with_lfh.as_slice()),
        ("plugin.toml", BUNDLE_MANIFEST.as_bytes()),
    ]);
    let cd_pos = two.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    let eocd_pos = two.windows(4).position(|w| w == b"PK\x05\x06").unwrap();
    // LFH of "a.bin" is at offset 0: 30 bytes + 5 bytes ("a.bin") + extra_len.
    let extra1 = u16::from_le_bytes(two[28..30].try_into().unwrap()) as usize;
    let embedded_lfh_abs = (30 + 5 + extra1 + embedded_rel_offset) as u32;

    let mut overlap = Vec::new();
    overlap.extend_from_slice(&two[..eocd_pos]);
    // Append a 3rd CD header for "b.txt" pointing to `embedded_lfh_abs` inside "a.bin"'s payload!
    overlap.extend_from_slice(b"PK\x01\x02");
    overlap.extend_from_slice(&20u16.to_le_bytes()); // version made by
    overlap.extend_from_slice(&20u16.to_le_bytes()); // version needed
    overlap.extend_from_slice(&0u16.to_le_bytes()); // flags
    overlap.extend_from_slice(&0u16.to_le_bytes()); // method Stored
    overlap.extend_from_slice(&0u16.to_le_bytes()); // mod time
    overlap.extend_from_slice(&0u16.to_le_bytes()); // mod date
    overlap.extend_from_slice(&0u32.to_le_bytes()); // crc
    overlap.extend_from_slice(&0u32.to_le_bytes()); // comp
    overlap.extend_from_slice(&0u32.to_le_bytes()); // uncomp
    overlap.extend_from_slice(&5u16.to_le_bytes()); // name len
    overlap.extend_from_slice(&0u16.to_le_bytes()); // extra len
    overlap.extend_from_slice(&0u16.to_le_bytes()); // comment len
    overlap.extend_from_slice(&0u16.to_le_bytes()); // disk start
    overlap.extend_from_slice(&0u16.to_le_bytes()); // internal attr
    overlap.extend_from_slice(&0u32.to_le_bytes()); // external attr
    overlap.extend_from_slice(&embedded_lfh_abs.to_le_bytes());
    overlap.extend_from_slice(b"b.txt");
    let new_cd_size = (overlap.len() - cd_pos) as u32;
    let new_eocd_pos = overlap.len();
    overlap.extend_from_slice(&two[eocd_pos..]);
    overlap[new_eocd_pos + 8..new_eocd_pos + 10].copy_from_slice(&3u16.to_le_bytes());
    overlap[new_eocd_pos + 10..new_eocd_pos + 12].copy_from_slice(&3u16.to_le_bytes());
    overlap[new_eocd_pos + 12..new_eocd_pos + 16].copy_from_slice(&new_cd_size.to_le_bytes());
    assert!(matches!(
        PluginSource::from_zip(overlap.as_slice()),
        Err(PluginError::Zip(_))
    ));
}

#[test]
fn review3_p2_zip64_contradictory_legacy_eocd_is_refused() {
    let base = stored([("plugin.toml", BUNDLE_MANIFEST.as_bytes())]);
    let cd_pos = base.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    let eocd_pos = base.windows(4).position(|w| w == b"PK\x05\x06").unwrap();
    let cd_size = (eocd_pos - cd_pos) as u64;

    let build_zip64 = |legacy_entries: u16, legacy_cd_size: u32| -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&base[..eocd_pos]);
        let z64_offset = out.len() as u64;
        // 56-byte ZIP64 EOCD record
        out.extend_from_slice(b"PK\x06\x06");
        out.extend_from_slice(&44u64.to_le_bytes()); // record size
        out.extend_from_slice(&45u16.to_le_bytes()); // version made by
        out.extend_from_slice(&45u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u32.to_le_bytes()); // disk num
        out.extend_from_slice(&0u32.to_le_bytes()); // cd disk
        out.extend_from_slice(&1u64.to_le_bytes()); // entries on disk
        out.extend_from_slice(&1u64.to_le_bytes()); // entries total
        out.extend_from_slice(&cd_size.to_le_bytes()); // cd size
        out.extend_from_slice(&(cd_pos as u64).to_le_bytes()); // cd offset
        // 20-byte ZIP64 EOCD Locator
        out.extend_from_slice(b"PK\x06\x07");
        out.extend_from_slice(&0u32.to_le_bytes()); // z64 disk
        out.extend_from_slice(&z64_offset.to_le_bytes()); // z64 offset
        out.extend_from_slice(&1u32.to_le_bytes()); // total disks
        // 22-byte legacy EOCD
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes()); // disk num
        out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
        out.extend_from_slice(&legacy_entries.to_le_bytes());
        out.extend_from_slice(&legacy_entries.to_le_bytes());
        out.extend_from_slice(&legacy_cd_size.to_le_bytes());
        out.extend_from_slice(&(cd_pos as u32).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out
    };

    // Consistent ZIP64 EOCD (using sentinels) succeeds.
    assert!(PluginSource::from_zip(build_zip64(0xFFFF, 0xFFFF_FFFF).as_slice()).is_ok());
    // Consistent ZIP64 EOCD (matching exact legacy counts/sizes) succeeds.
    assert!(PluginSource::from_zip(build_zip64(1, cd_size as u32).as_slice()).is_ok());
    // Contradictory non-sentinel legacy entry count (2 != 1) is refused.
    assert!(matches!(
        PluginSource::from_zip(build_zip64(2, 0xFFFF_FFFF).as_slice()),
        Err(PluginError::Zip(_))
    ));
    // Contradictory non-sentinel legacy CD size is refused.
    assert!(matches!(
        PluginSource::from_zip(build_zip64(0xFFFF, (cd_size as u32) + 7).as_slice()),
        Err(PluginError::Zip(_))
    ));
}

#[test]
fn review3_p2_manifest_api_serde_rejects_invalid_and_never_panics() {
    let manifest = PluginManifest::parse(WASM_MANIFEST).unwrap();
    let encoded = toml::to_string(&manifest).unwrap();
    let round_tripped: PluginManifest = toml::from_str(&encoded).unwrap();
    assert_eq!(round_tripped.api_requirement(), manifest.api_requirement());
    assert!(round_tripped.is_api_compatible_with_host());

    // Deserializing a manifest with an invalid `api` value must return Err, never panic later.
    let corrupted = encoded.replace("api = \"^0.1\"", "api = \"not-a-version\"");
    assert_ne!(corrupted, encoded);
    assert!(toml::from_str::<PluginManifest>(&corrupted).is_err());
}
