//! P1.5: Criterion benchmarks and per-call observations for `PB1` (built-in catalog init),
//! `PB2` (`.opart` open, verify and resolve up to 1 MiB uncompressed), and `PB3` (500-part
//! `.olib` and unpacked directory metadata-only indexing).
//!
//! Supports `OMNIA_PARTS_CASE=<name>` and `OMNIA_PARTS_CSV=<path>` so the `P3.1` reference
//! campaign on Orion can run interleaved, rotating repetitions directly.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::hint::black_box;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use omnia_parts::{Catalog, pack_olib, pack_opart};

const OBSERVATIONS: usize = 100;
const PACK_PART_COUNT: usize = 500;

#[derive(Clone, Copy)]
enum CaseKind {
    Pb1BuiltinInit,
    Pb2OpartOpamp,
    Pb2Opart1MiB,
    Pb3Olib500Index,
    Pb3Dir500Index,
}

struct Case {
    name: &'static str,
    kind: CaseKind,
}

const CASES: [Case; 5] = [
    Case {
        name: "pb1_builtin_init",
        kind: CaseKind::Pb1BuiltinInit,
    },
    Case {
        name: "pb2_opart_opamp",
        kind: CaseKind::Pb2OpartOpamp,
    },
    Case {
        name: "pb2_opart_1mib",
        kind: CaseKind::Pb2Opart1MiB,
    },
    Case {
        name: "pb3_olib_500_index",
        kind: CaseKind::Pb3Olib500Index,
    },
    Case {
        name: "pb3_dir_500_index",
        kind: CaseKind::Pb3Dir500Index,
    },
];

struct BenchFixtures {
    root: PathBuf,
    opart_opamp: PathBuf,
    opart_opamp_bytes: u64,
    opart_1mib: PathBuf,
    opart_1mib_bytes: u64,
    opart_1mib_uncompressed: usize,
    olib_500: PathBuf,
    olib_500_bytes: u64,
    dir_500: PathBuf,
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
            "omnia-parts-bench-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&path) {
            Ok(()) => return path,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => panic!("create bench temp dir {}: {err}", path.display()),
        }
    }
}

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent dir");
    }
    fs::write(path, bytes).expect("write fixture file");
}

fn opamp_part_toml(id: &str, name: &str, model_file: &str, entry: &str) -> String {
    format!(
        r#"schema = 1
id = "{id}"
name = "{name}"
category = "Op-Amps"
description = "Behavioural voltage-feedback operational amplifier macromodel"
tags = ["opamp", "analog", "bench"]
designator_prefix = "U"

[symbol]
builtin = "IC-COM-OpAmp"

[[pins]]
number = "3"
name = "in+"
role = "input"

[[pins]]
number = "2"
name = "in-"
role = "input"

[[pins]]
number = "8"
name = "v+"
role = "power"

[[pins]]
number = "4"
name = "v-"
role = "power"

[[pins]]
number = "1"
name = "out"
role = "output"

[sim]
kind = "subckt"
file = "{model_file}"
entry = "{entry}"
pins = ["3", "2", "8", "4", "1"]

[sim.supply]
pins = ["8", "4"]
implicit = ["15", "-15"]

[license]
spdx = "CC0-1.0"
"#
    )
}

fn diode_part_toml(id: &str, name: &str, model_file: &str, entry: &str) -> String {
    format!(
        r#"schema = 1
id = "{id}"
name = "{name}"
category = "Diodes"
description = "Generic small-signal silicon switching diode"
tags = ["diode", "signal", "bench"]
designator_prefix = "D"

[symbol]
builtin = "Diode-COM-Standard"

[[pins]]
number = "1"
name = "anode"
role = "passive"

[[pins]]
number = "2"
name = "cathode"
role = "passive"

[sim]
kind = "model"
spice_prefix = "D"
file = "{model_file}"
entry = "{entry}"
pins = ["1", "2"]

[license]
spdx = "CC0-1.0"
"#
    )
}

