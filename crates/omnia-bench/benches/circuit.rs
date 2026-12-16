//! Circuit-context (`omnia-circuit`) performance and memory benchmarks (`CB1`–`CB8`, `CB10`, `XD9`).
//!
//! Covers:
//! - `CB1`: `Circuit::update` + `Journal::record` + `OutlineCache::update` paired with the frozen
//!   command-boundary cases on `StressSheet::Parts10k` (`move_100_parts_10k`, `move_100_wires_10k`,
//!   `move_100_mixed_10k`, apply and undo).
//! - `CB2`: `Circuit::build` (and full open with `Journal::open` + `OutlineCache::build`) on `10k`.
//! - `CB3`: Point queries (`net_of_pin`, `net_by_key`, `nets_by_name`, `resolve`, pin-on-net check)
//!   across varied seeded targets including the sheet's largest net and densest neighbourhood.
//! - `CB4`: Single-page views (`outline`, `focus` depth 2, `net`, `since`, `findings`) rendered via
//!   `RenderScratch` + `OutlineCache` in both `Format::Lines` and `Format::Json`.
//! - `CB5`: 4-view `context` bundle at the default 12 KB (`12_288` B) budget in both formats.
//! - `CB6`: Whole-sheet `outline` of `10k` under `RenderBudget::Unlimited` in both formats.
//! - `CB7`: Tier 2 findings, full recompute (`Circuit::tier2_findings` on a circuit that has not
//!   computed them) and the cached repeat, on `Modelled10k` (every part carries a simulation
//!   binding) and on the unmodelled `Parts10k` baseline.
//! - `XD9`: Whole-sheet `Circuit::bindings(&doc)` read (cold and post-incremental edit).
//! - `CB8`: `Recognition::update` local rematch after one single-part edit (apply and undo) on a
//!   10,000-part recognition sheet built here from catalog definitions (1,250 cells, each holding
//!   a divider, a non-inverting amplifier, an RC low-pass and a decoupling capacitor), plus a
//!   recorded full `Recognition::build` pass (`C4.1`). The stress sheets wire each part only to
//!   its own stubs, so no two parts share a net and nothing on them can be recognised.
//! - `CB10` (`--features circuit-mem-probe`): resident heap bytes of `Circuit`, `Journal`, and
//!   `OutlineCache` on `10k`, isolated from timed runs via an opt-in global allocator.
//!
//! Run timed benchmarks (and HDRHistogram p50/p95/p99 observations):
//!   `cargo bench -p omnia-bench --bench circuit`
//!
//! Run only some groups (setup included), for example the `CB8` recognition cases:
//!   `OMNIA_CIRCUIT_CASES=cb8 cargo bench -p omnia-bench --bench circuit`
//! Groups: `cb1`, `cb2`, `cb3`, `cb4` (also `cb5` and `cb6`, measured in the same group), `cb7`,
//! `xd9`, `cb8`. Unset or empty runs every group; an unknown name stops the run with an error.
//!
//! Run resident memory probe (`CB10`):
//!   `cargo bench -p omnia-bench --features circuit-mem-probe --bench circuit`

use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};

#[cfg(feature = "circuit-mem-probe")]
mod mem_probe {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::hint::black_box;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    use criterion::Criterion;
    use omnia_bench::generate::{StressSheet, generate};
    use omnia_circuit::{Circuit, Journal, OutlineCache};
    use omnia_symbols::SymbolLibrary;

    /// `CB10` resident memory ceiling on `10k`: 40 MiB.
    const CB10_RESIDENT_LIMIT_BYTES: usize = 40 * 1024 * 1024;

    /// Opt-in global allocator delegating to [`System`] while tracking live and peak heap bytes
    /// for `CB10`. Compiled only under `--features circuit-mem-probe` so timed latency runs stay
    /// completely uninstrumented.
    struct CircuitResidentAlloc;

    static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
    static PEAK_BYTES: AtomicUsize = AtomicUsize::new(0);

    #[inline]
    fn add_live(by: usize) {
        let live = LIVE_BYTES.fetch_add(by, Relaxed) + by;
        PEAK_BYTES.fetch_max(live, Relaxed);
    }

    // SAFETY: forwards every allocation directly to `System` with identical arguments.
    unsafe impl GlobalAlloc for CircuitResidentAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            // SAFETY: forwarded contract.
            let ptr = unsafe { System.alloc(layout) };
            if !ptr.is_null() {
                add_live(layout.size());
            }
            ptr
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            // SAFETY: forwarded contract.
            let ptr = unsafe { System.alloc_zeroed(layout) };
            if !ptr.is_null() {
                add_live(layout.size());
            }
            ptr
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: forwarded contract.
            unsafe { System.dealloc(ptr, layout) };
            LIVE_BYTES.fetch_sub(layout.size(), Relaxed);
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            // SAFETY: forwarded contract.
            let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
            if !new_ptr.is_null() {
                if new_size >= layout.size() {
                    add_live(new_size - layout.size());
                } else {
                    LIVE_BYTES.fetch_sub(layout.size() - new_size, Relaxed);
                }
            }
            new_ptr
        }
    }

    #[global_allocator]
    static GLOBAL: CircuitResidentAlloc = CircuitResidentAlloc;

    fn reset_peak_to_live() -> usize {
        let live = LIVE_BYTES.load(Relaxed);
        PEAK_BYTES.store(live, Relaxed);
        live
    }

    pub fn bench_cb10_memory(c: &mut Criterion) {
        let doc = generate(StressSheet::Parts10k, 42);
        let symbols = SymbolLibrary::builtin();
        let (parts, wires) = StressSheet::Parts10k.counts();

        let base_live = reset_peak_to_live();
        let circuit = Circuit::build(&doc, &symbols);
        let after_circuit_live = LIVE_BYTES.load(Relaxed);
        let peak_during_circuit = PEAK_BYTES.load(Relaxed);

        let after_circuit_peak_base = reset_peak_to_live();
        let journal = Journal::open(&circuit, &doc);
        let after_journal_live = LIVE_BYTES.load(Relaxed);
        let peak_during_journal = PEAK_BYTES.load(Relaxed);

        let after_journal_peak_base = reset_peak_to_live();
        let outline_cache = OutlineCache::build(&circuit, &doc, &symbols);
        let after_outline_live = LIVE_BYTES.load(Relaxed);
        let peak_during_outline = PEAK_BYTES.load(Relaxed);

        let circuit_bytes = after_circuit_live.saturating_sub(base_live);
        let journal_bytes = after_journal_live.saturating_sub(after_circuit_peak_base);
        let outline_bytes = after_outline_live.saturating_sub(after_journal_peak_base);
        let total_resident_bytes = after_outline_live.saturating_sub(base_live);
        let build_peak_extra = [
            peak_during_circuit.saturating_sub(base_live),
            peak_during_journal.saturating_sub(base_live),
            peak_during_outline.saturating_sub(base_live),
        ]
        .into_iter()
        .max()
        .unwrap_or(0);

        println!(
            "memory cb10_circuit_10k: budget=CB10 sheet=10k parts={parts} wires={wires} \
             nets={} pins={} circuit_bytes={circuit_bytes} journal_bytes={journal_bytes} \
             outline_cache_bytes={outline_bytes} total_resident_bytes={total_resident_bytes} \
             total_resident_mib={:.3} build_peak_extra_bytes={build_peak_extra} \
             limit_bytes={CB10_RESIDENT_LIMIT_BYTES}",
            circuit.net_count(),
            circuit.pin_count(),
            total_resident_bytes as f64 / (1024.0 * 1024.0),
        );

        // Printed cleanly without panicking (matching `benches/agent.rs` `AB2` probe) so CI and
        // `C1.8` gate campaigns can record `total_resident_bytes` against `40 MiB` (`CB10`).
        black_box((&circuit, &journal, &outline_cache));
        c.bench_function("cb10_memory_probe_sanity", |b| {
            b.iter(|| black_box(circuit.net_count()));
        });
    }
}

