//! E0.3 Spike ES1 benchmark & RSS probe binary.
//!
//! Subcommands:
//!   prepare-cache --cwasm-dir <new-private-dir> [--count 5]
//!     Requires `OMNIA_E03_CACHE_TOKEN` (per-campaign secret >= 16 chars). Atomically creates
//!     `<new-private-dir>`, compiles and serializes `count` distinct `.cwasm` artifacts, marks
//!     them read-only, and writes a read-only `manifest.v1` authenticating each file with
//!     `(token, current_exe_sha256, ENGINE_CONFIG_TAG, filename, bytes)`.
//!
//!   bench --out <dir> --work <private-dir> [--reps 10]
//!     Writes `order.txt` BEFORE rep 0, opens `timings.csv` and flushes every completed case's
//!     rows immediately so mid-run failures never lose prior samples, and creates its own private
//!     verified `.cwasm` cache directory inside `--work`.
//!
//!   cold-start --cwasm-dir <verified-dir> [--filename plugin-0.cwasm]
//!     Requires `OMNIA_E03_CACHE_TOKEN`. Verifies `manifest.v1`, executable SHA-256, read-only
//!     metadata, and MAC while holding a read-only lock handle before calling
//!     `Component::deserialize_file`. Prints one JSON line.
//!
//!   rss-probe --cwasm-dir <verified-dir> --instances <N>
//!     Requires `OMNIA_E03_CACHE_TOKEN`. Verifies and locks every `.cwasm` before deserializing,
//!     keeping lock handles alive until `after_drop`. Prints one JSON line with separate
//!     `private_bytes` (Windows) and `rss_anon_bytes` (Linux) fields; fails non-zero if OS memory
//!     counters cannot be read.

use std::env;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use omnia_e03_spike::{
    EpochTicker, ProcessMemory, SpikePlugin, build_engine, build_linker, compile_component,
    is_epoch_interrupt, new_store, process_memory, sha256_hex, verify_and_lock_cwasm,
    write_verified_cache,
};
use wasmtime::component::Component;

const GUEST_WASM: &[u8] = include_bytes!("../../guest/spike-plugin.wasm");
const TOKEN_ENV: &str = "OMNIA_E03_CACHE_TOKEN";

const CASES: &[&str] = &[
    "cold_engine_init",
    "compile_and_serialize",
    "cached_load_mem",
    "cached_load_file",
    "calls_1000",
    "epoch_abort_10ms_1tick",
    "epoch_abort_250ms_hook",
];

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: spike_bench <bench|prepare-cache|cold-start|rss-probe> ...");
        std::process::exit(2);
    }

    let res = match args[0].as_str() {
        "bench" => cmd_bench(&args[1..]),
        "prepare-cache" => cmd_prepare_cache(&args[1..]),
        "cold-start" => cmd_cold_start(&args[1..]),
        "rss-probe" => cmd_rss_probe(&args[1..]),
        other => Err(format!("unknown subcommand: {other}")),
    };

    if let Err(err) = res {
        eprintln!("spike_bench error: {err}");
        std::process::exit(1);
    }
}

fn flag_val(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}

fn require_token() -> Result<String, String> {
    let token = env::var(TOKEN_ENV)
        .map_err(|_| format!("missing required environment variable {TOKEN_ENV}"))?;
    if token.len() < 16 {
        return Err(format!("{TOKEN_ENV} must be at least 16 characters"));
    }
    Ok(token)
}

fn cmd_prepare_cache(args: &[String]) -> Result<(), String> {
    let out_dir = PathBuf::from(flag_val(args, "--cwasm-dir").ok_or("--cwasm-dir required")?);
    let count: usize = flag_val(args, "--count")
        .as_deref()
        .unwrap_or("5")
        .parse()
        .map_err(|e| format!("invalid --count: {e}"))?;
    let token = require_token()?;

    let engine = build_engine().map_err(|e| format!("build engine: {e}"))?;
    let sizes = write_verified_cache(&out_dir, &engine, GUEST_WASM, count, &token)?;
    println!(
        "{{\"count\":{},\"wasm_bytes\":{},\"cwasm_bytes\":{:?}}}",
        count,
        GUEST_WASM.len(),
        sizes
    );
    Ok(())
}