fn resistor_part_toml(id: &str, name: &str, default_val: &str) -> String {
    format!(
        r#"schema = 1
id = "{id}"
name = "{name}"
category = "Passives"
description = "Ideal linear two-terminal resistor"
tags = ["passive", "resistor", "bench"]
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
default = "{default_val}"
min = "1e-6"
label = "Resistance"

[params.tc1]
kind = "real"
unit = "1/K"
default = "0"
label = "Linear tempco"
optional = true

[sim]
kind = "primitive"
primitive = "resistor"
pins = ["1", "2"]
"#
    )
}

const OPAMP_DECK: &str = "\
* SPDX-License-Identifier: CC0-1.0
.param BENCH_GAIN=100000
.model DCLAMP D(IS=1e-14 N=1.0 BV=40)
.subckt OPAMP_BENCH inp inn vcc vee out
Rin inp inn 2e6
Egain mid 0 inp inn {BENCH_GAIN}
Rout mid out 75
Dhi out vcc DCLAMP
Dlo vee out DCLAMP
.ends OPAMP_BENCH
";

/// Generates a deterministic ~920 KiB (< 1 MiB) multi-entry SPICE `.lib` file whose content stays
/// realistic and well below the `PK3` 100:1 expansion ratio cap.
fn build_large_opamp_deck() -> String {
    let mut out = String::with_capacity(960 * 1024);
    out.push_str("* SPDX-License-Identifier: CC0-1.0\n");
    out.push_str("* Synthetic 1 MiB family library for PB2 benchmark\n");
    let mut rng: u64 = 0x51a7_9b3c_d2e4_f601;
    let mut next_u64 = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };

    // Emit family sibling models and subcircuits with varied numeric parameters until ~910 KiB.
    let mut idx = 0usize;
    while out.len() < 910 * 1024 {
        let a = (next_u64() % 9000) + 1000;
        let b = (next_u64() % 900) + 100;
        let c = (next_u64() % 90) + 10;
        let d = (next_u64() % 9999) + 1;
        let _ = writeln!(
            out,
            ".model D_FAM_{idx:04} D(IS={a}.{b}e-15 RS={c}.{b} N=1.{c:02} CJO={b}.{a}p VJ=0.{b} M=0.{c:02} TT={d}n BV={c}0)"
        );
        let _ = writeln!(
            out,
            ".subckt STAGE_{idx:04} in1 in2 vp vn out1 PARAMS: RVAL={a}k CVAL={b}p GVAL={c}.{d}"
        );
        let _ = writeln!(out, "R1_{idx} in1 in2 {{RVAL}}");
        let _ = writeln!(out, "C1_{idx} in1 n_{idx} {{CVAL}}");
        let _ = writeln!(out, "G1_{idx} out1 vn in1 in2 {{GVAL}}");
        let _ = writeln!(out, "D1_{idx} out1 vp D_FAM_{idx:04}");
        let _ = writeln!(out, ".ends STAGE_{idx:04}");
        idx += 1;
    }

    // Target entry at the end of the file, depending on local `.param` and `.model`.
    out.push_str(".param PB2_GAIN=125000\n");
    out.push_str(".model D_PB2_CLAMP D(IS=2.5e-14 RS=0.6 N=1.05 BV=50)\n");
    out.push_str(".subckt OPAMP_LARGE inp inn vcc vee out\n");
    out.push_str("Rin inp inn 4e6\n");
    out.push_str("Egain mid 0 inp inn {PB2_GAIN}\n");
    out.push_str("Rpole mid lp 10k\n");
    out.push_str("Cpole lp 0 15p\n");
    out.push_str("Ebuf drv 0 lp 0 1\n");
    out.push_str("Rout drv out 60\n");
    out.push_str("Dhi out vcc D_PB2_CLAMP\n");
    out.push_str("Dlo vee out D_PB2_CLAMP\n");
    out.push_str(".ends OPAMP_LARGE\n");
    out
}

