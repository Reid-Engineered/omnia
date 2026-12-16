//! A1.10: Milestone A1 agent gate benchmarks (`AB1`, `AB2`) on the seeded `10k` stress sheet
//! (mcp-plan.md section 3; mcp-roadmap.md A1.10).
//!
//! - `inspect_summary_10k` (`AB1`): `inspect` with `include: ["summary"]` on `10k` (p99 < 5 ms).
//! - `preview_move_100_10k` (`AB2`): `preview` of a 100-part `Move` (`PartId(0)..PartId(100)`,
//!   delta `(GRID_NM, GRID_NM)`) on `10k`, fork included (p99 < 25 ms; peak extra heap memory
//!   recorded against `B9`).
//!
//! Every call exercises the full public wire boundary of `omnia-agent`: strict JSON decoding and
//! schema validation (`Request::from_slice`), `AgentService::handle`, and canonical JSON encoding
//! (`Response::to_json`). The `10k` sheet is loaded through the public `open` operation against a
//! temporary root directory.
//!
//! Two build modes keep latency uninstrumented while probing exact peak extra heap memory against
//! the identical frozen workload:
//! - **Default (latency mode):** no counting `#[global_allocator]` (uses the standard allocator).
//!   With `--bench` (and not `--test`), each selected case records `OBSERVATIONS` individual
//!   `Instant` samples (nearest-rank p50/p99) and then runs Criterion.
//!   - `OMNIA_AGENT_CASE`: select one frozen case (`inspect_summary_10k` or `preview_move_100_10k`).
//!   - `OMNIA_AGENT_CSV`: write per-observation latency CSV rows (requires `OMNIA_AGENT_CASE`).
//! - **`--features agent-mem-probe` (memory-probe mode):** installs a resettable peak-tracking
//!   `GlobalAlloc` (`AgentPeakAlloc`) and runs only the steady-state memory probe (no latency
//!   timing loop or Criterion), printing `memory <case>: ...` and optionally writing a 1-row CSV
//!   to `OMNIA_AGENT_MEM_CSV` (requires `OMNIA_AGENT_CASE`).

use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(feature = "agent-mem-probe")]
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
};

#[cfg(not(feature = "agent-mem-probe"))]
use std::{
    hint::black_box,
    time::{Duration, Instant},
};

use criterion::{Criterion, criterion_group, criterion_main};
use omnia_agent::{
    AgentService, Operation, Output, Request, Roots,
    schema::{DocId, EditArgs, EditOp, Include, InspectArgs, ItemRef, OpenArgs, Point, Summary},
};
use omnia_bench::generate::{StressSheet, generate};
use omnia_doc::{GRID_NM, ItemId, PartId, Pt};

#[cfg(feature = "agent-mem-probe")]
mod mem_probe {
    use super::*;

    /// Bench-local global allocator delegating to [`System`] while tracking live heap bytes, a
    /// resettable peak high-water mark, and allocation counts. Compiled only under
    /// `--features agent-mem-probe` so timed latency runs stay completely uninstrumented.
    pub struct AgentPeakAlloc;

    static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
    static PEAK_LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
    static TOTAL_ALLOCS: AtomicU64 = AtomicU64::new(0);

    #[inline]
    fn grow_live(by: usize) {
        let live = LIVE_BYTES.fetch_add(by, Relaxed) + by;
        PEAK_LIVE_BYTES.fetch_max(live, Relaxed);
    }

