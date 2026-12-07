//! E1.4 (`EB2`): Criterion benchmarks and per-call observations for `.oplugin` archive open,
//! verify and index (up to 16 MiB compressed, `EK3`) and scanning 20 installed plugin manifests.
//!
//! Supports `OMNIA_PLUGIN_CASE=<name>` and `OMNIA_PLUGIN_CSV=<path>` so the Orion reference
//! campaign (`E4.5`) can run interleaved, rotating repetitions directly.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::hint::black_box;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use omnia_plugin::{
    ConsentApproval, DiscoveryConfig, MAX_ARCHIVE_STANDARD, PluginHost, PluginSource, TrustScope,
    TrustStore, pack_oplugin,
};

const OBSERVATIONS: usize = 100;
const INSTALLED_PLUGIN_COUNT: usize = 20;
const CHUNK_COUNT_16MIB: usize = 15;
const CHUNK_BYTES_16MIB: usize = 1_048_576; // 15 MiB incompressible payload -> ~15.00 MiB compressed

#[derive(Clone, Copy)]
enum CaseKind {
    Oplugin16MiBOpenIndex,
    Oplugin16MiBOpenVerify,
    StarterBundleOpenVerify,
    Scan20InstalledManifests,
    Scan20InstalledWithTrustLoad,
}

struct Case {
    name: &'static str,
    kind: CaseKind,
}

const CASES: [Case; 5] = [
    Case {
        name: "eb2_oplugin_16mib_open_index",
        kind: CaseKind::Oplugin16MiBOpenIndex,
    },
    Case {
        name: "eb2_oplugin_16mib_open_verify",
        kind: CaseKind::Oplugin16MiBOpenVerify,
    },
    Case {
        name: "eb2_oplugin_starter_bundle_open_verify",
        kind: CaseKind::StarterBundleOpenVerify,
    },
    Case {
        name: "eb2_scan_20_installed_manifests",
        kind: CaseKind::Scan20InstalledManifests,
    },
    Case {
        name: "eb2_scan_20_installed_with_trust_load",
        kind: CaseKind::Scan20InstalledWithTrustLoad,
    },
];

struct BenchFixtures {
    root: PathBuf,
    oplugin_16mib: PathBuf,
    oplugin_16mib_bytes: u64,
    starter_oplugin: PathBuf,
    starter_oplugin_bytes: u64,
    user_plugins_dir: PathBuf,
    trust_store_path: PathBuf,
    discovery_config: DiscoveryConfig,
    trust_store: TrustStore,
}

impl Drop for BenchFixtures {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn create_temp_root() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let path = std::env::temp_dir().join(format!(
            "omnia-plugin-bench-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&path) {
            Ok(()) => return path,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => panic!("create plugin bench temp dir {}: {err}", path.display()),
        }
    }
}

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent dir");
    }
    fs::write(path, bytes).expect("write fixture file");
}

/// Deterministic incompressible payload (`splitmix64`) so `.oplugin` compressed size stays right
/// below the 16 MiB `EK3` ceiling without tripping the 100:1 expansion ratio check.
fn deterministic_incompressible_bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    let mut state = seed ^ 0x9e37_79b9_7f4a_7c15;
    let mut offset = 0usize;
    while offset < len {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        let bytes = z.to_le_bytes();
        let take = bytes.len().min(len - offset);
        out[offset..offset + take].copy_from_slice(&bytes[..take]);
        offset += take;
    }
    out
}