fn build_fixtures() -> BenchFixtures {
    let root = create_temp_root();

    // 1. Typical op-amp .opart (~2 KiB)
    let opamp_dir = root.join("src-opamp");
    let opamp_toml = opamp_part_toml("bench-opamp", "Bench Op-Amp", "model.lib", "OPAMP_BENCH");
    write_file(&opamp_dir.join("part.toml"), opamp_toml.as_bytes());
    write_file(&opamp_dir.join("model.lib"), OPAMP_DECK.as_bytes());
    write_file(&opamp_dir.join("LICENSE"), b"CC0-1.0\n");
    let opart_opamp = root.join("bench-opamp.opart");
    pack_opart(&opamp_dir, &opart_opamp).expect("pack bench-opamp.opart");
    let opart_opamp_bytes = fs::metadata(&opart_opamp).unwrap().len();

    // 2. ~1 MiB uncompressed .opart (PB2 worst case)
    let large_dir = root.join("src-opamp-1mib");
    let large_toml = opamp_part_toml(
        "bench-opamp-1mib",
        "Bench Op-Amp 1MiB",
        "model.lib",
        "OPAMP_LARGE",
    );
    let large_deck = build_large_opamp_deck();
    let opart_1mib_uncompressed = large_toml.len() + large_deck.len() + "CC0-1.0\n".len();
    assert!(
        opart_1mib_uncompressed <= 1024 * 1024,
        "PB2 fixture must fit within 1 MiB uncompressed, got {opart_1mib_uncompressed}"
    );
    write_file(&large_dir.join("part.toml"), large_toml.as_bytes());
    write_file(&large_dir.join("model.lib"), large_deck.as_bytes());
    write_file(&large_dir.join("LICENSE"), b"CC0-1.0\n");
    let opart_1mib = root.join("bench-opamp-1mib.opart");
    pack_opart(&large_dir, &opart_1mib).expect("pack bench-opamp-1mib.opart");
    let opart_1mib_bytes = fs::metadata(&opart_1mib).unwrap().len();

    // 3. 500-part pack (matching P0.3 spike PS1 shape: 200 primitives, 150 .model, 150 .subckt,
    // 175 shared model files + manifest.toml + LICENSE = 677 entries, well under PK3's 1,024 cap).
    let dir_500 = root.join("pack-500");
    write_file(
        &dir_500.join("manifest.toml"),
        b"schema = 1\nid = \"bench-500\"\nname = \"Bench 500 Pack\"\nversion = \"1.0.0\"\ndescription = \"Deterministic 500-part benchmark pack for PB3\"\nlicense = \"CC0-1.0\"\n",
    );
    write_file(&dir_500.join("LICENSE"), b"CC0-1.0\n");

    // 100 diode family model files (150 diode parts share them)
    for m in 0..100usize {
        let mut deck = String::from("* SPDX-License-Identifier: CC0-1.0\n");
        let _ = writeln!(
            deck,
            ".model D_BENCH_{m:03}A D(IS=2.5e-9 RS=0.56 N=1.75 BV=100)"
        );
        let _ = writeln!(
            deck,
            ".model D_BENCH_{m:03}B D(IS=4.2e-9 RS=0.45 N=1.80 BV=75)"
        );
        write_file(
            &dir_500.join(format!("models/diodes/fam-{m:03}.lib")),
            deck.as_bytes(),
        );
    }

    // 75 op-amp family model files (150 op-amp parts share them)
    for m in 0..75usize {
        let mut deck = String::from("* SPDX-License-Identifier: CC0-1.0\n");
        for variant in ['A', 'B'] {
            let _ = writeln!(deck, ".subckt AMP_BENCH_{m:03}{variant} inp inn vp vn out");
            let _ = writeln!(deck, "Rin inp inn 2e6");
            let _ = writeln!(deck, "E1 out vn inp inn 100000");
            let _ = writeln!(deck, ".ends AMP_BENCH_{m:03}{variant}");
        }
        write_file(
            &dir_500.join(format!("models/opamps/fam-{m:03}.lib")),
            deck.as_bytes(),
        );
    }

    // 200 resistor primitives
    for i in 0..200usize {
        let id = format!("res-{i:03}");
        let name = format!("Resistor {i:03}");
        let default_val = format!("{}k", (i % 99) + 1);
        let toml = resistor_part_toml(&id, &name, &default_val);
        write_file(
            &dir_500.join(format!("parts/passives/{id}.toml")),
            toml.as_bytes(),
        );
    }

    // 150 diode .model parts
    for i in 0..150usize {
        let id = format!("diode-{i:03}");
        let name = format!("Signal Diode {i:03}");
        let fam = i % 100;
        let suffix = if i < 100 { 'A' } else { 'B' };
        let model_file = format!("models/diodes/fam-{fam:03}.lib");
        let entry = format!("D_BENCH_{fam:03}{suffix}");
        let toml = diode_part_toml(&id, &name, &model_file, &entry);
        write_file(
            &dir_500.join(format!("parts/diodes/{id}.toml")),
            toml.as_bytes(),
        );
    }

    // 150 op-amp .subckt parts
    for i in 0..150usize {
        let id = format!("opamp-{i:03}");
        let name = format!("Op-Amp {i:03}");
        let fam = i % 75;
        let suffix = if i < 75 { 'A' } else { 'B' };
        let model_file = format!("models/opamps/fam-{fam:03}.lib");
        let entry = format!("AMP_BENCH_{fam:03}{suffix}");
        let toml = opamp_part_toml(&id, &name, &model_file, &entry);
        write_file(
            &dir_500.join(format!("parts/opamps/{id}.toml")),
            toml.as_bytes(),
        );
    }

    let olib_500 = root.join("bench-500.olib");
    let summary = pack_olib(&dir_500, &olib_500).expect("pack bench-500.olib");
    assert_eq!(summary.part_count, PACK_PART_COUNT);
    let olib_500_bytes = fs::metadata(&olib_500).unwrap().len();

    BenchFixtures {
        root,
        opart_opamp,
        opart_opamp_bytes,
        opart_1mib,
        opart_1mib_bytes,
        opart_1mib_uncompressed,
        olib_500,
        olib_500_bytes,
        dir_500,
    }
}