    // SAFETY: forwards every call to `System` with identical arguments; counters are lock-free atomics.
    unsafe impl GlobalAlloc for AgentPeakAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            // SAFETY: forwarded contract.
            let ptr = unsafe { System.alloc(layout) };
            if !ptr.is_null() {
                TOTAL_ALLOCS.fetch_add(1, Relaxed);
                grow_live(layout.size());
            }
            ptr
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            // SAFETY: forwarded contract.
            let ptr = unsafe { System.alloc_zeroed(layout) };
            if !ptr.is_null() {
                TOTAL_ALLOCS.fetch_add(1, Relaxed);
                grow_live(layout.size());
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
                TOTAL_ALLOCS.fetch_add(1, Relaxed);
                if new_size >= layout.size() {
                    grow_live(new_size - layout.size());
                } else {
                    LIVE_BYTES.fetch_sub(layout.size() - new_size, Relaxed);
                }
            }
            new_ptr
        }
    }

    #[global_allocator]
    static GLOBAL: AgentPeakAlloc = AgentPeakAlloc;

    pub fn reset_peak_to_live() -> (usize, u64) {
        let live = LIVE_BYTES.load(Relaxed);
        PEAK_LIVE_BYTES.store(live, Relaxed);
        (live, TOTAL_ALLOCS.load(Relaxed))
    }

    pub fn peak_snapshot() -> (usize, usize, u64) {
        (
            LIVE_BYTES.load(Relaxed),
            PEAK_LIVE_BYTES.load(Relaxed),
            TOTAL_ALLOCS.load(Relaxed),
        )
    }

    #[derive(Clone, Copy)]
    pub struct MemoryProbe {
        pub doc_live_heap_bytes: usize,
        pub peak_extra_heap_bytes: usize,
        /// Live heap bytes held by decoded `Request` + returned `Response` + serialized JSON
        /// string immediately after `Response::to_json()` (after the forked `Doc` has dropped
        /// inside `preview`).
        pub call_artifacts_live_heap_bytes: usize,
        pub call_allocs: u64,
        pub request_json_bytes: usize,
        pub response_json_bytes: usize,
    }

    pub fn write_mem_csv(path: &str, case_name: &str, probe: MemoryProbe) {
        let file =
            File::create(path).unwrap_or_else(|e| panic!("failed to create CSV {path}: {e}"));
        let mut w = BufWriter::new(file);
        writeln!(
            w,
            "case,doc_live_heap_bytes,peak_extra_heap_bytes,call_artifacts_live_heap_bytes,call_allocs,request_json_bytes,response_json_bytes"
        )
        .expect("write memory CSV header");
        writeln!(
            w,
            "{case_name},{},{},{},{},{},{}",
            probe.doc_live_heap_bytes,
            probe.peak_extra_heap_bytes,
            probe.call_artifacts_live_heap_bytes,
            probe.call_allocs,
            probe.request_json_bytes,
            probe.response_json_bytes
        )
        .expect("write memory CSV row");
        w.flush().expect("flush memory CSV");
    }
}

const SEED: u64 = 42;
#[cfg(not(feature = "agent-mem-probe"))]
const OBSERVATIONS: usize = 100;
const MOVE_PART_COUNT: u32 = 100;

#[derive(Clone, Copy)]
enum CaseKind {
    InspectSummary,
    PreviewMove100,
}

struct Case {
    name: &'static str,
    budget_id: &'static str,
    kind: CaseKind,
}

const CASES: [Case; 2] = [
    Case {
        name: "inspect_summary_10k",
        budget_id: "AB1",
        kind: CaseKind::InspectSummary,
    },
    Case {
        name: "preview_move_100_10k",
        budget_id: "AB2",
        kind: CaseKind::PreviewMove100,
    },
];

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn create(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "omnia-bench-agent-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir)
            .unwrap_or_else(|e| panic!("failed to create temp dir {}: {e}", dir.display()));
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(not(feature = "agent-mem-probe"))]
fn nearest_rank(sorted: &[u64], pct: usize) -> u64 {
    let idx = (sorted.len() * pct).div_ceil(100).saturating_sub(1);
    sorted[idx]
}

#[cfg(not(feature = "agent-mem-probe"))]
fn write_latency_csv(
    path: &str,
    request_json_bytes: usize,
    response_json_bytes: usize,
    samples_ns: &[u64],
) {
    let file = File::create(path).unwrap_or_else(|e| panic!("failed to create CSV {path}: {e}"));
    let mut w = BufWriter::new(file);
    writeln!(w, "sample,ns,request_json_bytes,response_json_bytes").expect("write CSV header");
    for (idx, &ns) in samples_ns.iter().enumerate() {
        writeln!(w, "{idx},{ns},{request_json_bytes},{response_json_bytes}")
            .expect("write CSV row");
    }
    w.flush().expect("flush CSV");
}

