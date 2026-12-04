//! Criterion benchmarks and per-call observations for `SB1` (ERC latency), `SB2` (netlist
//! lowering + SPICE emission on `Modelled1k` and `Modelled10k`), and `XD9` (`Circuit::bindings`
//! reads) in cold, incremental (after one edit via context `C1.3`), and cached modes (`S2.3`).
//!
//! Supports `OMNIA_SIM_CASE=<name>` and `OMNIA_SIM_CSV=<path>` so fixed-schedule 10-pass
//! rotating campaigns (canvas plan section 2.1) can invoke each case independently.

use std::fs::File;
use std::hint::black_box;
use std::io::{BufWriter, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use omnia_bench::generate::{StressSheet, generate};
use omnia_circuit::Circuit;
use omnia_doc::{Command, Doc, EmbeddedSimBinding, ParamValue, PartId, PrimitiveKind, parse_value};
use omnia_sim::{
    Analysis, CircuitIr, ErcDiagnostic, SolverOptions, blocks_run, emit_netlist, run_erc,
};
use omnia_symbols::SymbolLibrary;

const SEED: u64 = 42;
const OBS_1K: usize = 50;
const OBS_10K: usize = 20;
const OBS_FAST: usize = 100;

#[derive(Clone, Copy)]
enum SheetSize {
    K1,
    K10,
}

#[derive(Clone, Copy)]
enum CaseKind {
    Sb1ErcCold,
    Sb1ErcInc,
    Sb1ErcCached,
    Sb2LowerCold,
    Sb2LowerInc,
    Sb2LowerCached,
    Xd9BindingsCold,
    Xd9BindingsInc,
}

struct Case {
    name: &'static str,
    size: SheetSize,
    kind: CaseKind,
}

const CASES: [Case; 16] = [
    Case {
        name: "sb1_erc_cold_1k",
        size: SheetSize::K1,
        kind: CaseKind::Sb1ErcCold,
    },
    Case {
        name: "sb1_erc_inc_1k",
        size: SheetSize::K1,
        kind: CaseKind::Sb1ErcInc,
    },
    Case {
        name: "sb1_erc_cached_1k",
        size: SheetSize::K1,
        kind: CaseKind::Sb1ErcCached,
    },
    Case {
        name: "sb1_erc_cold_10k",
        size: SheetSize::K10,
        kind: CaseKind::Sb1ErcCold,
    },
    Case {
        name: "sb1_erc_inc_10k",
        size: SheetSize::K10,
        kind: CaseKind::Sb1ErcInc,
    },
    Case {
        name: "sb1_erc_cached_10k",
        size: SheetSize::K10,
        kind: CaseKind::Sb1ErcCached,
    },
    Case {
        name: "sb2_lower_cold_1k",
        size: SheetSize::K1,
        kind: CaseKind::Sb2LowerCold,
    },
    Case {
        name: "sb2_lower_inc_1k",
        size: SheetSize::K1,
        kind: CaseKind::Sb2LowerInc,
    },
    Case {
        name: "sb2_lower_cached_1k",
        size: SheetSize::K1,
        kind: CaseKind::Sb2LowerCached,
    },
    Case {
        name: "sb2_lower_cold_10k",
        size: SheetSize::K10,
        kind: CaseKind::Sb2LowerCold,
    },
    Case {
        name: "sb2_lower_inc_10k",
        size: SheetSize::K10,
        kind: CaseKind::Sb2LowerInc,
    },
    Case {
        name: "sb2_lower_cached_10k",
        size: SheetSize::K10,
        kind: CaseKind::Sb2LowerCached,
    },
    Case {
        name: "xd9_bindings_cold_1k",
        size: SheetSize::K1,
        kind: CaseKind::Xd9BindingsCold,
    },
    Case {
        name: "xd9_bindings_inc_1k",
        size: SheetSize::K1,
        kind: CaseKind::Xd9BindingsInc,
    },
    Case {
        name: "xd9_bindings_cold_10k",
        size: SheetSize::K10,
        kind: CaseKind::Xd9BindingsCold,
    },
    Case {
        name: "xd9_bindings_inc_10k",
        size: SheetSize::K10,
        kind: CaseKind::Xd9BindingsInc,
    },
];

struct SheetFixture {
    doc: Doc,
    circuit: Circuit,
    symbols: Arc<SymbolLibrary>,
    resistors: Vec<PartId>,
    resistance_overrides: Vec<ParamValue>,
    param_name: Arc<str>,
}

impl SheetFixture {
    fn build(size: SheetSize) -> Self {
        let sheet = match size {
            SheetSize::K1 => StressSheet::Modelled1k,
            SheetSize::K10 => StressSheet::Modelled10k,
        };
        let doc = generate(sheet, SEED);
        let symbols = SymbolLibrary::builtin();
        let circuit = Circuit::build(&doc, &symbols);

        let resistors: Vec<PartId> = doc
            .parts()
            .filter_map(|(id, _)| {
                let def_id = doc.part_def_id(id)?;
                let def = doc.part_def(def_id)?;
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
        assert!(!resistors.is_empty(), "{sheet:?} must contain resistors");

        let resistance_overrides: Vec<ParamValue> = ["4.7k", "22k", "1k", "47k", "100k"]
            .into_iter()
            .map(|raw| ParamValue::Real {
                raw: Arc::from(raw),
                value: parse_value(raw, Some("ohm")).expect("valid resistor override"),
            })
            .collect();

        Self {
            doc,
            circuit,
            symbols,
            resistors,
            resistance_overrides,
            param_name: Arc::from("resistance"),
        }
    }

    fn set_param_cmd(&self, step: usize) -> Command {
        let part = self.resistors[step % self.resistors.len()];
        let val = self.resistance_overrides
            [(step / self.resistors.len()) % self.resistance_overrides.len()]
        .clone();
        Command::SetParam {
            part,
            name: Arc::clone(&self.param_name),
            value: Some(val),
        }
    }
}

fn is_live_bench() -> bool {
    std::env::args().any(|a| a == "--bench") && !std::env::args().any(|a| a == "--test")
}

fn obs_count(live_count: usize) -> usize {
    if is_live_bench() { live_count } else { 1 }
}

fn duration_ns(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX).max(1)
}

fn nearest_rank(sorted: &[u64], pct: usize) -> u64 {
    let idx = (sorted.len() * pct).div_ceil(100).saturating_sub(1);
    sorted[idx]
}

struct ObsSample {
    total_ns: u64,
    context_ns: u64,
    sim_ns: u64,
}

fn write_csv(path: &str, samples: &[ObsSample], with_breakdown: bool) {
    let file = File::create(path).unwrap_or_else(|e| panic!("failed to create CSV {path}: {e}"));
    let mut w = BufWriter::new(file);
    if with_breakdown {
        writeln!(w, "sample,ns,context_ns,sim_ns").expect("write CSV header");
        for (idx, s) in samples.iter().enumerate() {
            writeln!(w, "{idx},{},{},{}", s.total_ns, s.context_ns, s.sim_ns)
                .expect("write CSV row");
        }
    } else {
        writeln!(w, "sample,ns").expect("write CSV header");
        for (idx, s) in samples.iter().enumerate() {
            writeln!(w, "{idx},{}", s.total_ns).expect("write CSV row");
        }
    }
    w.flush().expect("flush CSV");
}

fn report_observations(
    name: &str,
    samples: &[ObsSample],
    csv_path: Option<&str>,
    with_breakdown: bool,
) {
    if let Some(path) = csv_path {
        write_csv(path, samples, with_breakdown);
    }
    let mut totals: Vec<u64> = samples.iter().map(|s| s.total_ns).collect();
    let sum_ns: u128 = totals.iter().map(|&ns| u128::from(ns)).sum();
    totals.sort_unstable();
    let p50_ms = nearest_rank(&totals, 50) as f64 / 1e6;
    let p99_ms = nearest_rank(&totals, 99) as f64 / 1e6;
    let max_ms = *totals.last().expect("non-empty") as f64 / 1e6;
    let mean_ms = (sum_ns as f64 / totals.len() as f64) / 1e6;

    if with_breakdown {
        let mut sim_only: Vec<u64> = samples.iter().map(|s| s.sim_ns).collect();
        sim_only.sort_unstable();
        let sim_p99_ms = nearest_rank(&sim_only, 99) as f64 / 1e6;
        let mut ctx_only: Vec<u64> = samples.iter().map(|s| s.context_ns).collect();
        ctx_only.sort_unstable();
        let ctx_p99_ms = nearest_rank(&ctx_only, 99) as f64 / 1e6;
        println!(
            "observations {name}: n={} p50_ms={p50_ms:.6} p99_ms={p99_ms:.6} max_ms={max_ms:.6} \
             mean_ms={mean_ms:.6} context_p99_ms={ctx_p99_ms:.6} sim_p99_ms={sim_p99_ms:.6}",
            totals.len()
        );
    } else {
        println!(
            "observations {name}: n={} p50_ms={p50_ms:.6} p99_ms={p99_ms:.6} max_ms={max_ms:.6} \
             mean_ms={mean_ms:.6}",
            totals.len()
        );
    }
}

fn run_case(c: &mut Criterion, case: &Case, fx: &mut SheetFixture, csv_path: Option<&str>) {
    let base_obs = match case.size {
        SheetSize::K1 => OBS_1K,
        SheetSize::K10 => OBS_10K,
    };
    let n_obs = match case.kind {
        CaseKind::Sb1ErcCached
        | CaseKind::Sb2LowerCached
        | CaseKind::Xd9BindingsCold
        | CaseKind::Xd9BindingsInc => obs_count(OBS_FAST),
        _ => obs_count(base_obs),
    };
    let with_breakdown = matches!(
        case.kind,
        CaseKind::Sb1ErcCold | CaseKind::Sb1ErcInc | CaseKind::Sb2LowerCold | CaseKind::Sb2LowerInc
    );

    let mut samples = Vec::with_capacity(n_obs);
    match case.kind {
        CaseKind::Sb1ErcCold => {
            for _ in 0..n_obs {
                let t0 = Instant::now();
                let snap = fx.doc.fork();
                let circuit = Circuit::build(&snap, &fx.symbols);
                let bindings = circuit.bindings(&snap).expect("fresh bindings");
                let t_ctx = Instant::now();
                let diags = run_erc(&snap, &bindings).expect("ERC succeeds");
                let t_end = Instant::now();
                assert!(!blocks_run(&diags));
                black_box(diags);
                samples.push(ObsSample {
                    total_ns: duration_ns(t_end.duration_since(t0)),
                    context_ns: duration_ns(t_ctx.duration_since(t0)),
                    sim_ns: duration_ns(t_end.duration_since(t_ctx)),
                });
            }
            report_observations(case.name, &samples, csv_path, with_breakdown);
            if csv_path.is_none() {
                c.bench_function(case.name, |b| {
                    b.iter(|| {
                        let snap = fx.doc.fork();
                        let circuit = Circuit::build(&snap, &fx.symbols);
                        let bindings = circuit.bindings(&snap).expect("fresh bindings");
                        let diags = run_erc(&snap, &bindings).expect("ERC succeeds");
                        black_box(diags)
                    });
                });
            }
        }
        CaseKind::Sb1ErcInc => {
            for step in 0..n_obs {
                let cmd = fx.set_param_cmd(step);
                let change = fx.doc.apply(cmd).expect("SetParam succeeds");
                let t0 = Instant::now();
                fx.circuit.update(&fx.doc, &fx.symbols, &change);
                let bindings = fx.circuit.bindings(&fx.doc).expect("fresh bindings");
                let t_ctx = Instant::now();
                let diags = run_erc(&fx.doc, &bindings).expect("ERC succeeds");
                let t_end = Instant::now();
                assert!(!blocks_run(&diags));
                black_box(diags);
                let undo = fx.doc.undo().expect("undo succeeds");
                fx.circuit.update(&fx.doc, &fx.symbols, &undo);
                samples.push(ObsSample {
                    total_ns: duration_ns(t_end.duration_since(t0)),
                    context_ns: duration_ns(t_ctx.duration_since(t0)),
                    sim_ns: duration_ns(t_end.duration_since(t_ctx)),
                });
            }
            report_observations(case.name, &samples, csv_path, with_breakdown);
            if csv_path.is_none() {
                let mut step = 0usize;
                c.bench_function(case.name, |b| {
                    b.iter_custom(|iters| {
                        let mut total = Duration::ZERO;
                        for _ in 0..iters {
                            let cmd = fx.set_param_cmd(step);
                            step = step.wrapping_add(1);
                            let change = fx.doc.apply(cmd).expect("SetParam succeeds");
                            let t0 = Instant::now();
                            fx.circuit.update(&fx.doc, &fx.symbols, &change);
                            let bindings = fx.circuit.bindings(&fx.doc).expect("fresh bindings");
                            let diags = run_erc(&fx.doc, &bindings).expect("ERC succeeds");
                            total += t0.elapsed();
                            black_box(diags);
                            let undo = fx.doc.undo().expect("undo succeeds");
                            fx.circuit.update(&fx.doc, &fx.symbols, &undo);
                        }
                        total
                    });
                });
            }
        }
        CaseKind::Sb1ErcCached => {
            let init_bindings = fx.circuit.bindings(&fx.doc).expect("fresh bindings");
            let cached_pair = (init_bindings.lineage(), init_bindings.revision());
            let diags = run_erc(&fx.doc, &init_bindings).expect("ERC succeeds");
            assert!(!blocks_run(&diags));
            let cached_diags: Arc<[ErcDiagnostic]> = Arc::from(diags);

            for _ in 0..n_obs {
                let t0 = Instant::now();
                let bindings = fx.circuit.bindings(&fx.doc).expect("fresh bindings");
                let pair = (bindings.lineage(), bindings.revision());
                assert_eq!(pair, cached_pair);
                let diags = Arc::clone(&cached_diags);
                let elapsed = t0.elapsed();
                black_box(diags);
                let ns = duration_ns(elapsed);
                samples.push(ObsSample {
                    total_ns: ns,
                    context_ns: ns,
                    sim_ns: 0,
                });
            }
            report_observations(case.name, &samples, csv_path, with_breakdown);
            if csv_path.is_none() {
                c.bench_function(case.name, |b| {
                    b.iter(|| {
                        let bindings = fx.circuit.bindings(&fx.doc).expect("fresh bindings");
                        let pair = (bindings.lineage(), bindings.revision());
                        assert_eq!(pair, cached_pair);
                        black_box(Arc::clone(&cached_diags))
                    });
                });
            }
        }
        CaseKind::Sb2LowerCold => {
            for _ in 0..n_obs {
                let t0 = Instant::now();
                let snap = fx.doc.fork();
                let circuit = Circuit::build(&snap, &fx.symbols);
                let bindings = circuit.bindings(&snap).expect("fresh bindings");
                let t_ctx = Instant::now();
                let (ir, sm) = CircuitIr::lower(&snap, &bindings, &Analysis::Op, &[])
                    .expect("lowering succeeds");
                let netlist =
                    emit_netlist(&ir, &SolverOptions::INTERACTIVE).expect("netlist emits");
                let t_end = Instant::now();
                black_box((ir, sm, netlist));
                samples.push(ObsSample {
                    total_ns: duration_ns(t_end.duration_since(t0)),
                    context_ns: duration_ns(t_ctx.duration_since(t0)),
                    sim_ns: duration_ns(t_end.duration_since(t_ctx)),
                });
            }
            report_observations(case.name, &samples, csv_path, with_breakdown);
            if csv_path.is_none() {
                c.bench_function(case.name, |b| {
                    b.iter(|| {
                        let snap = fx.doc.fork();
                        let circuit = Circuit::build(&snap, &fx.symbols);
                        let bindings = circuit.bindings(&snap).expect("fresh bindings");
                        let (ir, sm) = CircuitIr::lower(&snap, &bindings, &Analysis::Op, &[])
                            .expect("lowering succeeds");
                        let netlist =
                            emit_netlist(&ir, &SolverOptions::INTERACTIVE).expect("netlist emits");
                        black_box((ir, sm, netlist))
                    });
                });
            }
        }
        CaseKind::Sb2LowerInc => {
            for step in 0..n_obs {
                let cmd = fx.set_param_cmd(step);
                let change = fx.doc.apply(cmd).expect("SetParam succeeds");
                let t0 = Instant::now();
                fx.circuit.update(&fx.doc, &fx.symbols, &change);
                let bindings = fx.circuit.bindings(&fx.doc).expect("fresh bindings");
                let t_ctx = Instant::now();
                let (ir, sm) = CircuitIr::lower(&fx.doc, &bindings, &Analysis::Op, &[])
                    .expect("lowering succeeds");
                let netlist =
                    emit_netlist(&ir, &SolverOptions::INTERACTIVE).expect("netlist emits");
                let t_end = Instant::now();
                black_box((ir, sm, netlist));
                let undo = fx.doc.undo().expect("undo succeeds");
                fx.circuit.update(&fx.doc, &fx.symbols, &undo);
                samples.push(ObsSample {
                    total_ns: duration_ns(t_end.duration_since(t0)),
                    context_ns: duration_ns(t_ctx.duration_since(t0)),
                    sim_ns: duration_ns(t_end.duration_since(t_ctx)),
                });
            }
            report_observations(case.name, &samples, csv_path, with_breakdown);
            if csv_path.is_none() {
                let mut step = 0usize;
                c.bench_function(case.name, |b| {
                    b.iter_custom(|iters| {
                        let mut total = Duration::ZERO;
                        for _ in 0..iters {
                            let cmd = fx.set_param_cmd(step);
                            step = step.wrapping_add(1);
                            let change = fx.doc.apply(cmd).expect("SetParam succeeds");
                            let t0 = Instant::now();
                            fx.circuit.update(&fx.doc, &fx.symbols, &change);
                            let bindings = fx.circuit.bindings(&fx.doc).expect("fresh bindings");
                            let (ir, sm) = CircuitIr::lower(&fx.doc, &bindings, &Analysis::Op, &[])
                                .expect("lowering succeeds");
                            let netlist = emit_netlist(&ir, &SolverOptions::INTERACTIVE)
                                .expect("netlist emits");
                            total += t0.elapsed();
                            black_box((ir, sm, netlist));
                            let undo = fx.doc.undo().expect("undo succeeds");
                            fx.circuit.update(&fx.doc, &fx.symbols, &undo);
                        }
                        total
                    });
                });
            }
        }
        CaseKind::Sb2LowerCached => {
            let init_bindings = fx.circuit.bindings(&fx.doc).expect("fresh bindings");
            let cached_pair = (init_bindings.lineage(), init_bindings.revision());
            let (ir, sm) = CircuitIr::lower(&fx.doc, &init_bindings, &Analysis::Op, &[])
                .expect("lowering succeeds");
            let netlist = emit_netlist(&ir, &SolverOptions::INTERACTIVE).expect("netlist emits");
            let cached_ir = Arc::new(ir);
            let cached_sm = Arc::new(sm);
            let cached_netlist: Arc<str> = Arc::from(netlist);

            for _ in 0..n_obs {
                let t0 = Instant::now();
                let bindings = fx.circuit.bindings(&fx.doc).expect("fresh bindings");
                let pair = (bindings.lineage(), bindings.revision());
                assert_eq!(pair, cached_pair);
                let lowered = (
                    Arc::clone(&cached_ir),
                    Arc::clone(&cached_sm),
                    Arc::clone(&cached_netlist),
                );
                let elapsed = t0.elapsed();
                black_box(lowered);
                let ns = duration_ns(elapsed);
                samples.push(ObsSample {
                    total_ns: ns,
                    context_ns: ns,
                    sim_ns: 0,
                });
            }
            report_observations(case.name, &samples, csv_path, with_breakdown);
            if csv_path.is_none() {
                c.bench_function(case.name, |b| {
                    b.iter(|| {
                        let bindings = fx.circuit.bindings(&fx.doc).expect("fresh bindings");
                        let pair = (bindings.lineage(), bindings.revision());
                        assert_eq!(pair, cached_pair);
                        black_box((
                            Arc::clone(&cached_ir),
                            Arc::clone(&cached_sm),
                            Arc::clone(&cached_netlist),
                        ))
                    });
                });
            }
        }
        CaseKind::Xd9BindingsCold => {
            for _ in 0..n_obs {
                let t0 = Instant::now();
                let bindings = fx.circuit.bindings(&fx.doc).expect("fresh bindings");
                let mut acc = 0usize;
                for net in bindings.nets() {
                    acc += net.pins.len() + net.labels.len() + net.ground.len();
                }
                let elapsed = t0.elapsed();
                black_box(acc);
                let ns = duration_ns(elapsed);
                samples.push(ObsSample {
                    total_ns: ns,
                    context_ns: ns,
                    sim_ns: 0,
                });
            }
            report_observations(case.name, &samples, csv_path, with_breakdown);
            if csv_path.is_none() {
                c.bench_function(case.name, |b| {
                    b.iter(|| {
                        let bindings = fx.circuit.bindings(&fx.doc).expect("fresh bindings");
                        let mut acc = 0usize;
                        for net in bindings.nets() {
                            acc += net.pins.len() + net.labels.len() + net.ground.len();
                        }
                        black_box(acc)
                    });
                });
            }
        }
        CaseKind::Xd9BindingsInc => {
            for step in 0..n_obs {
                let cmd = fx.set_param_cmd(step);
                let change = fx.doc.apply(cmd).expect("SetParam succeeds");
                fx.circuit.update(&fx.doc, &fx.symbols, &change);
                let t0 = Instant::now();
                let bindings = fx.circuit.bindings(&fx.doc).expect("fresh bindings");
                let mut acc = 0usize;
                for net in bindings.nets() {
                    acc += net.pins.len() + net.labels.len() + net.ground.len();
                }
                let elapsed = t0.elapsed();
                black_box(acc);
                let undo = fx.doc.undo().expect("undo succeeds");
                fx.circuit.update(&fx.doc, &fx.symbols, &undo);
                let ns = duration_ns(elapsed);
                samples.push(ObsSample {
                    total_ns: ns,
                    context_ns: ns,
                    sim_ns: 0,
                });
            }
            report_observations(case.name, &samples, csv_path, with_breakdown);
            if csv_path.is_none() {
                let mut step = 0usize;
                c.bench_function(case.name, |b| {
                    b.iter_custom(|iters| {
                        let mut total = Duration::ZERO;
                        for _ in 0..iters {
                            let cmd = fx.set_param_cmd(step);
                            step = step.wrapping_add(1);
                            let change = fx.doc.apply(cmd).expect("SetParam succeeds");
                            fx.circuit.update(&fx.doc, &fx.symbols, &change);
                            let t0 = Instant::now();
                            let bindings = fx.circuit.bindings(&fx.doc).expect("fresh bindings");
                            let mut acc = 0usize;
                            for net in bindings.nets() {
                                acc += net.pins.len() + net.labels.len() + net.ground.len();
                            }
                            total += t0.elapsed();
                            black_box(acc);
                            let undo = fx.doc.undo().expect("undo succeeds");
                            fx.circuit.update(&fx.doc, &fx.symbols, &undo);
                        }
                        total
                    });
                });
            }
        }
    }
}

fn bench(c: &mut Criterion) {
    let selected = std::env::var("OMNIA_SIM_CASE").ok();
    let csv_path = std::env::var("OMNIA_SIM_CSV").ok();
    if csv_path.is_some() && selected.is_none() {
        panic!("OMNIA_SIM_CSV requires OMNIA_SIM_CASE to select one case");
    }

    match selected.as_deref() {
        Some(name) => {
            let case = CASES
                .iter()
                .find(|case| case.name == name)
                .unwrap_or_else(|| panic!("unknown OMNIA_SIM_CASE: {name}"));
            let mut fx = SheetFixture::build(case.size);
            run_case(c, case, &mut fx, csv_path.as_deref());
        }
        None => {
            let mut fx_1k = SheetFixture::build(SheetSize::K1);
            let mut fx_10k = SheetFixture::build(SheetSize::K10);
            for case in &CASES {
                let fx = match case.size {
                    SheetSize::K1 => &mut fx_1k,
                    SheetSize::K10 => &mut fx_10k,
                };
                run_case(c, case, fx, None);
            }
        }
    }
}

criterion_group! {
    name = benches;
    config = Criterion::default()
        .sample_size(10)
        .warm_up_time(Duration::from_millis(500))
        .measurement_time(Duration::from_secs(1));
    targets = bench
}
criterion_main!(benches);