fn nearest_rank(sorted: &[u64], pct: usize) -> u64 {
    let idx = (sorted.len() * pct).div_ceil(100).saturating_sub(1);
    sorted[idx]
}

fn write_csv(path: &str, samples_ns: &[u64]) {
    let file = File::create(path).unwrap_or_else(|e| panic!("failed to create CSV {path}: {e}"));
    let mut w = BufWriter::new(file);
    writeln!(w, "sample,ns").expect("write CSV header");
    for (idx, &ns) in samples_ns.iter().enumerate() {
        writeln!(w, "{idx},{ns}").expect("write CSV row");
    }
    w.flush().expect("flush CSV");
}

fn run_once(kind: CaseKind, fx: &BenchFixtures) -> Duration {
    match kind {
        CaseKind::Pb1BuiltinInit => {
            let start = Instant::now();
            let catalog = black_box(Catalog::builtin());
            let elapsed = start.elapsed();
            assert!(!catalog.is_empty());
            black_box(catalog.len());
            elapsed
        }
        CaseKind::Pb2OpartOpamp => {
            let start = Instant::now();
            let mut catalog = Catalog::builtin();
            let id = catalog
                .mount_opart(black_box(&fx.opart_opamp))
                .expect("mount_opart");
            let def = catalog
                .resolve(black_box(&format!("custom:{id}")))
                .expect("resolve opamp");
            let elapsed = start.elapsed();
            black_box(&def);
            elapsed
        }
        CaseKind::Pb2Opart1MiB => {
            let start = Instant::now();
            let mut catalog = Catalog::builtin();
            let id = catalog
                .mount_opart(black_box(&fx.opart_1mib))
                .expect("mount_opart 1mib");
            let def = catalog
                .resolve(black_box(&format!("custom:{id}")))
                .expect("resolve 1mib");
            let elapsed = start.elapsed();
            black_box(&def);
            elapsed
        }
        CaseKind::Pb3Olib500Index => {
            let start = Instant::now();
            let mut catalog = Catalog::builtin();
            let summary = catalog
                .mount_olib(black_box(&fx.olib_500))
                .expect("mount_olib 500");
            let elapsed = start.elapsed();
            assert_eq!(summary.part_count, PACK_PART_COUNT);
            black_box(&summary);
            elapsed
        }
        CaseKind::Pb3Dir500Index => {
            let start = Instant::now();
            let mut catalog = Catalog::builtin();
            let summary = catalog
                .mount_dir(black_box(&fx.dir_500))
                .expect("mount_dir 500");
            let elapsed = start.elapsed();
            assert_eq!(summary.part_count, PACK_PART_COUNT);
            black_box(&summary);
            elapsed
        }
    }
}