/// Opens the seeded `10k` stress sheet through `AgentService`'s public `open` operation.
fn setup_service_with_10k(tag: &str) -> (AgentService, omnia_agent::SessionId, DocId, u64) {
    let temp = TempDirGuard::create(tag);
    let sheet_path = temp.0.join("sheet-10k.ron");
    {
        let generated = generate(StressSheet::Parts10k, SEED);
        let mut file = File::create(&sheet_path)
            .unwrap_or_else(|e| panic!("failed to create {}: {e}", sheet_path.display()));
        generated.save(&mut file).expect("save 10k stress sheet");
        file.flush().expect("flush 10k stress sheet");
    }

    let roots = Roots::new([&temp.0]).expect("canonicalise temp bench root");
    let mut service = AgentService::headless_with_roots(roots);
    let session = service.open_session();
    let open_req = Request::new(
        Operation::Open(OpenArgs {
            path: "sheet-10k.ron".into(),
        }),
        None,
    )
    .expect("valid open request");
    let open_resp = service.handle(session, &open_req);
    assert!(
        matches!(open_resp.outcome(), Ok(Output::Document(_))),
        "expected open to succeed, got {:?}",
        open_resp.outcome()
    );
    let doc_id = open_resp.doc_id().expect("open response carries doc_id");
    let revision = open_resp
        .revision()
        .expect("open response carries revision");
    let (parts, wires) = StressSheet::Parts10k.counts();
    assert_eq!(
        revision,
        (parts + wires) as u64,
        "10k sheet revision must match item count"
    );
    drop(temp);
    (service, session, doc_id, revision)
}

fn build_request_bytes(kind: CaseKind, doc_id: DocId, revision: u64) -> Vec<u8> {
    let op = match kind {
        CaseKind::InspectSummary => Operation::Inspect(InspectArgs {
            doc_id,
            include: vec![Include::Summary],
            area: None,
            cursor: None,
            limit: None,
        }),
        CaseKind::PreviewMove100 => {
            let items = (0..MOVE_PART_COUNT)
                .map(|i| ItemRef(ItemId::Part(PartId(i))))
                .collect();
            let delta = Point(Pt {
                x: GRID_NM,
                y: GRID_NM,
            });
            Operation::Preview(EditArgs {
                doc_id,
                expected_revision: revision,
                operations: vec![EditOp::Move {
                    items,
                    delta,
                    invert_follow: false,
                }],
                circuit: None,
            })
        }
    };
    Request::new(op, None)
        .expect("valid benchmark request")
        .to_json()
        .into_bytes()
}

fn verify_response(
    kind: CaseKind,
    resp: &omnia_agent::Response,
    doc_id: DocId,
    expected_revision: u64,
) {
    assert_eq!(resp.doc_id(), Some(doc_id));
    assert_eq!(
        resp.revision(),
        Some(expected_revision),
        "AINV3: read/preview must not advance revision"
    );
    let (parts, wires) = StressSheet::Parts10k.counts();
    match (kind, resp.outcome()) {
        (CaseKind::InspectSummary, Ok(Output::Inspect(inspect))) => {
            assert_eq!(
                inspect.summary,
                Some(Summary {
                    parts: parts as u64,
                    wires: wires as u64,
                    labels: 0,
                })
            );
            assert!(inspect.items.is_none());
            assert!(inspect.nets.is_none());
        }
        (CaseKind::PreviewMove100, Ok(Output::Preview(preview))) => {
            assert_eq!(preview.base_revision, expected_revision);
            assert_eq!(preview.change.revision, expected_revision + 1);
            assert!(preview.change.dirty.is_some());
            let page_entries =
                preview.diff.added.len() + preview.diff.removed.len() + preview.diff.modified.len();
            assert!(
                page_entries > 0 && page_entries <= omnia_agent::DEFAULT_PAGE_SIZE as usize,
                "diff page entries must be in 1..=AK4 default, got {page_entries}"
            );
            if !preview.diff.truncated {
                assert_eq!(preview.diff.modified.len(), MOVE_PART_COUNT as usize);
            }
        }
        (_, other) => panic!("unexpected response outcome: {other:?}"),
    }
}