#[cfg(not(feature = "circuit-mem-probe"))]
mod timing {
    use std::hint::black_box;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use criterion::Criterion;
    use hdrhistogram::Histogram;
    use omnia_bench::generate::{StressSheet, generate};
    use omnia_bench::stats::Summary;
    use omnia_circuit::{
        Circuit, CircuitKey, EntityKinds, Format, JOURNAL_MAX_REVISIONS, Journal, NetRow,
        OutlineCache, Recognition, RematchOutcome, RenderBudget, RenderScratch, SinceRequest,
        ViewContext, ViewRequest, ViewSpec,
    };
    use omnia_doc::prefs::FollowPolicy;
    use omnia_doc::{
        Command, Doc, GRID_NM, ItemId, Label, Orient, PIN_LATTICE_NM, PartId, Pt, TextField, WireId,
    };
    use omnia_parts::Catalog;
    use omnia_symbols::SymbolLibrary;

    const SEED: u64 = 42;
    const TARGET_POOL_LEN: usize = 128;

    #[inline]
    fn splitmix64(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn is_live_bench() -> bool {
        std::env::args().any(|a| a == "--bench") && !std::env::args().any(|a| a == "--test")
    }

    fn obs_count(default_bench: usize) -> usize {
        if !is_live_bench() {
            return 1;
        }
        std::env::var("OMNIA_CIRCUIT_OBS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(default_bench)
    }

    fn record_ns(hist: &mut Histogram<u64>, elapsed: Duration) {
        let ns = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX).max(1);
        let _ = hist.record(ns);
    }

    fn print_summary(label: &str, budget: &str, hist: &Histogram<u64>) {
        if let Some(s) = Summary::from_nanos(hist) {
            println!(
                "observations {label}: budget={budget} n={} mean_ms={:.6} p50_ms={:.6} \
                 p95_ms={:.6} p99_ms={:.6} max_ms={:.6}",
                s.count, s.mean, s.p50, s.p95, s.p99, s.max
            );
        }
    }

    struct SeededTargets {
        largest_net_row: NetRow,
        largest_net_handle: String,
        densest_part_handle: String,
        pin_targets: Vec<(PartId, u32, NetRow)>,
        net_keys: Vec<(CircuitKey, String, String)>,
        part_handles: Vec<String>,
        focus_handles: Vec<String>,
        net_handles: Vec<String>,
    }

    fn build_targets(circuit: &Circuit) -> SeededTargets {
        let mut net_rows: Vec<NetRow> = circuit.net_rows().collect();
        assert!(!net_rows.is_empty(), "10k sheet must have live nets");
        let part_rows: Vec<_> = circuit.part_rows().collect();
        assert!(!part_rows.is_empty(), "10k sheet must have live parts");

        // Identify largest net (most pins; tie-break lowest NetRow index).
        let largest_net_row = *net_rows
            .iter()
            .max_by_key(|&&r| (circuit.net_pins(r).len(), std::cmp::Reverse(r.index())))
            .expect("non-empty net_rows");
        let largest_net_handle = circuit.net_key(largest_net_row).to_string();

        // Identify densest neighbourhood part (max aggregate connected-net pin degree).
        let densest_part_row = *part_rows
            .iter()
            .max_by_key(|&&pr| {
                let agg_pins: usize = circuit
                    .part_pin_rows(pr)
                    .map(|pin_row| circuit.net_pins(circuit.pin_net_row(pin_row)).len())
                    .sum();
                (agg_pins, std::cmp::Reverse(circuit.part_id(pr).0))
            })
            .expect("non-empty part_rows");
        let densest_part_handle = format!("part:{}", circuit.part_id(densest_part_row).0);

        let mut rng = 0xC17_10E42u64;
        let mut pin_targets = Vec::with_capacity(TARGET_POOL_LEN);
        let mut net_keys = Vec::with_capacity(TARGET_POOL_LEN);
        let mut part_handles = Vec::with_capacity(TARGET_POOL_LEN);
        let mut focus_handles = Vec::with_capacity(TARGET_POOL_LEN);
        let mut net_handles = Vec::with_capacity(TARGET_POOL_LEN);

        // Index 0 explicitly tests the largest net and densest neighbourhood.
        if let Some(&(p, pi)) = circuit.net_pins(largest_net_row).first() {
            pin_targets.push((p, pi, largest_net_row));
        } else {
            let p_id = circuit.part_id(densest_part_row);
            let nr = circuit.net_of_pin(p_id, 0).expect("pin 0").row();
            pin_targets.push((p_id, 0, nr));
        }
        net_keys.push((
            circuit.net_key(largest_net_row).clone(),
            circuit.net_display_name(largest_net_row).to_owned(),
            largest_net_handle.clone(),
        ));
        part_handles.push(densest_part_handle.clone());
        focus_handles.push(densest_part_handle.clone());
        net_handles.push(largest_net_handle.clone());

        // Populate remaining varied seeded targets across the whole 10k sheet.
        net_rows.sort_unstable_by_key(|r| r.index());
        while focus_handles.len() < TARGET_POOL_LEN {
            let pr = part_rows[(splitmix64(&mut rng) as usize) % part_rows.len()];
            let p_id = circuit.part_id(pr);
            let p_handle = format!("part:{}", p_id.0);
            part_handles.push(p_handle.clone());
            focus_handles.push(p_handle);

            let pin_rows: Vec<_> = circuit.part_pin_rows(pr).collect();
            if !pin_rows.is_empty() {
                let pin_row = pin_rows[(splitmix64(&mut rng) as usize) % pin_rows.len()];
                pin_targets.push((
                    p_id,
                    circuit.pin_index(pin_row),
                    circuit.pin_net_row(pin_row),
                ));
            } else {
                pin_targets.push(pin_targets[0]);
            }

            let nr = net_rows[(splitmix64(&mut rng) as usize) % net_rows.len()];
            let key = circuit.net_key(nr).clone();
            let canon = key.to_string();
            let disp = circuit.net_display_name(nr).to_owned();
            net_handles.push(canon.clone());
            net_keys.push((key, disp, canon));
        }

        SeededTargets {
            largest_net_row,
            largest_net_handle,
            densest_part_handle,
            pin_targets,
            net_keys,
            part_handles,
            focus_handles,
            net_handles,
        }
    }

    fn bench_cb1_case(c: &mut Criterion, name: &str, items: &[ItemId], delta: Pt) {
        let symbols = SymbolLibrary::builtin();
        let follow = FollowPolicy::new(false, 10, false).expect("valid policy");
        let n_obs = obs_count(100);

        let mut doc = generate(StressSheet::Parts10k, SEED);
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let mut outline_cache = OutlineCache::build(&circuit, &doc, &symbols);

        // One warm-up apply+undo cycle (CINV6) so scratch/ring/cache capacities settle.
        let warm_a = doc
            .apply(Command::Move {
                follow,
                items: items.to_vec(),
                delta,
            })
            .expect("warm apply");
        circuit.update(&doc, &symbols, &warm_a);
        journal.record(&circuit, &doc, &warm_a);
        outline_cache.update(&circuit, &doc, &symbols, &warm_a);
        let warm_u = doc.undo().expect("warm undo");
        circuit.update(&doc, &symbols, &warm_u);
        journal.record(&circuit, &doc, &warm_u);
        outline_cache.update(&circuit, &doc, &symbols, &warm_u);

        let mut apply_hist = Histogram::<u64>::new(3).expect("histogram");
        let mut undo_hist = Histogram::<u64>::new(3).expect("histogram");
        for _ in 0..n_obs {
            let ca = doc
                .apply(Command::Move {
                    follow,
                    items: items.to_vec(),
                    delta,
                })
                .expect("bench apply");
            let t0 = Instant::now();
            circuit.update(&doc, &symbols, &ca);
            journal.record(&circuit, &doc, &ca);
            outline_cache.update(&circuit, &doc, &symbols, &ca);
            record_ns(&mut apply_hist, t0.elapsed());
            black_box(circuit.revision());

            let cu = doc.undo().expect("bench undo");
            let t1 = Instant::now();
            circuit.update(&doc, &symbols, &cu);
            journal.record(&circuit, &doc, &cu);
            outline_cache.update(&circuit, &doc, &symbols, &cu);
            record_ns(&mut undo_hist, t1.elapsed());
            black_box(circuit.revision());
        }
        if is_live_bench() {
            print_summary(&format!("cb1_{name}_apply"), "CB1", &apply_hist);
            print_summary(&format!("cb1_{name}_undo"), "CB1", &undo_hist);
        }

        c.bench_function(&format!("cb1_{name}_apply"), |b| {
            b.iter_custom(|iters| {
                let mut total = Duration::ZERO;
                for _ in 0..iters {
                    let ca = doc
                        .apply(Command::Move {
                            follow,
                            items: items.to_vec(),
                            delta,
                        })
                        .expect("apply");
                    let t0 = Instant::now();
                    circuit.update(&doc, &symbols, &ca);
                    journal.record(&circuit, &doc, &ca);
                    outline_cache.update(&circuit, &doc, &symbols, &ca);
                    total += t0.elapsed();
                    black_box(circuit.revision());

                    let cu = doc.undo().expect("undo");
                    circuit.update(&doc, &symbols, &cu);
                    journal.record(&circuit, &doc, &cu);
                    outline_cache.update(&circuit, &doc, &symbols, &cu);
                }
                total
            });
        });

        c.bench_function(&format!("cb1_{name}_undo"), |b| {
            b.iter_custom(|iters| {
                let mut total = Duration::ZERO;
                for _ in 0..iters {
                    let ca = doc
                        .apply(Command::Move {
                            follow,
                            items: items.to_vec(),
                            delta,
                        })
                        .expect("apply");
                    circuit.update(&doc, &symbols, &ca);
                    journal.record(&circuit, &doc, &ca);
                    outline_cache.update(&circuit, &doc, &symbols, &ca);

                    let cu = doc.undo().expect("undo");
                    let t0 = Instant::now();
                    circuit.update(&doc, &symbols, &cu);
                    journal.record(&circuit, &doc, &cu);
                    outline_cache.update(&circuit, &doc, &symbols, &cu);
                    total += t0.elapsed();
                    black_box(circuit.revision());
                }
                total
            });
        });
    }

    pub fn bench_cb1_update(c: &mut Criterion) {
        let delta = Pt {
            x: GRID_NM,
            y: GRID_NM,
        };
        let parts_100: Vec<ItemId> = (0..100).map(|i| ItemId::Part(PartId(i))).collect();
        let wires_100: Vec<ItemId> = (0..100).map(|i| ItemId::Wire(WireId(i))).collect();
        let mixed_100: Vec<ItemId> = (0..50)
            .map(|i| ItemId::Part(PartId(i)))
            .chain((0..50).map(|i| ItemId::Wire(WireId(i))))
            .collect();

        bench_cb1_case(c, "move_100_parts_10k", &parts_100, delta);
        bench_cb1_case(c, "move_100_wires_10k", &wires_100, delta);
        bench_cb1_case(c, "move_100_mixed_10k", &mixed_100, delta);
    }

    pub fn bench_cb2_build(c: &mut Criterion) {
        let doc = generate(StressSheet::Parts10k, SEED);
        let symbols = SymbolLibrary::builtin();
        let n_obs = obs_count(20);

        let mut build_hist = Histogram::<u64>::new(3).expect("histogram");
        let mut full_open_hist = Histogram::<u64>::new(3).expect("histogram");
        for _ in 0..n_obs {
            let t0 = Instant::now();
            let circuit = Circuit::build(&doc, &symbols);
            record_ns(&mut build_hist, t0.elapsed());
            black_box(&circuit);

            let t1 = Instant::now();
            let circuit2 = Circuit::build(&doc, &symbols);
            let journal = Journal::open(&circuit2, &doc);
            let outline = OutlineCache::build(&circuit2, &doc, &symbols);
            record_ns(&mut full_open_hist, t1.elapsed());
            black_box((&circuit2, &journal, &outline));
        }
        if is_live_bench() {
            print_summary("cb2_circuit_build_10k", "CB2", &build_hist);
            print_summary(
                "cb2_circuit_journal_outline_open_10k",
                "CB2",
                &full_open_hist,
            );
        }

        c.bench_function("cb2_circuit_build_10k", |b| {
            b.iter(|| black_box(Circuit::build(&doc, &symbols)));
        });
        c.bench_function("cb2_circuit_journal_outline_open_10k", |b| {
            b.iter(|| {
                let circuit = Circuit::build(&doc, &symbols);
                let journal = Journal::open(&circuit, &doc);
                let outline = OutlineCache::build(&circuit, &doc, &symbols);
                black_box((circuit, journal, outline))
            });
        });
    }

    fn time_query_loop(label: &str, budget: &str, n_obs: usize, mut f: impl FnMut(usize)) {
        // Warm pass (CINV6).
        for idx in 0..TARGET_POOL_LEN {
            f(idx);
        }
        let mut hist = Histogram::<u64>::new(3).expect("histogram");
        for iter in 0..n_obs {
            let idx = iter % TARGET_POOL_LEN;
            let t0 = Instant::now();
            f(idx);
            record_ns(&mut hist, t0.elapsed());
        }
        if is_live_bench() {
            print_summary(label, budget, &hist);
        }
    }

    pub fn bench_cb3_point_queries(c: &mut Criterion) {
        let doc = generate(StressSheet::Parts10k, SEED);
        let symbols = SymbolLibrary::builtin();
        let circuit = Circuit::build(&doc, &symbols);
        let targets = build_targets(&circuit);
        let n_obs = obs_count(1_000);

        time_query_loop("cb3_net_of_pin_10k", "CB3", n_obs, |i| {
            let (p, pi, _) = targets.pin_targets[i];
            black_box(circuit.net_of_pin(p, pi));
        });
        time_query_loop("cb3_net_by_key_10k", "CB3", n_obs, |i| {
            let (ref key, _, _) = targets.net_keys[i];
            black_box(circuit.net_by_key(key));
        });
        time_query_loop("cb3_nets_by_name_10k", "CB3", n_obs, |i| {
            let (_, ref name, _) = targets.net_keys[i];
            black_box(circuit.nets_by_name(name));
        });
        time_query_loop("cb3_resolve_handle_10k", "CB3", n_obs, |i| {
            let h = if i & 1 == 0 {
                &targets.net_keys[i].2
            } else {
                &targets.part_handles[i]
            };
            black_box(circuit.resolve(h, EntityKinds::ALL));
        });
        time_query_loop("cb3_is_pin_on_net_10k", "CB3", n_obs, |i| {
            let (p, pi, expected) = targets.pin_targets[i];
            let matched = circuit
                .net_of_pin(p, pi)
                .is_some_and(|n| n.row() == expected);
            black_box(matched);
        });

        let mut cursor = 0usize;
        c.bench_function("cb3_net_of_pin_10k", |b| {
            b.iter(|| {
                let (p, pi, _) = targets.pin_targets[cursor % targets.pin_targets.len()];
                cursor = cursor.wrapping_add(1);
                black_box(circuit.net_of_pin(p, pi))
            });
        });
        c.bench_function("cb3_net_by_key_10k", |b| {
            b.iter(|| {
                let (ref key, _, _) = targets.net_keys[cursor % targets.net_keys.len()];
                cursor = cursor.wrapping_add(1);
                black_box(circuit.net_by_key(key))
            });
        });
        c.bench_function("cb3_resolve_handle_10k", |b| {
            b.iter(|| {
                let idx = cursor % targets.net_keys.len();
                cursor = cursor.wrapping_add(1);
                let h = if idx & 1 == 0 {
                    &targets.net_keys[idx].2
                } else {
                    &targets.part_handles[idx]
                };
                black_box(circuit.resolve(h, EntityKinds::ALL))
            });
        });
        c.bench_function("cb3_is_pin_on_net_10k", |b| {
            b.iter(|| {
                let (p, pi, expected) = targets.pin_targets[cursor % targets.pin_targets.len()];
                cursor = cursor.wrapping_add(1);
                black_box(
                    circuit
                        .net_of_pin(p, pi)
                        .is_some_and(|n| n.row() == expected),
                )
            });
        });
        black_box((targets.largest_net_row, &targets.densest_part_handle));
    }

    pub fn bench_cb4_cb5_cb6_views(c: &mut Criterion) {
        let symbols = SymbolLibrary::builtin();
        let mut doc = generate(StressSheet::Parts10k, SEED);
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let mut outline_cache = OutlineCache::build(&circuit, &doc, &symbols);

        // Populate the full journal ring (`JOURNAL_MAX_REVISIONS = 1_024`) with varied single-part
        // edits so `CB4` `since` consolidates across the entire bounded journal (`base_revision()`).
        let part_ids: Vec<PartId> = circuit.part_rows().map(|r| circuit.part_id(r)).collect();
        let val_a: Arc<str> = Arc::from("10k");
        let val_b: Arc<str> = Arc::from("22k");
        for step in 0..JOURNAL_MAX_REVISIONS {
            let pid = part_ids[(step * 7) % 256.min(part_ids.len())];
            let next_val = if doc
                .part(pid)
                .is_some_and(|p| p.value.as_ref() == val_a.as_ref())
            {
                Arc::clone(&val_b)
            } else {
                Arc::clone(&val_a)
            };
            let ch = doc
                .apply(Command::SetText {
                    item: ItemId::Part(pid),
                    field: TextField::Value,
                    text: next_val,
                })
                .expect("populate full journal revision");
            circuit.update(&doc, &symbols, &ch);
            journal.record(&circuit, &doc, &ch);
            outline_cache.update(&circuit, &doc, &symbols, &ch);
        }
        assert_eq!(journal.retained_revisions(), JOURNAL_MAX_REVISIONS);
        let since_base = journal.base_revision();
        let targets = build_targets(&circuit);

        let mut scratch = RenderScratch::new();
        let mut out = Vec::with_capacity(512 * 1024);
        let n_views = obs_count(200);
        let n_outline_unb = obs_count(20);

        for fmt in [Format::Lines, Format::Json] {
            let fmt_tag = match fmt {
                Format::Lines => "lines",
                Format::Json => "json",
            };

            let req_outline_page = ViewRequest {
                views: vec![ViewSpec::Outline { limit: Some(500) }],
                budget: RenderBudget::default(),
                format: fmt,
            };
            let focus_reqs: Vec<ViewRequest> = targets
                .focus_handles
                .iter()
                .map(|at| ViewRequest {
                    views: vec![ViewSpec::Focus {
                        at: at.clone(),
                        depth: Some(2),
                    }],
                    budget: RenderBudget::default(),
                    format: fmt,
                })
                .collect();
            let net_reqs: Vec<ViewRequest> = targets
                .net_handles
                .iter()
                .map(|name| ViewRequest {
                    views: vec![ViewSpec::Net { name: name.clone() }],
                    budget: RenderBudget::default(),
                    format: fmt,
                })
                .collect();
            let context_reqs: Vec<ViewRequest> = targets
                .focus_handles
                .iter()
                .zip(targets.net_handles.iter())
                .map(|(at, name)| ViewRequest {
                    views: vec![
                        ViewSpec::Outline { limit: Some(120) },
                        ViewSpec::Focus {
                            at: at.clone(),
                            depth: Some(2),
                        },
                        ViewSpec::Net { name: name.clone() },
                        ViewSpec::Findings {
                            tier: None,
                            handle: None,
                        },
                    ],
                    budget: RenderBudget::default(),
                    format: fmt,
                })
                .collect();

            time_query_loop(
                &format!("cb4_outline_page_{fmt_tag}_10k"),
                "CB4",
                n_views,
                |_| {
                    out.clear();
                    let mut ctx = ViewContext::new(&circuit, &doc, &symbols)
                        .with_journal(&journal)
                        .with_outline_cache(&mut outline_cache)
                        .with_scratch(&mut scratch);
                    let res = Circuit::render_with_context(&mut ctx, &req_outline_page, &mut out)
                        .expect("outline page");
                    black_box(res.bytes);
                },
            );

            time_query_loop(
                &format!("cb4_focus_depth2_{fmt_tag}_10k"),
                "CB4",
                n_views,
                |i| {
                    out.clear();
                    let mut ctx = ViewContext::new(&circuit, &doc, &symbols)
                        .with_journal(&journal)
                        .with_outline_cache(&mut outline_cache)
                        .with_scratch(&mut scratch);
                    let res = Circuit::render_with_context(&mut ctx, &focus_reqs[i], &mut out)
                        .expect("focus");
                    black_box(res.bytes);
                },
            );

            time_query_loop(
                &format!("cb4_net_page_{fmt_tag}_10k"),
                "CB4",
                n_views,
                |i| {
                    out.clear();
                    let mut ctx = ViewContext::new(&circuit, &doc, &symbols)
                        .with_journal(&journal)
                        .with_outline_cache(&mut outline_cache)
                        .with_scratch(&mut scratch);
                    let res = Circuit::render_with_context(&mut ctx, &net_reqs[i], &mut out)
                        .expect("net");
                    black_box(res.bytes);
                },
            );

            time_query_loop(&format!("cb4_since_{fmt_tag}_10k"), "CB4", n_views, |_| {
                out.clear();
                let res = circuit
                    .render_since_with(
                        &journal,
                        SinceRequest {
                            revision: since_base,
                            budget: RenderBudget::default(),
                            format: fmt,
                            cursor: None,
                        },
                        &mut scratch,
                        &mut out,
                    )
                    .expect("since");
                black_box(res.bytes);
            });

            let req_findings = ViewRequest {
                views: vec![ViewSpec::Findings {
                    tier: None,
                    handle: None,
                }],
                budget: RenderBudget::default(),
                format: fmt,
            };
            time_query_loop(
                &format!("cb4_findings_page_{fmt_tag}_10k"),
                "CB4",
                n_views,
                |_| {
                    out.clear();
                    let mut ctx = ViewContext::new(&circuit, &doc, &symbols)
                        .with_journal(&journal)
                        .with_outline_cache(&mut outline_cache)
                        .with_scratch(&mut scratch);
                    let res = Circuit::render_with_context(&mut ctx, &req_findings, &mut out)
                        .expect("findings");
                    black_box(res.bytes);
                },
            );

            // CB5: 4-view context request at default 12 KB budget (includes densest focus & largest net).
            time_query_loop(
                &format!("cb5_context_4views_{fmt_tag}_10k"),
                "CB5",
                n_views,
                |i| {
                    out.clear();
                    let mut ctx = ViewContext::new(&circuit, &doc, &symbols)
                        .with_journal(&journal)
                        .with_outline_cache(&mut outline_cache)
                        .with_scratch(&mut scratch);
                    let res = Circuit::render_with_context(&mut ctx, &context_reqs[i], &mut out)
                        .expect("context 4-view");
                    black_box(res.bytes);
                },
            );

            // CB6: Whole-sheet unlimited outline of 10k.
            let req_outline_unb = ViewRequest {
                views: vec![ViewSpec::Outline { limit: None }],
                budget: RenderBudget::Unlimited,
                format: fmt,
            };
            time_query_loop(
                &format!("cb6_outline_unlimited_{fmt_tag}_10k"),
                "CB6",
                n_outline_unb,
                |_| {
                    out.clear();
                    let mut ctx = ViewContext::new(&circuit, &doc, &symbols)
                        .with_journal(&journal)
                        .with_outline_cache(&mut outline_cache)
                        .with_scratch(&mut scratch);
                    let res = Circuit::render_with_context(&mut ctx, &req_outline_unb, &mut out)
                        .expect("outline unlimited");
                    black_box(res.bytes);
                },
            );
        }

        // Register Criterion groups for key CB4 / CB5 / CB6 views (Lines).
        let req_cb4_focus_0 = ViewRequest {
            views: vec![ViewSpec::Focus {
                at: targets.densest_part_handle.clone(),
                depth: Some(2),
            }],
            budget: RenderBudget::default(),
            format: Format::Lines,
        };
        c.bench_function("cb4_focus_densest_depth2_lines_10k", |b| {
            b.iter(|| {
                out.clear();
                let mut ctx = ViewContext::new(&circuit, &doc, &symbols)
                    .with_journal(&journal)
                    .with_outline_cache(&mut outline_cache)
                    .with_scratch(&mut scratch);
                black_box(Circuit::render_with_context(
                    &mut ctx,
                    &req_cb4_focus_0,
                    &mut out,
                ))
            });
        });

        let req_cb4_net_0 = ViewRequest {
            views: vec![ViewSpec::Net {
                name: targets.largest_net_handle.clone(),
            }],
            budget: RenderBudget::default(),
            format: Format::Lines,
        };
        c.bench_function("cb4_largest_net_lines_10k", |b| {
            b.iter(|| {
                out.clear();
                let mut ctx = ViewContext::new(&circuit, &doc, &symbols)
                    .with_journal(&journal)
                    .with_outline_cache(&mut outline_cache)
                    .with_scratch(&mut scratch);
                black_box(Circuit::render_with_context(
                    &mut ctx,
                    &req_cb4_net_0,
                    &mut out,
                ))
            });
        });

        let req_cb5_0 = ViewRequest {
            views: vec![
                ViewSpec::Outline { limit: Some(120) },
                ViewSpec::Focus {
                    at: targets.densest_part_handle.clone(),
                    depth: Some(2),
                },
                ViewSpec::Net {
                    name: targets.largest_net_handle.clone(),
                },
                ViewSpec::Findings {
                    tier: None,
                    handle: None,
                },
            ],
            budget: RenderBudget::default(),
            format: Format::Lines,
        };
        c.bench_function("cb5_context_4views_lines_10k", |b| {
            b.iter(|| {
                out.clear();
                let mut ctx = ViewContext::new(&circuit, &doc, &symbols)
                    .with_journal(&journal)
                    .with_outline_cache(&mut outline_cache)
                    .with_scratch(&mut scratch);
                black_box(Circuit::render_with_context(&mut ctx, &req_cb5_0, &mut out))
            });
        });

        let req_cb6_lines = ViewRequest {
            views: vec![ViewSpec::Outline { limit: None }],
            budget: RenderBudget::Unlimited,
            format: Format::Lines,
        };
        c.bench_function("cb6_outline_unlimited_lines_10k", |b| {
            b.iter(|| {
                out.clear();
                let mut ctx = ViewContext::new(&circuit, &doc, &symbols)
                    .with_journal(&journal)
                    .with_outline_cache(&mut outline_cache)
                    .with_scratch(&mut scratch);
                black_box(Circuit::render_with_context(
                    &mut ctx,
                    &req_cb6_lines,
                    &mut out,
                ))
            });
        });
    }

    /// A connected 10,000-part sheet for `CB7`: a ladder of resistors with a capacitor every
    /// third element, wired only by net labels, with the `0` reference every 500th net. The long
    /// series runs leave floating segments, so tier 2 has real findings to build and sort.
    fn ladder_10k() -> Doc {
        let symbols = SymbolLibrary::builtin();
        let catalog = Catalog::builtin();
        let resistor = symbols.by_name("Resistor-IEEE-Standard").expect("resistor");
        let capacitor = symbols
            .by_name("Capacitor-IEEE-NonPolarized")
            .expect("capacitor");
        let pitch = 15 * PIN_LATTICE_NM;
        let mut doc = Doc::new();
        let mut parts = Vec::with_capacity(10_000);
        for i in 0..10_000usize {
            let symbol = if i % 3 == 2 { capacitor } else { resistor };
            let at = Pt {
                x: ((i % 100) as i32 - 50) * pitch,
                y: ((i / 100) as i32 - 50) * pitch,
            };
            let command = catalog
                .place_symbol(
                    symbol,
                    at,
                    Orient::IDENTITY,
                    Arc::from(format!("U{}", i + 1)),
                    None,
                )
                .expect("built-in symbol places");
            let change = doc.apply(command).expect("place");
            let [ItemId::Part(id)] = change.added[..] else {
                panic!("one part placed");
            };
            parts.push(id);
        }
        for (i, &id) in parts.iter().enumerate() {
            let pins = doc.pins(id).expect("pins").to_vec();
            for (pin, net) in [(0usize, i), (1, i + 1)] {
                let text = if net % 500 == 0 {
                    "0".to_owned()
                } else {
                    format!("N{net}")
                };
                doc.apply(Command::AddLabel(Label {
                    at: pins[pin],
                    text: Arc::from(text),
                }))
                .expect("label");
            }
        }
        doc
    }

    /// `CB7`: tier 2 findings, full recompute and cached repeat. The circuit is cloned outside the
    /// timer, so each observation is the first request at its revision.
    pub fn bench_cb7_tier2(c: &mut Criterion) {
        let symbols = SymbolLibrary::builtin();
        let n_obs = obs_count(100);
        for (doc, tag) in [
            (generate(StressSheet::Modelled10k, SEED), "modelled_10k"),
            (generate(StressSheet::Parts10k, SEED), "parts_10k"),
            (ladder_10k(), "ladder_10k"),
        ] {
            let circuit = Circuit::build(&doc, &symbols);
            let mut full_hist = Histogram::<u64>::new(3).expect("histogram");
            let mut found = 0usize;
            for _ in 0..n_obs {
                let mut fresh = circuit.clone();
                let t0 = Instant::now();
                let findings = fresh.tier2_findings(&doc, &symbols).expect("fresh circuit");
                record_ns(&mut full_hist, t0.elapsed());
                found = findings.len();
                black_box(findings.len());
            }
            let mut cached = circuit.clone();
            let _ = cached
                .tier2_findings(&doc, &symbols)
                .expect("fresh circuit");
            let mut cached_hist = Histogram::<u64>::new(3).expect("histogram");
            for _ in 0..n_obs {
                let t0 = Instant::now();
                let n = cached
                    .tier2_findings(&doc, &symbols)
                    .expect("fresh circuit")
                    .len();
                record_ns(&mut cached_hist, t0.elapsed());
                black_box(n);
            }
            if is_live_bench() {
                println!("observations cb7_tier2_{tag}: findings={found}");
                print_summary(
                    &format!("cb7_tier2_full_recompute_{tag}"),
                    "CB7",
                    &full_hist,
                );
                print_summary(&format!("cb7_tier2_cached_{tag}"), "CB7", &cached_hist);
            }
            c.bench_function(&format!("cb7_tier2_cached_{tag}"), |b| {
                b.iter(|| {
                    black_box(
                        cached
                            .tier2_findings(&doc, &symbols)
                            .expect("fresh circuit")
                            .len(),
                    )
                });
            });
            c.bench_function(&format!("cb7_tier2_full_recompute_{tag}"), |b| {
                b.iter_batched(
                    || circuit.clone(),
                    |mut fresh| {
                        black_box(
                            fresh
                                .tier2_findings(&doc, &symbols)
                                .expect("fresh circuit")
                                .len(),
                        )
                    },
                    criterion::BatchSize::LargeInput,
                );
            });
        }
    }

    pub fn bench_xd9_bindings(c: &mut Criterion) {
        let symbols = SymbolLibrary::builtin();
        let follow = FollowPolicy::new(false, 10, false).expect("valid policy");
        let n_obs = obs_count(100);

        // Cold Circuit::bindings(&doc) full-sheet scan after build.
        let mut doc = generate(StressSheet::Parts10k, SEED);
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut cold_hist = Histogram::<u64>::new(3).expect("histogram");
        for _ in 0..n_obs {
            let t0 = Instant::now();
            let b = circuit.bindings(&doc).expect("fresh bindings");
            let mut pin_sum = 0usize;
            for net in b.nets() {
                pin_sum += net.pins.len() + net.labels.len() + net.ground.len();
            }
            record_ns(&mut cold_hist, t0.elapsed());
            black_box(pin_sum);
        }
        if is_live_bench() {
            print_summary("xd9_bindings_cold_10k", "XD9", &cold_hist);
        }

        // Incremental Circuit::bindings(&doc) full-sheet scan after an incremental edit.
        let items: Vec<ItemId> = (0..100).map(|i| ItemId::Part(PartId(i))).collect();
        let delta = Pt {
            x: GRID_NM,
            y: GRID_NM,
        };
        let mut inc_hist = Histogram::<u64>::new(3).expect("histogram");
        for _ in 0..n_obs {
            let ca = doc
                .apply(Command::Move {
                    follow,
                    items: items.clone(),
                    delta,
                })
                .expect("apply");
            circuit.update(&doc, &symbols, &ca);
            let t0 = Instant::now();
            let b = circuit.bindings(&doc).expect("fresh incremental bindings");
            let mut pin_sum = 0usize;
            for net in b.nets() {
                pin_sum += net.pins.len() + net.labels.len() + net.ground.len();
            }
            record_ns(&mut inc_hist, t0.elapsed());
            black_box(pin_sum);

            let cu = doc.undo().expect("undo");
            circuit.update(&doc, &symbols, &cu);
        }
        if is_live_bench() {
            print_summary("xd9_bindings_incremental_10k", "XD9", &inc_hist);
        }

        c.bench_function("xd9_bindings_cold_10k", |b| {
            b.iter(|| {
                let bindings = circuit.bindings(&doc).expect("fresh bindings");
                let mut acc = 0usize;
                for net in bindings.nets() {
                    acc += net.pins.len();
                }
                black_box(acc)
            });
        });
    }

    /// `CB8` recognition sheet: 1,250 cells of eight catalog parts (10,000 parts), every net
    /// joined by labels at the pins. Per cell: divider `R1` `VCC`–`T`, `R2` `T`–`0`; op-amp `U1`
    /// `in+` `T`, `in-` `N`, `out` `O`, supplies `VCC`/`0`; `R3` `O`–`N`, `R4` `N`–`0`
    /// (non-inverting); `R5` `O`–`F`, `C1` `F`–`0` (RC low-pass); `C2` `VCC`–`0` (decoupling).
    fn recognition_sheet_10k() -> (omnia_doc::Doc, Vec<PartId>) {
        const CELLS: usize = 1_250;
        let catalog = Catalog::builtin();
        let mut doc = omnia_doc::Doc::new();
        let mut ids = Vec::with_capacity(CELLS * 8);
        let columns = 100usize;
        let rows = (CELLS * 8).div_ceil(columns);
        let pitch = 15 * PIN_LATTICE_NM;
        let place = |doc: &mut omnia_doc::Doc,
                     ids: &mut Vec<PartId>,
                     source: &str,
                     des: String,
                     value: Option<&str>,
                     nets: &[&str]| {
            let k = ids.len();
            let at = Pt {
                x: (k % columns) as i32 * pitch
                    - (columns as i32 - 1) * pitch / 2 / PIN_LATTICE_NM * PIN_LATTICE_NM,
                y: (k / columns) as i32 * pitch
                    - (rows as i32 - 1) * pitch / 2 / PIN_LATTICE_NM * PIN_LATTICE_NM,
            };
            let cmd = catalog
                .place_command_with_value(source, at, Orient::IDENTITY, Arc::from(des), value)
                .expect("catalog placement");
            let change = doc.apply(cmd).expect("place");
            let [ItemId::Part(id)] = change.added[..] else {
                panic!("expected one part");
            };
            let pins = doc.pins(id).expect("live part").to_vec();
            for (pin, net) in pins.iter().zip(nets) {
                doc.apply(Command::AddLabel(Label {
                    at: *pin,
                    text: Arc::from(*net),
                }))
                .expect("label");
            }
            ids.push(id);
        };
        for c in 0..CELLS {
            let (t, n, o, f) = (
                format!("T{c}"),
                format!("N{c}"),
                format!("O{c}"),
                format!("F{c}"),
            );
            let r = "omnia:resistor";
            let cap = "omnia:capacitor";
            place(
                &mut doc,
                &mut ids,
                r,
                format!("R{c}a"),
                Some("10k"),
                &["VCC", &t],
            );
            place(
                &mut doc,
                &mut ids,
                r,
                format!("R{c}b"),
                Some("10k"),
                &[&t, "0"],
            );
            place(
                &mut doc,
                &mut ids,
                "omnia:opamp-generic",
                format!("U{c}"),
                None,
                &[&t, &n, &o, "VCC", "0"],
            );
            place(
                &mut doc,
                &mut ids,
                r,
                format!("R{c}c"),
                Some("90k"),
                &[&o, &n],
            );
            place(
                &mut doc,
                &mut ids,
                r,
                format!("R{c}d"),
                Some("10k"),
                &[&n, "0"],
            );
            place(
                &mut doc,
                &mut ids,
                r,
                format!("R{c}e"),
                Some("1k"),
                &[&o, &f],
            );
            place(
                &mut doc,
                &mut ids,
                cap,
                format!("C{c}a"),
                Some("100n"),
                &[&f, "0"],
            );
            place(
                &mut doc,
                &mut ids,
                cap,
                format!("C{c}b"),
                Some("100n"),
                &["VCC", "0"],
            );
        }
        (doc, ids)
    }

    /// `CB8` (`C4.1`): one single-part `Move` per observation over a seeded pool of parts on the
    /// recognition sheet, apply and undo. `Circuit::update` runs untimed first; only
    /// `Recognition::update` is timed. A full `Recognition::build` pass is recorded, not budgeted.
    pub fn bench_cb8_recognition(c: &mut Criterion) {
        let symbols = SymbolLibrary::builtin();
        let follow = FollowPolicy::new(false, 10, false).expect("valid policy");
        let delta = Pt {
            x: GRID_NM,
            y: GRID_NM,
        };
        let n_obs = obs_count(200);

        let (mut doc, part_ids) = recognition_sheet_10k();
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut rec = Recognition::build(&circuit, &doc, &symbols);
        let mut by_kind = std::collections::BTreeMap::<&str, usize>::new();
        for s in rec.structures() {
            *by_kind.entry(s.kind().as_str()).or_default() += 1;
        }
        assert_eq!(
            rec.structures().len(),
            1_250 * 4,
            "four structures per cell: {by_kind:?}"
        );

        let mut rng = SEED ^ 0xC4_1C_B8;
        let targets: Vec<PartId> = (0..TARGET_POOL_LEN)
            .map(|_| part_ids[(splitmix64(&mut rng) as usize) % part_ids.len()])
            .collect();
        if is_live_bench() {
            println!(
                "record cb8_recognition_rec10k: structures={} truncated={} parts={} nets={}",
                rec.structures().len(),
                rec.truncated().len(),
                circuit.part_count(),
                circuit.net_count(),
            );
        }

        // One single-part edit and its undo; returns the timed `Recognition::update` for each.
        let one = |idx: usize,
                   doc: &mut omnia_doc::Doc,
                   circuit: &mut Circuit,
                   rec: &mut Recognition|
         -> (Duration, Duration) {
            // Every observation must be a real local rematch: a refused move or a fallback to
            // a full pass would report the wrong thing under a CB8 name, so either stops the run.
            let ca = doc
                .apply(Command::Move {
                    follow,
                    items: vec![ItemId::Part(targets[idx % targets.len()])],
                    delta,
                })
                .expect("CB8 single-part move applies");
            circuit.update(doc, &symbols, &ca);
            let t0 = Instant::now();
            let outcome = rec.update(circuit, doc, &symbols, &ca);
            let apply = t0.elapsed();
            assert!(
                matches!(outcome, RematchOutcome::Local { .. }),
                "CB8 apply must rematch locally, got {outcome:?}"
            );
            let cu = doc.undo().expect("undo");
            circuit.update(doc, &symbols, &cu);
            let t1 = Instant::now();
            let outcome = rec.update(circuit, doc, &symbols, &cu);
            let undo = t1.elapsed();
            assert!(
                matches!(outcome, RematchOutcome::Local { .. }),
                "CB8 undo must rematch locally, got {outcome:?}"
            );
            black_box(rec.structures().len());
            (apply, undo)
        };

        // Warm pass (CINV6).
        for idx in 0..TARGET_POOL_LEN {
            one(idx, &mut doc, &mut circuit, &mut rec);
        }
        let mut apply_hist = Histogram::<u64>::new(3).expect("histogram");
        let mut undo_hist = Histogram::<u64>::new(3).expect("histogram");
        for iter in 0..n_obs {
            let (apply, undo) = one(iter, &mut doc, &mut circuit, &mut rec);
            record_ns(&mut apply_hist, apply);
            record_ns(&mut undo_hist, undo);
        }
        let mut full_hist = Histogram::<u64>::new(3).expect("histogram");
        for _ in 0..obs_count(20) {
            let t0 = Instant::now();
            let full = Recognition::build(&circuit, &doc, &symbols);
            record_ns(&mut full_hist, t0.elapsed());
            black_box(full.structures().len());
        }
        if is_live_bench() {
            print_summary("cb8_rematch_one_part_rec10k_apply", "CB8", &apply_hist);
            print_summary("cb8_rematch_one_part_rec10k_undo", "CB8", &undo_hist);
            print_summary("cb8_full_pass_rec10k", "CB8 (record)", &full_hist);
        }

        c.bench_function("cb8_rematch_one_part_rec10k", |b| {
            let mut idx = 0usize;
            b.iter_custom(|iters| {
                let mut total = Duration::ZERO;
                for _ in 0..iters {
                    let (apply, undo) = one(idx, &mut doc, &mut circuit, &mut rec);
                    total += apply + undo;
                    idx += 1;
                }
                total
            });
        });
        c.bench_function("cb8_full_pass_rec10k", |b| {
            b.iter(|| black_box(Recognition::build(&circuit, &doc, &symbols)));
        });
    }
}

fn bench(c: &mut Criterion) {
    #[cfg(feature = "circuit-mem-probe")]
    mem_probe::bench_cb10_memory(c);

    #[cfg(not(feature = "circuit-mem-probe"))]
    {
        // `OMNIA_CIRCUIT_CASES=cb8` (comma-separated groups) runs only those groups' setup and
        // measurement; unset or empty runs every group; an unknown name is an error (`C4.1`).
        const GROUPS: [&str; 9] = [
            "cb1", "cb2", "cb3", "cb4", "cb5", "cb6", "cb7", "xd9", "cb8",
        ];
        let selected: Vec<String> = std::env::var("OMNIA_CIRCUIT_CASES")
            .unwrap_or_default()
            .split(',')
            .map(|x| x.trim().to_ascii_lowercase())
            .filter(|x| !x.is_empty())
            .collect();
        for name in &selected {
            assert!(
                GROUPS.contains(&name.as_str()),
                "OMNIA_CIRCUIT_CASES: unknown group {name:?}; known groups: {GROUPS:?}"
            );
        }
        let run = |group: &str| {
            selected.is_empty()
                || selected
                    .iter()
                    .any(|x| x == group || (group == "cb4" && (x == "cb5" || x == "cb6")))
        };
        if run("cb1") {
            timing::bench_cb1_update(c);
        }
        if run("cb2") {
            timing::bench_cb2_build(c);
        }
        if run("cb3") {
            timing::bench_cb3_point_queries(c);
        }
        if run("cb4") {
            timing::bench_cb4_cb5_cb6_views(c);
        }
        if run("cb7") {
            timing::bench_cb7_tier2(c);
        }
        if run("xd9") {
            timing::bench_xd9_bindings(c);
        }
        if run("cb8") {
            timing::bench_cb8_recognition(c);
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