fn run_case(c: &mut Criterion, case: &Case, fx: &BenchFixtures, csv_path: Option<&str>) {
    match case.kind {
        CaseKind::Pb1BuiltinInit => {
            println!("size {}: builtins={}", case.name, Catalog::builtin().len());
        }
        CaseKind::Pb2OpartOpamp => {
            println!("size {}: opart_bytes={}", case.name, fx.opart_opamp_bytes);
        }
        CaseKind::Pb2Opart1MiB => {
            println!(
                "size {}: opart_bytes={} uncompressed_bytes={}",
                case.name, fx.opart_1mib_bytes, fx.opart_1mib_uncompressed
            );
        }
        CaseKind::Pb3Olib500Index => {
            println!(
                "size {}: parts={} olib_bytes={}",
                case.name, PACK_PART_COUNT, fx.olib_500_bytes
            );
        }
        CaseKind::Pb3Dir500Index => {
            println!("size {}: parts={}", case.name, PACK_PART_COUNT);
        }
    }

    let obs_count = if std::env::args().any(|a| a == "--bench") {
        OBSERVATIONS
    } else {
        1
    };
    let mut samples_ns = Vec::with_capacity(obs_count);
    for _ in 0..obs_count {
        let elapsed = run_once(case.kind, fx);
        samples_ns.push(u64::try_from(elapsed.as_nanos()).expect("duration fits u64 ns"));
    }

    if let Some(path) = csv_path {
        write_csv(path, &samples_ns);
    }

    let sum_ns: u128 = samples_ns.iter().map(|&ns| u128::from(ns)).sum();
    let mut sorted = samples_ns;
    sorted.sort_unstable();
    let p50_ms = nearest_rank(&sorted, 50) as f64 / 1e6;
    let p99_ms = nearest_rank(&sorted, 99) as f64 / 1e6;
    let max_ms = *sorted.last().unwrap() as f64 / 1e6;
    let mean_ms = (sum_ns as f64 / sorted.len() as f64) / 1e6;
    println!(
        "observations {}: n={} p50_ms={:.6} p99_ms={:.6} max_ms={:.6} mean_ms={:.6}",
        case.name,
        sorted.len(),
        p50_ms,
        p99_ms,
        max_ms,
        mean_ms
    );

    c.bench_function(case.name, |b| {
        b.iter_custom(|iters| {
            let mut total = Duration::ZERO;
            for _ in 0..iters {
                total += run_once(case.kind, fx);
            }
            total
        });
    });
}

fn bench(c: &mut Criterion) {
    let selected = std::env::var("OMNIA_PARTS_CASE").ok();
    let csv_path = std::env::var("OMNIA_PARTS_CSV").ok();
    if csv_path.is_some() && selected.is_none() {
        panic!("OMNIA_PARTS_CSV requires OMNIA_PARTS_CASE to select one case");
    }

    let fx = build_fixtures();
    match selected.as_deref() {
        Some(name) => {
            let case = CASES
                .iter()
                .find(|case| case.name == name)
                .unwrap_or_else(|| panic!("unknown OMNIA_PARTS_CASE: {name}"));
            run_case(c, case, &fx, csv_path.as_deref());
        }
        None => {
            for case in &CASES {
                run_case(c, case, &fx, None);
            }
        }
    }
}

criterion_group! {
    name = benches;
    config = Criterion::default()
        .sample_size(20)
        .warm_up_time(Duration::from_secs(1))
        .measurement_time(Duration::from_secs(4));
    targets = bench
}
criterion_main!(benches);