fn build_16mib_oplugin(root: &Path) -> (PathBuf, u64) {
    let src_dir = root.join("src-16mib");
    let mut manifest = String::from(
        r#"schema = 1
id = "example.omnia.bench-large-bundle"
name = "Large Bench Bundle"
version = "0.1.0"
api = "^0.1"
level = "bundle"
description = "Deterministic ~15 MiB compressed Level 0 bundle for EB2 benchmarking."
license = "CC0-1.0"

[permissions]
capabilities = ["bundle.parts"]

[contributions.bundles]
parts = [
"#,
    );
    for idx in 0..CHUNK_COUNT_16MIB {
        let rel = format!("assets/parts/blob-{idx:02}.opart");
        let _ = writeln!(manifest, "  \"{rel}\",");
        let bytes = deterministic_incompressible_bytes(100 + idx as u64, CHUNK_BYTES_16MIB);
        write_file(&src_dir.join(&rel), &bytes);
    }
    manifest.push_str("]\n");
    write_file(&src_dir.join("plugin.toml"), manifest.as_bytes());
    write_file(&src_dir.join("LICENSE"), b"CC0-1.0\n");

    let out_path = root.join("bench-large-16mib.oplugin");
    let summary = pack_oplugin(&src_dir, &out_path).expect("pack 16 MiB bench .oplugin");
    assert!(
        summary.archive_bytes <= MAX_ARCHIVE_STANDARD,
        "16 MiB fixture {} exceeded MAX_ARCHIVE_STANDARD ({MAX_ARCHIVE_STANDARD})",
        summary.archive_bytes
    );
    assert!(
        summary.archive_bytes >= 15 * 1024 * 1024,
        "16 MiB fixture unexpectedly small: {} bytes",
        summary.archive_bytes
    );

    let opened = PluginSource::open_oplugin(&out_path).expect("verify 16 MiB bench .oplugin");
    opened
        .verify_all()
        .expect("verify_all 16 MiB bench .oplugin");
    (out_path, summary.archive_bytes)
}

fn starter_bundle_source_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/")
        .parent()
        .expect("repo root")
        .join("examples/plugins/starter-bundle")
}

fn build_20_installed_plugins(root: &Path) -> (PathBuf, PathBuf, DiscoveryConfig, TrustStore) {
    let config_dir = root.join("config");
    let user_plugins_dir = config_dir.join("plugins");
    let staging_dir = root.join("staging-20");
    fs::create_dir_all(&user_plugins_dir).expect("create user plugins dir");
    fs::create_dir_all(&staging_dir).expect("create staging dir");

    let mut trust_store = TrustStore::new();

    for idx in 0..INSTALLED_PLUGIN_COUNT {
        let plugin_id = format!("example.omnia.bench-plugin-{idx:02}");
        let is_wasm = idx % 2 == 1;
        let is_packed = idx % 2 == 0;

        let plugin_src = staging_dir.join(format!("plugin-{idx:02}"));
        if is_wasm {
            let manifest = format!(
                r#"schema = 1
id = "{plugin_id}"
name = "Bench Wasm {idx:02}"
version = "0.1.{idx}"
api = "^0.1"
level = "wasm"
description = "Benchmark Level 1 Wasm plugin {idx:02}"
license = "MIT"

[permissions]
capabilities = ["doc.read", "circuit.read"]

[[contributions.commands]]
id = "inspect-{idx:02}"
title = "Inspect {idx:02}"
"#
            );
            write_file(&plugin_src.join("plugin.toml"), manifest.as_bytes());
            write_file(
                &plugin_src.join("wasm/plugin.wasm"),
                format!("\0asm\x01\0\0\0bench-{idx:02}").as_bytes(),
            );
            let parsed = omnia_plugin::PluginManifest::parse(&manifest).expect("parse wasm");
            trust_store
                .record_consent(
                    &TrustScope::UserGlobal,
                    &parsed,
                    ConsentApproval::for_wasm(&parsed),
                    None,
                )
                .expect("record wasm consent");
        } else {
            let manifest = format!(
                r#"schema = 1
id = "{plugin_id}"
name = "Bench Bundle {idx:02}"
version = "0.1.{idx}"
api = "^0.1"
level = "bundle"
description = "Benchmark Level 0 bundle {idx:02}"
license = "CC0-1.0"

[permissions]
capabilities = ["bundle.themes"]

[contributions.bundles]
themes = ["assets/themes/slate.toml"]
"#
            );
            write_file(&plugin_src.join("plugin.toml"), manifest.as_bytes());
            write_file(
                &plugin_src.join("assets/themes/slate.toml"),
                b"schema = 1\nid = \"slate\"\nname = \"Slate\"\n[dark]\nbase = \"graphite\"\n",
            );
        }

        if is_packed {
            let out_oplugin = user_plugins_dir.join(format!("{plugin_id}.oplugin"));
            pack_oplugin(&plugin_src, &out_oplugin).expect("pack bench plugin");
        } else {
            let dest_dir = user_plugins_dir.join(&plugin_id);
            copy_dir_recursive(&plugin_src, &dest_dir);
        }
    }

    let trust_store_path = config_dir.join("plugin-trust.ron");
    trust_store
        .save(&trust_store_path)
        .expect("save bench trust store");

    let discovery_config = DiscoveryConfig::default().with_user_plugins_dir(&user_plugins_dir);
    let host = PluginHost::discover(discovery_config.clone(), trust_store.clone())
        .expect("discover 20 installed plugins");
    assert_eq!(host.records().len(), INSTALLED_PLUGIN_COUNT);
    assert!(
        host.diagnostics().is_empty(),
        "unexpected discovery diagnostics: {:?}",
        host.diagnostics()
    );

    (
        user_plugins_dir,
        trust_store_path,
        discovery_config,
        trust_store,
    )
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create dst dir");
    let mut entries: Vec<_> = fs::read_dir(src)
        .expect("read src dir")
        .map(|e| e.expect("dir entry"))
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let ty = entry.file_type().expect("file type");
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &target);
        } else if ty.is_file() {
            fs::copy(entry.path(), &target).expect("copy file");
        }
    }
}