fn cmd_cold_start(args: &[String]) -> Result<(), String> {
    let cwasm_dir = PathBuf::from(flag_val(args, "--cwasm-dir").ok_or("--cwasm-dir required")?);
    let filename = flag_val(args, "--filename").unwrap_or_else(|| "plugin-0.cwasm".to_string());
    let token = require_token()?;

    // Verify provenance (executable SHA-256, engine tag, campaign token MAC) and acquire a
    // read-only no-write-share lock handle before any `Component::deserialize_file` call.
    let tv0 = Instant::now();
    let locked = verify_and_lock_cwasm(&cwasm_dir, &filename, &token)?;
    let verify_ms = tv0.elapsed().as_secs_f64() * 1e3;

    let t0 = Instant::now();
    let engine = build_engine().map_err(|e| format!("build engine: {e}"))?;
    let t_engine = t0.elapsed();

    let linker = build_linker(&engine).map_err(|e| format!("build linker: {e}"))?;
    let t_linker = t0.elapsed();

    let verified = locked
        .deserialize(&engine)
        .map_err(|e| format!("deserialize_file: {e}"))?;
    let t_deser = t0.elapsed();

    let mut store = new_store(&engine, 1, 1000);
    store.set_epoch_deadline(1_000);
    let instance = SpikePlugin::instantiate(&mut store, &verified.component, &linker)
        .map_err(|e| format!("instantiate: {e}"))?;
    let t_inst = t0.elapsed();

    let out = instance
        .call_run_command(&mut store, "example.omnia.erc", "{\"sheet\":\"1k\"}")
        .map_err(|e| format!("first call trap: {e}"))?
        .map_err(|e| format!("first call err: {e}"))?;
    let t_call = t0.elapsed();
    if !out.starts_with("{\"ok\":true,") {
        return Err(format!("unexpected first call reply: {out}"));
    }

    println!(
        "{{\"verify_cache_ms\":{:.4},\"engine_init_ms\":{:.4},\"linker_ms\":{:.4},\"deserialize_file_ms\":{:.4},\"instantiate_ms\":{:.4},\"first_call_ms\":{:.4},\"total_ms\":{:.4}}}",
        verify_ms,
        t_engine.as_secs_f64() * 1e3,
        (t_linker - t_engine).as_secs_f64() * 1e3,
        (t_deser - t_linker).as_secs_f64() * 1e3,
        (t_inst - t_deser).as_secs_f64() * 1e3,
        (t_call - t_inst).as_secs_f64() * 1e3,
        t_call.as_secs_f64() * 1e3,
    );
    Ok(())
}

fn cmd_rss_probe(args: &[String]) -> Result<(), String> {
    let cwasm_dir = PathBuf::from(flag_val(args, "--cwasm-dir").ok_or("--cwasm-dir required")?);
    let instances: usize = flag_val(args, "--instances")
        .as_deref()
        .unwrap_or("1")
        .parse()
        .map_err(|e| format!("invalid --instances: {e}"))?;
    let token = require_token()?;

    let baseline = process_memory()?;

    let engine = build_engine().map_err(|e| format!("build engine: {e}"))?;
    let linker = build_linker(&engine).map_err(|e| format!("build linker: {e}"))?;
    let after_engine = process_memory()?;

    let mut loaded = Vec::with_capacity(instances);
    for idx in 0..instances {
        let filename = format!("plugin-{idx}.cwasm");
        let locked = verify_and_lock_cwasm(&cwasm_dir, &filename, &token)?;
        let verified = locked
            .deserialize(&engine)
            .map_err(|e| format!("deserialize_file {filename}: {e}"))?;
        let mut store = new_store(&engine, (idx + 1) as u64, 1000);
        store.set_epoch_deadline(1_000);
        let inst = SpikePlugin::instantiate(&mut store, &verified.component, &linker)
            .map_err(|e| format!("instantiate {filename}: {e}"))?;
        loaded.push((verified, store, inst));
    }
    let after_load_dormant = process_memory()?;

    // Activate instance 0 (matches EB8: 1 active workbench, rest dormant).
    if let Some((_, store, inst)) = loaded.first_mut() {
        let out = inst
            .call_run_command(store, "example.omnia.erc", "{\"sheet\":\"1k\"}")
            .map_err(|e| format!("active 0 trap: {e}"))?
            .map_err(|e| format!("active 0 err: {e}"))?;
        if !out.starts_with("{\"ok\":true,") {
            return Err(format!("unexpected active 0 reply: {out}"));
        }
    }
    let after_active_1 = process_memory()?;

    // Activate all remaining instances to measure worst-case touched pages.
    for (_, store, inst) in loaded.iter_mut().skip(1) {
        let out = inst
            .call_run_command(store, "example.omnia.erc", "{\"sheet\":\"1k\"}")
            .map_err(|e| format!("active trap: {e}"))?
            .map_err(|e| format!("active err: {e}"))?;
        if !out.starts_with("{\"ok\":true,") {
            return Err(format!("unexpected active reply: {out}"));
        }
    }
    let after_active_all = process_memory()?;

    drop(loaded);
    let after_drop = process_memory()?;

    println!(
        "{{\"instances\":{},\"baseline\":{},\"engine_init\":{},\"loaded_dormant\":{},\"active_1\":{},\"active_all\":{},\"after_drop\":{}}}",
        instances,
        mem_json(baseline),
        mem_json(after_engine),
        mem_json(after_load_dormant),
        mem_json(after_active_1),
        mem_json(after_active_all),
        mem_json(after_drop),
    );
    Ok(())
}