fn verify_warmup(
    case: &Case,
    service: &mut AgentService,
    session: omnia_agent::SessionId,
    doc_id: DocId,
    revision: u64,
    req_bytes: &[u8],
) -> usize {
    // One unmeasured verification call warms any one-time static schema caches and verifies
    // exact AINV3 / result invariants before measuring.
    let warmup_req = Request::from_slice(req_bytes).expect("decode benchmark request");
    let warmup_resp = service.handle(session, &warmup_req);
    verify_response(case.kind, &warmup_resp, doc_id, revision);
    if let Ok(Output::Preview(preview)) = warmup_resp.outcome() {
        println!(
            "detail {}: change_added={} change_removed={} nets_changed={} diff_added={} diff_removed={} diff_modified={} diff_truncated={}",
            case.name,
            preview.change.added.len(),
            preview.change.removed.len(),
            preview.change.nets_changed,
            preview.diff.added.len(),
            preview.diff.removed.len(),
            preview.diff.modified.len(),
            preview.diff.truncated,
        );
    }
    let warmup_json = warmup_resp.to_json();
    let expected_json_len = warmup_json.len();
    drop(warmup_json);
    drop(warmup_resp);
    drop(warmup_req);
    assert_eq!(
        service
            .document(session, doc_id)
            .expect("doc still open")
            .revision(),
        revision,
        "AINV3: document revision unchanged after warm-up"
    );
    expected_json_len
}

#[cfg(feature = "agent-mem-probe")]
fn run_case(_c: &mut Criterion, case: &Case, csv_path: Option<&str>) {
    let (mut service, session, doc_id, revision) = setup_service_with_10k(case.name);
    let req_bytes = build_request_bytes(case.kind, doc_id, revision);
    let expected_json_len =
        verify_warmup(case, &mut service, session, doc_id, revision, &req_bytes);

    // Steady-state memory probe for one full call (decode -> handle -> encode).
    let (live_before, allocs_before) = mem_probe::reset_peak_to_live();
    let probe_req = Request::from_slice(&req_bytes).expect("decode benchmark request");
    let probe_resp = service.handle(session, &probe_req);
    let probe_json = probe_resp.to_json();
    let (live_with_artifacts, peak_during, allocs_after) = mem_probe::peak_snapshot();
    assert_eq!(probe_json.len(), expected_json_len);
    verify_response(case.kind, &probe_resp, doc_id, revision);
    drop(probe_json);
    drop(probe_resp);
    drop(probe_req);

    let probe = mem_probe::MemoryProbe {
        doc_live_heap_bytes: live_before,
        peak_extra_heap_bytes: peak_during.saturating_sub(live_before),
        call_artifacts_live_heap_bytes: live_with_artifacts.saturating_sub(live_before),
        call_allocs: allocs_after.saturating_sub(allocs_before),
        request_json_bytes: req_bytes.len(),
        response_json_bytes: expected_json_len,
    };
    let (parts, wires) = StressSheet::Parts10k.counts();
    println!(
        "memory {}: budget={} sheet=10k parts={parts} wires={wires} revision={revision} \
         doc_live_heap_bytes={} peak_extra_heap_bytes={} call_artifacts_live_heap_bytes={} \
         call_allocs={} request_json_bytes={} response_json_bytes={}",
        case.name,
        case.budget_id,
        probe.doc_live_heap_bytes,
        probe.peak_extra_heap_bytes,
        probe.call_artifacts_live_heap_bytes,
        probe.call_allocs,
        probe.request_json_bytes,
        probe.response_json_bytes,
    );
    if let Some(path) = csv_path {
        mem_probe::write_mem_csv(path, case.name, probe);
    }
}