impl BenchFixtures {
    fn build() -> Self {
        let root = create_temp_root();
        let (oplugin_16mib, oplugin_16mib_bytes) = build_16mib_oplugin(&root);

        let starter_oplugin = root.join("example.omnia.starter-bundle.oplugin");
        let starter_summary =
            pack_oplugin(&starter_bundle_source_dir(), &starter_oplugin).expect("pack starter");

        let (user_plugins_dir, trust_store_path, discovery_config, trust_store) =
            build_20_installed_plugins(&root);

        Self {
            root,
            oplugin_16mib,
            oplugin_16mib_bytes,
            starter_oplugin,
            starter_oplugin_bytes: starter_summary.archive_bytes,
            user_plugins_dir,
            trust_store_path,
            discovery_config,
            trust_store,
        }
    }

    fn case_bytes(&self, kind: CaseKind) -> u64 {
        match kind {
            CaseKind::Oplugin16MiBOpenIndex | CaseKind::Oplugin16MiBOpenVerify => {
                self.oplugin_16mib_bytes
            }
            CaseKind::StarterBundleOpenVerify => self.starter_oplugin_bytes,
            CaseKind::Scan20InstalledManifests | CaseKind::Scan20InstalledWithTrustLoad => {
                INSTALLED_PLUGIN_COUNT as u64
            }
        }
    }

    fn execute_once(&self, kind: CaseKind) {
        match kind {
            CaseKind::Oplugin16MiBOpenIndex => {
                let source =
                    PluginSource::open_oplugin(black_box(&self.oplugin_16mib)).expect("open 16mib");
                source.verify_layout().expect("verify layout");
                black_box(source.file_count());
            }
            CaseKind::Oplugin16MiBOpenVerify => {
                let source =
                    PluginSource::open_oplugin(black_box(&self.oplugin_16mib)).expect("open 16mib");
                let digest = source.verify_all().expect("verify_all 16mib");
                black_box(digest);
            }
            CaseKind::StarterBundleOpenVerify => {
                let source = PluginSource::open_oplugin(black_box(&self.starter_oplugin))
                    .expect("open starter");
                let digest = source.verify_all().expect("verify_all starter");
                black_box(digest);
            }
            CaseKind::Scan20InstalledManifests => {
                let host = PluginHost::discover(
                    black_box(self.discovery_config.clone()),
                    black_box(self.trust_store.clone()),
                )
                .expect("discover 20");
                assert_eq!(host.records().len(), INSTALLED_PLUGIN_COUNT);
                black_box(host);
            }
            CaseKind::Scan20InstalledWithTrustLoad => {
                let trust = TrustStore::load_or_default(black_box(&self.trust_store_path))
                    .expect("load trust store");
                let host = PluginHost::discover(black_box(self.discovery_config.clone()), trust)
                    .expect("discover 20 with trust load");
                assert_eq!(host.records().len(), INSTALLED_PLUGIN_COUNT);
                black_box(host);
            }
        }
    }
}