fn opt_u64_json(v: Option<u64>) -> String {
    match v {
        Some(n) => n.to_string(),
        None => "null".to_string(),
    }
}

fn mem_json(m: ProcessMemory) -> String {
    format!(
        "{{\"rss_bytes\":{},\"peak_rss_bytes\":{},\"private_bytes\":{},\"rss_anon_bytes\":{}}}",
        m.rss_bytes,
        m.peak_rss_bytes,
        opt_u64_json(m.private_bytes),
        opt_u64_json(m.rss_anon_bytes),
    )
}

fn cmd_bench(args: &[String]) -> Result<(), String> {
    let out_dir = PathBuf::from(flag_val(args, "--out").ok_or("--out required")?);
    let work_dir = PathBuf::from(flag_val(args, "--work").ok_or("--work required")?);
    let reps: usize = flag_val(args, "--reps")
        .as_deref()
        .unwrap_or("10")
        .parse()
        .map_err(|e| format!("invalid --reps: {e}"))?;

    fs::create_dir_all(&out_dir).map_err(|e| format!("mkdir out: {e}"))?;
    fs::create_dir_all(&work_dir).map_err(|e| format!("mkdir work: {e}"))?;

    // Build an internal per-run verified cache inside `--work` so `cached_load_file` enforces the
    // exact same provenance + immutability contract as `cold-start` and `rss-probe`.
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("clock: {e}"))?
        .as_nanos();
    let internal_token = sha256_hex(format!("bench-{}-{nanos}", std::process::id()).as_bytes());
    let bench_cache_dir = work_dir.join(format!("bench-cache-{}-{nanos}", std::process::id()));

    let setup_engine = build_engine().map_err(|e| format!("setup engine: {e}"))?;
    let sizes = write_verified_cache(
        &bench_cache_dir,
        &setup_engine,
        GUEST_WASM,
        1,
        &internal_token,
    )?;
    let cwasm_bytes = fs::read(bench_cache_dir.join("plugin-0.cwasm"))
        .map_err(|e| format!("read cached bytes: {e}"))?;
    debug_assert_eq!(cwasm_bytes.len(), sizes[0]);
    drop(setup_engine);

    // 1. Pre-compute and flush the fixed rotating schedule BEFORE timing begins (canvas plan 2.1).
    let mut schedule: Vec<Vec<usize>> = Vec::with_capacity(reps);
    let mut order_lines = Vec::with_capacity(reps);
    for rep in 0..reps {
        let start_idx = rep % CASES.len();
        let mut rep_cases = Vec::with_capacity(CASES.len());
        let mut rep_names = Vec::with_capacity(CASES.len());
        for offset in 0..CASES.len() {
            let case_idx = (start_idx + offset) % CASES.len();
            rep_cases.push(case_idx);
            rep_names.push(CASES[case_idx]);
        }
        order_lines.push(format!("rep {}: {}", rep + 1, rep_names.join(" -> ")));
        schedule.push(rep_cases);
    }
    let order_path = out_dir.join("order.txt");
    {
        let mut order_file = File::create(&order_path)
            .map_err(|e| format!("create {}: {e}", order_path.display()))?;
        order_file
            .write_all((order_lines.join("\n") + "\n").as_bytes())
            .map_err(|e| format!("write order.txt: {e}"))?;
        order_file
            .flush()
            .map_err(|e| format!("flush order.txt: {e}"))?;
    }

    // 2. Open timings.csv and stream+flush each completed case immediately so mid-run failures
    //    preserve all prior raw samples.
    let csv_path = out_dir.join("timings.csv");
    let mut csv_writer = BufWriter::new(
        File::create(&csv_path).map_err(|e| format!("create {}: {e}", csv_path.display()))?,
    );
    writeln!(csv_writer, "rep,case,sample,ms").map_err(|e| format!("write csv header: {e}"))?;
    csv_writer
        .flush()
        .map_err(|e| format!("flush csv header: {e}"))?;

    let mut per_case_reps: Vec<Vec<Vec<f64>>> = vec![Vec::with_capacity(reps); CASES.len()];
    let mut total_rows: usize = 0;

    for (rep, rep_cases) in schedule.iter().enumerate() {
        for &case_idx in rep_cases {
            let case_name = CASES[case_idx];
            let samples_ms = run_case(case_name, &cwasm_bytes, &bench_cache_dir, &internal_token)?;
            for (sample_idx, &ms) in samples_ms.iter().enumerate() {
                writeln!(csv_writer, "{rep},{case_name},{sample_idx},{ms:.6}")
                    .map_err(|e| format!("write csv row: {e}"))?;
                total_rows += 1;
            }
            csv_writer
                .flush()
                .map_err(|e| format!("flush csv after rep {rep} {case_name}: {e}"))?;
            per_case_reps[case_idx].push(samples_ms);
        }
    }

    // Compute per-case summary: median of run p99s, run p99 min/max, overall p50/p95/p99.
    let mut json_cases = Vec::new();
    println!(
        "E0.3 timing campaign ({reps} rotating reps, {total_rows} raw samples, wasm={} B, cwasm={} B):",
        GUEST_WASM.len(),
        cwasm_bytes.len()
    );
    println!(
        "{:<26} {:>12} {:>24} {:>10} {:>10}",
        "case", "med run p99", "run p99 range", "all p50", "all max"
    );
    for (case_idx, &case_name) in CASES.iter().enumerate() {
        let mut run_p99s = Vec::with_capacity(reps);
        let mut all_samples = Vec::new();
        for rep_samples in &per_case_reps[case_idx] {
            run_p99s.push(percentile(rep_samples, 0.99));
            all_samples.extend_from_slice(rep_samples);
        }
        let med_p99 = median(&run_p99s);
        let min_p99 = run_p99s.iter().copied().fold(f64::INFINITY, f64::min);
        let max_p99 = run_p99s.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let all_p50 = percentile(&all_samples, 0.50);
        let all_p95 = percentile(&all_samples, 0.95);
        let all_p99 = percentile(&all_samples, 0.99);
        let all_max = all_samples
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);

        println!(
            "{:<26} {:>9.3} ms {:>9.3}..{:<9.3} ms {:>7.3} ms {:>7.3} ms",
            case_name, med_p99, min_p99, max_p99, all_p50, all_max
        );

        let run_p99_str: Vec<String> = run_p99s.iter().map(|v| format!("{v:.6}")).collect();
        json_cases.push(format!(
            "    \"{}\": {{\"samples_per_rep\":{},\"total_samples\":{},\"median_run_p99_ms\":{:.6},\"run_p99_min_ms\":{:.6},\"run_p99_max_ms\":{:.6},\"all_p50_ms\":{:.6},\"all_p95_ms\":{:.6},\"all_p99_ms\":{:.6},\"all_max_ms\":{:.6},\"run_p99s_ms\":[{}]}}",
            case_name,
            per_case_reps[case_idx][0].len(),
            all_samples.len(),
            med_p99,
            min_p99,
            max_p99,
            all_p50,
            all_p95,
            all_p99,
            all_max,
            run_p99_str.join(", ")
        ));
    }

    let summary_json = format!(
        "{{\n  \"reps\": {},\n  \"wasm_bytes\": {},\n  \"cwasm_bytes\": {},\n  \"cases\": {{\n{}\n  }}\n}}\n",
        reps,
        GUEST_WASM.len(),
        cwasm_bytes.len(),
        json_cases.join(",\n")
    );
    fs::write(out_dir.join("timings.json"), summary_json)
        .map_err(|e| format!("write timings.json: {e}"))?;
    Ok(())
}