#[cfg(not(feature = "agent-mem-probe"))]
fn run_case(c: &mut Criterion, case: &Case, csv_path: Option<&str>) {
    let (mut service, session, doc_id, revision) = setup_service_with_10k(case.name);
    let req_bytes = build_request_bytes(case.kind, doc_id, revision);
    let expected_json_len =
        verify_warmup(case, &mut service, session, doc_id, revision, &req_bytes);
    let (parts, wires) = StressSheet::Parts10k.counts();
    println!(
        "wire {}: budget={} sheet=10k parts={parts} wires={wires} revision={revision} \
         request_json_bytes={} response_json_bytes={expected_json_len}",
        case.name,
        case.budget_id,
        req_bytes.len(),
    );

    let obs_count =
        if std::env::args().any(|a| a == "--bench") && !std::env::args().any(|a| a == "--test") {
            OBSERVATIONS
        } else {
            1
        };
    let mut samples_ns = Vec::with_capacity(obs_count);
    for _ in 0..obs_count {
        let start = Instant::now();
        let req = Request::from_slice(black_box(&req_bytes)).expect("decode request");
        let resp = service.handle(session, &req);
        let json = resp.to_json();
        let elapsed = start.elapsed();
        assert_eq!(json.len(), expected_json_len);
        black_box(&json);
        drop(json);
        drop(resp);
        drop(req);
        samples_ns.push(u64::try_from(elapsed.as_nanos()).expect("duration fits u64 ns"));
    }

    if let Some(path) = csv_path {
        write_latency_csv(path, req_bytes.len(), expected_json_len, &samples_ns);
    }

    let sum_ns: u128 = samples_ns.iter().map(|&ns| u128::from(ns)).sum();
    let mut sorted = samples_ns;
    sorted.sort_unstable();
    println!(
        "observations {}: n={} p50_ms={:.6} p99_ms={:.6} max_ms={:.6} mean_ms={:.6}",
        case.name,
        sorted.len(),
        nearest_rank(&sorted, 50) as f64 / 1e6,
        nearest_rank(&sorted, 99) as f64 / 1e6,
        *sorted.last().unwrap() as f64 / 1e6,
        (sum_ns as f64 / sorted.len() as f64) / 1e6,
    );

    c.bench_function(case.name, |b| {
        b.iter_custom(|iters| {
            let mut total = Duration::ZERO;
            for _ in 0..iters {
                let start = Instant::now();
                let req = Request::from_slice(black_box(&req_bytes)).expect("decode request");
                let resp = service.handle(session, &req);
                let json = resp.to_json();
                total += start.elapsed();
                black_box(&json);
                drop(json);
                drop(resp);
                drop(req);
            }
            total
        });
    });
}

fn bench(c: &mut Criterion) {
    let selected = std::env::var("OMNIA_AGENT_CASE").ok();
    #[cfg(feature = "agent-mem-probe")]
    let csv_env_name = "OMNIA_AGENT_MEM_CSV";
    #[cfg(not(feature = "agent-mem-probe"))]
    let csv_env_name = "OMNIA_AGENT_CSV";
    let csv_path = std::env::var(csv_env_name).ok();
    if csv_path.is_some() && selected.is_none() {
        panic!("{csv_env_name} requires OMNIA_AGENT_CASE to select one case");
    }

    match selected.as_deref() {
        Some(name) => {
            let case = CASES
                .iter()
                .find(|case| case.name == name)
                .unwrap_or_else(|| panic!("unknown OMNIA_AGENT_CASE: {name}"));
            run_case(c, case, csv_path.as_deref());
        }
        None => {
            for case in &CASES {
                run_case(c, case, None);
            }
        }
    }
}

#[cfg(not(feature = "agent-mem-probe"))]
criterion_group! {
    name = benches;
    config = Criterion::default()
        .sample_size(20)
        .warm_up_time(Duration::from_secs(1))
        .measurement_time(Duration::from_secs(4));
    targets = bench
}

#[cfg(feature = "agent-mem-probe")]
criterion_group! {
    name = benches;
    config = Criterion::default();
    targets = bench
}

criterion_main!(benches);