fn nearest_rank(sorted: &[u64], pct: usize) -> u64 {
    let idx = (sorted.len() * pct).div_ceil(100).saturating_sub(1);
    sorted[idx]
}

fn write_csv(path: &str, metric: u64, samples_ns: &[u64]) {
    let file = File::create(path).unwrap_or_else(|e| panic!("failed to create CSV {path}: {e}"));
    let mut w = BufWriter::new(file);
    writeln!(w, "sample,ns,metric").expect("write CSV header");
    for (idx, &ns) in samples_ns.iter().enumerate() {
        writeln!(w, "{idx},{ns},{metric}").expect("write CSV row");
    }
    w.flush().expect("flush CSV");
}

fn run_case(c: &mut Criterion, fixtures: &BenchFixtures, case: &Case, csv_path: Option<&str>) {
    let metric = fixtures.case_bytes(case.kind);
    println!(
        "fixture {}: metric={} user_plugins_dir={}",
        case.name,
        metric,
        fixtures.user_plugins_dir.display()
    );

    let obs_count = if std::env::args().any(|a| a == "--bench") {
        OBSERVATIONS
    } else {
        1
    };

    // Warm one untimed iteration before collecting per-call observations.
    fixtures.execute_once(case.kind);

    let mut samples_ns = Vec::with_capacity(obs_count);
    for _ in 0..obs_count {
        let start = Instant::now();
        fixtures.execute_once(case.kind);
        let elapsed = start.elapsed();
        samples_ns.push(u64::try_from(elapsed.as_nanos()).expect("duration fits u64 ns"));
    }

    if let Some(path) = csv_path {
        write_csv(path, metric, &samples_ns);
    }

    let sum_ns: u128 = samples_ns.iter().map(|&ns| u128::from(ns)).sum();
    let mut sorted = samples_ns;
    sorted.sort_unstable();
    let p50_ms = nearest_rank(&sorted, 50) as f64 / 1e6;
    let p99_ms = nearest_rank(&sorted, 99) as f64 / 1e6;
    let max_ms = *sorted.last().expect("non-empty samples") as f64 / 1e6;
    let mean_ms = (sum_ns as f64 / sorted.len() as f64) / 1e6;
    println!(
        "observations {}: n={} metric={} p50_ms={:.6} p99_ms={:.6} max_ms={:.6} mean_ms={:.6}",
        case.name,
        sorted.len(),
        metric,
        p50_ms,
        p99_ms,
        max_ms,
        mean_ms
    );

    c.bench_function(case.name, |b| {
        b.iter(|| fixtures.execute_once(case.kind));
    });
}

fn bench(c: &mut Criterion) {
    let selected = std::env::var("OMNIA_PLUGIN_CASE").ok();
    let csv_path = std::env::var("OMNIA_PLUGIN_CSV").ok();
    if csv_path.is_some() && selected.is_none() {
        panic!("OMNIA_PLUGIN_CSV requires OMNIA_PLUGIN_CASE to select one case");
    }

    let fixtures = BenchFixtures::build();

    match selected.as_deref() {
        Some(name) => {
            let case = CASES
                .iter()
                .find(|case| case.name == name)
                .unwrap_or_else(|| panic!("unknown OMNIA_PLUGIN_CASE: {name}"));
            run_case(c, &fixtures, case, csv_path.as_deref());
        }
        None => {
            for case in &CASES {
                run_case(c, &fixtures, case, None);
            }
        }
    }
}

criterion_group! {
    name = benches;
    config = Criterion::default()
        .sample_size(20)
        .warm_up_time(Duration::from_secs(1))
        .measurement_time(Duration::from_secs(2));
    targets = bench
}
criterion_main!(benches);