fn run_case(
    case_name: &str,
    cwasm_bytes: &[u8],
    bench_cache_dir: &Path,
    internal_token: &str,
) -> Result<Vec<f64>, String> {
    match case_name {
        "cold_engine_init" => {
            for _ in 0..2 {
                let e = build_engine().map_err(|e| format!("warmup engine: {e}"))?;
                std::hint::black_box(e);
            }
            let mut out = Vec::with_capacity(20);
            for _ in 0..20 {
                let t0 = Instant::now();
                let e = build_engine().map_err(|e| format!("engine: {e}"))?;
                out.push(t0.elapsed().as_secs_f64() * 1e3);
                std::hint::black_box(e);
            }
            Ok(out)
        }
        "compile_and_serialize" => {
            let engine = build_engine().map_err(|e| format!("engine: {e}"))?;
            for _ in 0..2 {
                let c = compile_component(&engine, GUEST_WASM)
                    .map_err(|e| format!("warmup compile: {e}"))?;
                let b = c
                    .serialize()
                    .map_err(|e| format!("warmup serialize: {e}"))?;
                std::hint::black_box(b);
            }
            let mut out = Vec::with_capacity(20);
            for _ in 0..20 {
                let t0 = Instant::now();
                let c =
                    compile_component(&engine, GUEST_WASM).map_err(|e| format!("compile: {e}"))?;
                let b = c.serialize().map_err(|e| format!("serialize: {e}"))?;
                out.push(t0.elapsed().as_secs_f64() * 1e3);
                std::hint::black_box(b);
            }
            Ok(out)
        }
        "cached_load_mem" => {
            let engine = build_engine().map_err(|e| format!("engine: {e}"))?;
            let linker = build_linker(&engine).map_err(|e| format!("linker: {e}"))?;
            for _ in 0..5 {
                // SAFETY: `cwasm_bytes` was serialized by this exact process and engine config.
                let c = unsafe { Component::deserialize(&engine, cwasm_bytes) }
                    .map_err(|e| format!("warmup deser: {e}"))?;
                let mut s = new_store(&engine, 1, 1000);
                s.set_epoch_deadline(1_000);
                let i = SpikePlugin::instantiate(&mut s, &c, &linker)
                    .map_err(|e| format!("warmup inst: {e}"))?;
                std::hint::black_box(i);
            }
            let mut out = Vec::with_capacity(50);
            for _ in 0..50 {
                let t0 = Instant::now();
                // SAFETY: `cwasm_bytes` was serialized by this exact process and engine config.
                let c = unsafe { Component::deserialize(&engine, cwasm_bytes) }
                    .map_err(|e| format!("deser: {e}"))?;
                let mut s = new_store(&engine, 1, 1000);
                s.set_epoch_deadline(1_000);
                let i = SpikePlugin::instantiate(&mut s, &c, &linker)
                    .map_err(|e| format!("inst: {e}"))?;
                out.push(t0.elapsed().as_secs_f64() * 1e3);
                std::hint::black_box(i);
            }
            Ok(out)
        }
        "cached_load_file" => {
            let engine = build_engine().map_err(|e| format!("engine: {e}"))?;
            let linker = build_linker(&engine).map_err(|e| format!("linker: {e}"))?;
            for _ in 0..5 {
                let locked =
                    verify_and_lock_cwasm(bench_cache_dir, "plugin-0.cwasm", internal_token)?;
                let verified = locked
                    .deserialize(&engine)
                    .map_err(|e| format!("warmup deser_file: {e}"))?;
                let mut s = new_store(&engine, 1, 1000);
                s.set_epoch_deadline(1_000);
                let i = SpikePlugin::instantiate(&mut s, &verified.component, &linker)
                    .map_err(|e| format!("warmup inst: {e}"))?;
                std::hint::black_box(i);
            }
            let mut out = Vec::with_capacity(50);
            for _ in 0..50 {
                // Verify & acquire the read-only lock handle outside the timed `deserialize_file`
                // + `instantiate` window so we measure pure OS mmap load + instantiation while
                // upholding the full provenance/immutability contract.
                let locked =
                    verify_and_lock_cwasm(bench_cache_dir, "plugin-0.cwasm", internal_token)?;
                let t0 = Instant::now();
                let verified = locked
                    .deserialize(&engine)
                    .map_err(|e| format!("deser_file: {e}"))?;
                let mut s = new_store(&engine, 1, 1000);
                s.set_epoch_deadline(1_000);
                let i = SpikePlugin::instantiate(&mut s, &verified.component, &linker)
                    .map_err(|e| format!("inst: {e}"))?;
                out.push(t0.elapsed().as_secs_f64() * 1e3);
                std::hint::black_box((verified, i));
            }
            Ok(out)
        }
        "calls_1000" => {
            let engine = build_engine().map_err(|e| format!("engine: {e}"))?;
            let linker = build_linker(&engine).map_err(|e| format!("linker: {e}"))?;
            // SAFETY: `cwasm_bytes` was serialized by this exact process and engine config.
            let c = unsafe { Component::deserialize(&engine, cwasm_bytes) }
                .map_err(|e| format!("deser: {e}"))?;
            let mut store = new_store(&engine, 42, 1000);
            store.set_epoch_deadline(1_000_000);
            let inst = SpikePlugin::instantiate(&mut store, &c, &linker)
                .map_err(|e| format!("inst: {e}"))?;

            for _ in 0..100 {
                let r = inst
                    .call_run_command(&mut store, "example.omnia.erc", "{\"sheet\":\"1k\"}")
                    .map_err(|e| format!("warmup call trap: {e}"))?
                    .map_err(|e| format!("warmup call err: {e}"))?;
                std::hint::black_box(r);
            }

            let mut out = Vec::with_capacity(10);
            for batch in 0..10u64 {
                store.data_mut().revision = batch + 1;
                let t0 = Instant::now();
                for _ in 0..1_000 {
                    let r = inst
                        .call_run_command(&mut store, "example.omnia.erc", "{\"sheet\":\"1k\"}")
                        .map_err(|e| format!("call trap: {e}"))?
                        .map_err(|e| format!("call err: {e}"))?;
                    std::hint::black_box(r);
                }
                out.push(t0.elapsed().as_secs_f64() * 1e3);
            }
            Ok(out)
        }
        "epoch_abort_10ms_1tick" => {
            let engine = build_engine().map_err(|e| format!("engine: {e}"))?;
            let linker = build_linker(&engine).map_err(|e| format!("linker: {e}"))?;
            // SAFETY: `cwasm_bytes` was serialized by this exact process and engine config.
            let c = unsafe { Component::deserialize(&engine, cwasm_bytes) }
                .map_err(|e| format!("deser: {e}"))?;
            let _ticker = EpochTicker::start(engine.clone(), 10);

            let mut out = Vec::with_capacity(10);
            for iter in 0..11 {
                let mut store = new_store(&engine, 1, 1);
                store.set_epoch_deadline(1);
                let inst = SpikePlugin::instantiate(&mut store, &c, &linker)
                    .map_err(|e| format!("inst: {e}"))?;
                let t0 = Instant::now();
                let err = inst
                    .call_spin_forever(&mut store)
                    .err()
                    .ok_or("spin_forever did not trap")?;
                let ms = t0.elapsed().as_secs_f64() * 1e3;
                if !is_epoch_interrupt(&err) {
                    return Err(format!("expected Trap::Interrupt, got {err:?}"));
                }
                if iter > 0 {
                    out.push(ms);
                }
            }
            Ok(out)
        }
        "epoch_abort_250ms_hook" => {
            let engine = build_engine().map_err(|e| format!("engine: {e}"))?;
            let linker = build_linker(&engine).map_err(|e| format!("linker: {e}"))?;
            // SAFETY: `cwasm_bytes` was serialized by this exact process and engine config.
            let c = unsafe { Component::deserialize(&engine, cwasm_bytes) }
                .map_err(|e| format!("deser: {e}"))?;
            let _ticker = EpochTicker::start(engine.clone(), 10);

            let mut out = Vec::with_capacity(2);
            for _ in 0..2 {
                let mut store = new_store(&engine, 1, 1);
                store.set_epoch_deadline(25);
                let inst = SpikePlugin::instantiate(&mut store, &c, &linker)
                    .map_err(|e| format!("inst: {e}"))?;
                let t0 = Instant::now();
                let err = inst
                    .call_spin_forever(&mut store)
                    .err()
                    .ok_or("spin_forever did not trap")?;
                let ms = t0.elapsed().as_secs_f64() * 1e3;
                if !is_epoch_interrupt(&err) {
                    return Err(format!("expected Trap::Interrupt, got {err:?}"));
                }
                out.push(ms);
            }
            Ok(out)
        }
        other => Err(format!("unknown case: {other}")),
    }
}

fn percentile(samples: &[f64], p: f64) -> f64 {
    assert!(!samples.is_empty());
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let rank = ((sorted.len() as f64) * p).ceil() as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[idx]
}

fn median(samples: &[f64]) -> f64 {
    assert!(!samples.is_empty());
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        0.5 * (sorted[n / 2 - 1] + sorted[n / 2])
    }
}
