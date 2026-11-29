//! P2.5: Criterion benchmarks and per-call observations for `PB4` (`Doc::save` and `Doc::load` on
//! `Embedded10k` with 50 unique embedded definitions vs its matching unmodelled baseline) and
//! `PB5` (`Doc::apply(Command::SetParam { .. })` on a fixed sequence of resistor parts).
//!
//! Supports `OMNIA_PARTS_DOC_CASE=<name>` and `OMNIA_PARTS_DOC_CSV=<path>` so fixed-schedule
//! 10-repetition rotating campaigns (canvas plan section 2.1, `P2.5` and `P3.1`) can drive each
//! case directly.

use std::fs::File;
use std::hint::black_box;
use std::io::{BufWriter, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use omnia_bench::generate::{EMBEDDED_10K_DEF_COUNT, Embedded10kPair, generate_embedded_10k_pair};
use omnia_doc::{Command, Doc, EmbeddedSimBinding, ParamValue, PartId, PrimitiveKind, parse_value};

const SEED: u64 = 42;
const IO_OBSERVATIONS: usize = 100;
const SET_PARAM_OBSERVATIONS: usize = 1_000;

#[derive(Clone, Copy)]
enum CaseKind {
    Pb4SaveEmbedded,
    Pb4SaveUnmodelled,
    Pb4LoadEmbedded,
    Pb4LoadUnmodelled,
    Pb5SetParamEmbedded,
}

struct Case {
    name: &'static str,
    kind: CaseKind,
}

const CASES: [Case; 5] = [
    Case {
        name: "pb4_save_embedded_10k",
        kind: CaseKind::Pb4SaveEmbedded,
    },
    Case {
        name: "pb4_save_unmodelled_10k",
        kind: CaseKind::Pb4SaveUnmodelled,
    },
    Case {
        name: "pb4_load_embedded_10k",
        kind: CaseKind::Pb4LoadEmbedded,
    },
    Case {
        name: "pb4_load_unmodelled_10k",
        kind: CaseKind::Pb4LoadUnmodelled,
    },
    Case {
        name: "pb5_set_param_embedded_10k",
        kind: CaseKind::Pb5SetParamEmbedded,
    },
];

struct BenchFixtures {
    pair: Embedded10kPair,
    embedded_bytes: Vec<u8>,
    unmodelled_bytes: Vec<u8>,
    resistors: Vec<PartId>,
    resistance_overrides: Vec<ParamValue>,
}

fn build_fixtures() -> BenchFixtures {
    let pair = generate_embedded_10k_pair(SEED);

    assert_eq!(pair.embedded.parts().count(), 10_000);
    assert_eq!(pair.embedded.wires().count(), 20_000);
    assert_eq!(pair.embedded.part_defs().count(), EMBEDDED_10K_DEF_COUNT);
    assert!(!pair.embedded.can_undo());

    assert_eq!(pair.unmodelled.parts().count(), 10_000);
    assert_eq!(pair.unmodelled.wires().count(), 20_000);
    assert!(!pair.unmodelled.can_undo());
    assert_eq!(pair.embedded.revision(), pair.unmodelled.revision());

    let mut embedded_bytes = Vec::new();
    pair.embedded
        .save(&mut embedded_bytes)
        .expect("save Embedded10k fixture");
    let reloaded_embedded = Doc::load(embedded_bytes.as_slice()).expect("load Embedded10k fixture");
    assert_eq!(
        reloaded_embedded, pair.embedded,
        "Embedded10k round-trip mismatch"
    );
    drop(reloaded_embedded);

    let mut unmodelled_bytes = Vec::new();
    pair.unmodelled
        .save(&mut unmodelled_bytes)
        .expect("save unmodelled baseline fixture");
    let reloaded_unmodelled =
        Doc::load(unmodelled_bytes.as_slice()).expect("load unmodelled baseline fixture");
    assert_eq!(
        reloaded_unmodelled, pair.unmodelled,
        "unmodelled baseline round-trip mismatch"
    );
    drop(reloaded_unmodelled);

    // Fixed deterministic sequence of resistor parts in ascending PartId order for PB5.
    let resistors: Vec<PartId> = pair
        .embedded
        .parts()
        .filter_map(|(id, _)| {
            let def_id = pair.embedded.part_def_id(id)?;
            let def = pair.embedded.part_def(def_id)?;
            matches!(
                def.sim,
                EmbeddedSimBinding::Primitive {
                    kind: PrimitiveKind::Resistor,
                    ..
                }
            )
            .then_some(id)
        })
        .collect();
    assert!(
        !resistors.is_empty(),
        "Embedded10k must contain resistor parts for PB5"
    );

    // Non-default valid resistance overrides (`10k` is the resistor default).
    let resistance_overrides: Vec<ParamValue> = ["4.7k", "22k", "1k", "47k", "100k"]
        .into_iter()
        .map(|raw| ParamValue::Real {
            raw: Arc::from(raw),
            value: parse_value(raw, Some("ohm")).expect("valid resistor override"),
        })
        .collect();

    BenchFixtures {
        pair,
        embedded_bytes,
        unmodelled_bytes,
        resistors,
        resistance_overrides,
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

fn report_observations(name: &str, samples_ns: Vec<u64>, csv_path: Option<&str>) {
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
        "observations {name}: n={} p50_ms={p50_ms:.6} p99_ms={p99_ms:.6} max_ms={max_ms:.6} mean_ms={mean_ms:.6}",
        sorted.len()
    );
}

fn run_save_case(
    c: &mut Criterion,
    name: &str,
    doc: &Doc,
    expected_bytes: usize,
    csv_path: Option<&str>,
) {
    println!(
        "size {name}: parts={} wires={} part_defs={} bytes={expected_bytes}",
        doc.parts().count(),
        doc.wires().count(),
        doc.part_defs().count(),
    );

    let obs_count = if std::env::args().any(|a| a == "--bench") {
        IO_OBSERVATIONS
    } else {
        1
    };
    let mut samples_ns = Vec::with_capacity(obs_count);
    for _ in 0..obs_count {
        let mut buf = Vec::new();
        let start = Instant::now();
        doc.save(black_box(&mut buf)).expect("Doc::save");
        let elapsed = start.elapsed();
        assert_eq!(buf.len(), expected_bytes);
        black_box(&buf);
        drop(buf);
        samples_ns.push(u64::try_from(elapsed.as_nanos()).expect("duration fits u64 ns"));
    }
    report_observations(name, samples_ns, csv_path);

    c.bench_function(name, |b| {
        b.iter_custom(|iters| {
            let mut total = Duration::ZERO;
            for _ in 0..iters {
                let mut buf = Vec::new();
                let start = Instant::now();
                doc.save(black_box(&mut buf)).expect("Doc::save");
                total += start.elapsed();
                black_box(&buf);
                drop(buf);
            }
            total
        });
    });
}

fn run_load_case(c: &mut Criterion, name: &str, doc: &Doc, bytes: &[u8], csv_path: Option<&str>) {
    println!(
        "size {name}: parts={} wires={} part_defs={} bytes={}",
        doc.parts().count(),
        doc.wires().count(),
        doc.part_defs().count(),
        bytes.len()
    );

    let obs_count = if std::env::args().any(|a| a == "--bench") {
        IO_OBSERVATIONS
    } else {
        1
    };
    let mut samples_ns = Vec::with_capacity(obs_count);
    for _ in 0..obs_count {
        let start = Instant::now();
        let loaded = Doc::load(black_box(bytes)).expect("Doc::load");
        let elapsed = start.elapsed();
        black_box(&loaded);
        drop(loaded);
        samples_ns.push(u64::try_from(elapsed.as_nanos()).expect("duration fits u64 ns"));
    }
    report_observations(name, samples_ns, csv_path);

    c.bench_function(name, |b| {
        b.iter_custom(|iters| {
            let mut total = Duration::ZERO;
            for _ in 0..iters {
                let start = Instant::now();
                let loaded = Doc::load(black_box(bytes)).expect("Doc::load");
                total += start.elapsed();
                black_box(&loaded);
                drop(loaded);
            }
            total
        });
    });
}

fn run_set_param_case(
    c: &mut Criterion,
    name: &str,
    doc: &mut Doc,
    resistors: &[PartId],
    overrides: &[ParamValue],
    csv_path: Option<&str>,
) {
    println!(
        "size {name}: parts={} wires={} part_defs={} resistors={}",
        doc.parts().count(),
        doc.wires().count(),
        doc.part_defs().count(),
        resistors.len()
    );

    let param_name: Arc<str> = Arc::from("resistance");
    let obs_count = if std::env::args().any(|a| a == "--bench") {
        SET_PARAM_OBSERVATIONS
    } else {
        1
    };
    let mut samples_ns = Vec::with_capacity(obs_count);
    for step in 0..obs_count {
        let part = resistors[step % resistors.len()];
        let val = overrides[(step / resistors.len()) % overrides.len()].clone();
        let cmd = Command::SetParam {
            part,
            name: Arc::clone(&param_name),
            value: Some(val),
        };
        let start = Instant::now();
        let change = black_box(doc.apply(black_box(cmd)).expect("SetParam succeeds"));
        let elapsed = start.elapsed();
        assert!(change.dirty.is_some());
        assert_eq!(change.modified.as_slice(), &[part]);
        black_box(doc.undo().expect("undo SetParam"));
        samples_ns.push(u64::try_from(elapsed.as_nanos()).expect("duration fits u64 ns"));
    }
    report_observations(name, samples_ns, csv_path);

    let mut step = 0usize;
    c.bench_function(name, |b| {
        b.iter_custom(|iters| {
            let mut total = Duration::ZERO;
            for _ in 0..iters {
                let part = resistors[step % resistors.len()];
                let val = overrides[(step / resistors.len()) % overrides.len()].clone();
                step = step.wrapping_add(1);
                let cmd = Command::SetParam {
                    part,
                    name: Arc::clone(&param_name),
                    value: Some(val),
                };
                let start = Instant::now();
                black_box(doc.apply(black_box(cmd)).expect("SetParam succeeds"));
                total += start.elapsed();
                black_box(doc.undo().expect("undo SetParam"));
            }
            total
        });
    });
}

fn run_case(c: &mut Criterion, case: &Case, fx: &mut BenchFixtures, csv_path: Option<&str>) {
    match case.kind {
        CaseKind::Pb4SaveEmbedded => run_save_case(
            c,
            case.name,
            &fx.pair.embedded,
            fx.embedded_bytes.len(),
            csv_path,
        ),
        CaseKind::Pb4SaveUnmodelled => run_save_case(
            c,
            case.name,
            &fx.pair.unmodelled,
            fx.unmodelled_bytes.len(),
            csv_path,
        ),
        CaseKind::Pb4LoadEmbedded => run_load_case(
            c,
            case.name,
            &fx.pair.embedded,
            &fx.embedded_bytes,
            csv_path,
        ),
        CaseKind::Pb4LoadUnmodelled => run_load_case(
            c,
            case.name,
            &fx.pair.unmodelled,
            &fx.unmodelled_bytes,
            csv_path,
        ),
        CaseKind::Pb5SetParamEmbedded => run_set_param_case(
            c,
            case.name,
            &mut fx.pair.embedded,
            &fx.resistors,
            &fx.resistance_overrides,
            csv_path,
        ),
    }
}

fn bench(c: &mut Criterion) {
    let selected = std::env::var("OMNIA_PARTS_DOC_CASE").ok();
    let csv_path = std::env::var("OMNIA_PARTS_DOC_CSV").ok();
    if csv_path.is_some() && selected.is_none() {
        panic!("OMNIA_PARTS_DOC_CSV requires OMNIA_PARTS_DOC_CASE to select one case");
    }

    let mut fx = build_fixtures();
    match selected.as_deref() {
        Some(name) => {
            let case = CASES
                .iter()
                .find(|case| case.name == name)
                .unwrap_or_else(|| panic!("unknown OMNIA_PARTS_DOC_CASE: {name}"));
            run_case(c, case, &mut fx, csv_path.as_deref());
        }
        None => {
            for case in &CASES {
                run_case(c, case, &mut fx, None);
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
