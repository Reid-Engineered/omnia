//! Warm-path zero-allocation proofs (`CINV6`, `CB9`) and `CK8` oversized journal checks.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use omnia_circuit::{
    CheckQuery, Circuit, CircuitKey, EntityKinds, Format, JOURNAL_MAX_FACTS, Journal, OutlineCache,
    ParsedLine, RenderBudget, RenderScratch, RenderedDocument, Resolution, SinceRequest,
    SinceScratch, SinceView, ViewContext, ViewError, ViewRequest, ViewSpec, parse_lines,
};
use omnia_doc::prefs::FollowPolicy;
use omnia_doc::{
    Command, Doc, EmbeddedParamSpec, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding, ItemId,
    Label, LabelId, Orient, ParamKind, ParamValue, Params, Part, PartId, PinRole, PlaceDef, Pt,
    Rect, TextField, Wire, WireId,
};
use omnia_symbols::SymbolLibrary;

const STEP: i32 = 2_540_000;

fn pt(gx: i32, gy: i32) -> Pt {
    Pt {
        x: gx * STEP,
        y: gy * STEP,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AllocCounts {
    alloc: usize,
    realloc: usize,
    bytes: usize,
}

impl AllocCounts {
    fn total_calls(self) -> usize {
        self.alloc + self.realloc
    }
}

struct CountingAlloc;

thread_local! {
    static COUNT_ACTIVE: Cell<bool> = const { Cell::new(false) };
    static ALLOC_CALLS: Cell<usize> = const { Cell::new(0) };
    static REALLOC_CALLS: Cell<usize> = const { Cell::new(0) };
    static ALLOC_BYTES: Cell<usize> = const { Cell::new(0) };
}
static TEST_SERIALIZE: Mutex<()> = Mutex::new(());

#[inline]
fn record_alloc(bytes: usize) {
    if COUNT_ACTIVE.try_with(Cell::get).unwrap_or(false) {
        let _ = ALLOC_CALLS.try_with(|c| c.set(c.get().wrapping_add(1)));
        let _ = ALLOC_BYTES.try_with(|c| c.set(c.get().wrapping_add(bytes)));
    }
}

#[inline]
fn record_realloc(new_size: usize) {
    if COUNT_ACTIVE.try_with(Cell::get).unwrap_or(false) {
        let _ = REALLOC_CALLS.try_with(|c| c.set(c.get().wrapping_add(1)));
        let _ = ALLOC_BYTES.try_with(|c| c.set(c.get().wrapping_add(new_size)));
    }
}

// SAFETY: every method forwards to `System` unchanged and touches only const-initialized
// thread-local integers that never allocate.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_alloc(layout.size());
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            record_alloc(layout.size());
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            record_realloc(new_size);
        }
        new_ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn lock_allocator() -> MutexGuard<'static, ()> {
    TEST_SERIALIZE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn measure<R>(_guard: &MutexGuard<'static, ()>, f: impl FnOnce() -> R) -> (R, AllocCounts) {
    struct ActiveGuard;
    impl Drop for ActiveGuard {
        fn drop(&mut self) {
            let _ = COUNT_ACTIVE.try_with(|c| c.set(false));
        }
    }

    ALLOC_CALLS.with(|c| c.set(0));
    REALLOC_CALLS.with(|c| c.set(0));
    ALLOC_BYTES.with(|c| c.set(0));
    COUNT_ACTIVE.with(|c| c.set(true));
    let active_guard = ActiveGuard;
    let out = f();
    drop(active_guard);
    let counts = AllocCounts {
        alloc: ALLOC_CALLS.with(Cell::get),
        realloc: REALLOC_CALLS.with(Cell::get),
        bytes: ALLOC_BYTES.with(Cell::get),
    };
    (out, counts)
}

struct Fixture {
    symbols: Arc<SymbolLibrary>,
    doc: Doc,
    r1: PartId,
    r2: PartId,
    r3: PartId,
    dup_b: PartId,
    hub: PartId,
    sig_label: LabelId,
    branch_wire: WireId,
    sig_key: CircuitKey,
    bus_key: CircuitKey,
    initial_rev: u64,
}

fn place_resistor(
    doc: &mut Doc,
    symbols: &SymbolLibrary,
    at: Pt,
    desig: &str,
    val: &str,
) -> PartId {
    let sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
    let c = doc
        .apply(Command::PlacePart {
            part: Part {
                symbol: sym,
                at,
                orient: Orient::IDENTITY,
                designator: Arc::from(desig),
                value: Arc::from(val),
            },
            local_pins: vec![pt(-2, 0), pt(2, 0)],
            local_bounds: Rect::new(pt(-2, -1), pt(2, 1)).unwrap(),
            def: PlaceDef::Unmodelled,
            params: Params::new(),
        })
        .unwrap();
    match c.added[..] {
        [ItemId::Part(id)] => id,
        ref other => panic!("expected PlacedPart, got {other:?}"),
    }
}

fn add_wire(doc: &mut Doc, a: Pt, b: Pt) -> WireId {
    let c = doc.apply(Command::AddWires(vec![Wire { a, b }])).unwrap();
    match c.added[..] {
        [ItemId::Wire(id), ..] => id,
        ref other => panic!("expected AddedWire, got {other:?}"),
    }
}

fn add_label(doc: &mut Doc, at: Pt, text: &str) -> LabelId {
    let c = doc
        .apply(Command::AddLabel(Label {
            at,
            text: Arc::from(text),
        }))
        .unwrap();
    match c.added[..] {
        [ItemId::Label(id)] => id,
        ref other => panic!("expected PlacedLabel, got {other:?}"),
    }
}

fn build_fixture() -> Fixture {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();

    // Multi-part chain with a 40-pin hub (> HUB_PIN_THRESHOLD), ground net, named & unnamed nets,
    // plus duplicate designator and unparsed-value Tier 0 findings.
    let r1 = place_resistor(&mut doc, &symbols, pt(0, 0), "R1", "10k");
    let r2 = place_resistor(&mut doc, &symbols, pt(6, 0), "R2", "4.7k");
    let r3 = place_resistor(&mut doc, &symbols, pt(12, 0), "R3", "not_a_value");
    let _dup_a = place_resistor(&mut doc, &symbols, pt(0, 8), "R9", "1k");
    let dup_b = place_resistor(&mut doc, &symbols, pt(6, 8), "R9", "2k");

    // Hub part with 40 pins along x = 0..39, y = 20.
    let sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
    let hub_pins: Vec<Pt> = (0..40).map(|i| pt(i, 0)).collect();
    let c_hub = doc
        .apply(Command::PlacePart {
            part: Part {
                symbol: sym,
                at: pt(0, 20),
                orient: Orient::IDENTITY,
                designator: Arc::from("U1"),
                value: Arc::from("MCU"),
            },
            local_pins: hub_pins,
            local_bounds: Rect::new(pt(0, -1), pt(39, 1)).unwrap(),
            def: PlaceDef::Unmodelled,
            params: Params::new(),
        })
        .unwrap();
    let hub = match c_hub.added[..] {
        [ItemId::Part(id)] => id,
        ref other => panic!("expected hub PlacedPart, got {other:?}"),
    };

    // Wires & labels:
    // Net "SIG": R1 pin 1 (2,0) -- R2 pin 0 (4,0) -- branch to U1 pin 0 (0,20).
    let _w_sig = add_wire(&mut doc, pt(2, 0), pt(4, 0));
    doc.apply(Command::AddWires(vec![
        Wire {
            a: pt(3, 0),
            b: pt(3, 18),
        },
        Wire {
            a: pt(3, 18),
            b: pt(0, 18),
        },
    ]))
    .unwrap();
    let branch_wire = add_wire(&mut doc, pt(0, 18), pt(0, 20));
    let sig_label = add_label(&mut doc, pt(3, 0), "SIG");

    // Net "GND": R1 pin 0 (-2, 0) -- R2 pin 1 (8,0) -- R3 pin 0 (10,0).
    doc.apply(Command::AddWires(vec![
        Wire {
            a: pt(-2, 0),
            b: pt(-2, -4),
        },
        Wire {
            a: pt(-2, -4),
            b: pt(8, -4),
        },
        Wire {
            a: pt(8, -4),
            b: pt(8, 0),
        },
        Wire {
            a: pt(8, 0),
            b: pt(10, 0),
        },
    ]))
    .unwrap();
    let _gnd_label = add_label(&mut doc, pt(-2, -4), "GND");

    // Non-GND multi-hop net "BUS" connecting R3 pin 1 (14,0) and U1 pin 1 (1,20) for `path`.
    doc.apply(Command::AddWires(vec![
        Wire {
            a: pt(1, 20),
            b: pt(1, 24),
        },
        Wire {
            a: pt(1, 24),
            b: pt(14, 24),
        },
        Wire {
            a: pt(14, 24),
            b: pt(14, 0),
        },
    ]))
    .unwrap();
    let _bus_label = add_label(&mut doc, pt(1, 24), "BUS");

    let initial_rev = doc.revision();
    let tmp_circuit = Circuit::build(&doc, &symbols);
    let sig_key = tmp_circuit
        .nets_by_name("SIG")
        .first()
        .copied()
        .map(|nr| tmp_circuit.net_key(nr).clone())
        .expect("SIG net");
    let bus_key = tmp_circuit
        .nets_by_name("BUS")
        .first()
        .copied()
        .map(|nr| tmp_circuit.net_key(nr).clone())
        .expect("BUS net");

    Fixture {
        symbols,
        doc,
        r1,
        r2,
        r3,
        dup_b,
        hub,
        sig_label,
        branch_wire,
        sig_key,
        bus_key,
        initial_rev,
    }
}

fn copy_first_cursor_from_lines(bytes: &[u8], dst: &mut String) -> bool {
    dst.clear();
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    for line in text.lines() {
        if line.starts_with("... ") || line.starts_with("> ") {
            for tok in line.split_whitespace() {
                if let Some(val) = tok.strip_prefix("next=") {
                    dst.push_str(val);
                    return true;
                }
            }
        }
    }
    false
}

struct WarmBuffers<'a> {
    outline_cache: &'a mut OutlineCache,
    render_scratch: &'a mut RenderScratch,
    since_scratch: &'a mut SinceScratch,
    out: &'a mut Vec<u8>,
    cursor_buf: &'a mut String,
}

fn run_query_and_view_pass(
    circuit: &Circuit,
    journal: &Journal,
    fix: &Fixture,
    bufs: &mut WarmBuffers<'_>,
    requests: &[ViewRequest],
) {
    let doc = &fix.doc;
    let symbols = &fix.symbols;
    let outline_cache = &mut *bufs.outline_cache;
    let render_scratch = &mut *bufs.render_scratch;
    let since_scratch = &mut *bufs.since_scratch;
    let out = &mut *bufs.out;
    let cursor_buf = &mut *bufs.cursor_buf;
    // Point queries (`CB3`).
    assert!(circuit.net_of_pin(fix.r1, 0).is_some());
    assert!(circuit.net_of_pin(fix.r1, 1).is_some());
    assert!(circuit.net_of_pin(fix.hub, 0).is_some());
    assert!(circuit.net_by_key(&fix.sig_key).is_some());
    assert!(circuit.net_by_key(&fix.bus_key).is_some());
    assert_eq!(circuit.nets_by_name("SIG").len(), 1);
    assert_eq!(circuit.nets_by_name("GND").len(), 1);
    assert!(matches!(
        circuit.resolve("R1", EntityKinds::PART),
        Resolution::One(_)
    ));
    assert!(matches!(
        circuit.resolve_with_doc(doc, "U1.1", EntityKinds::PIN),
        Resolution::One(_)
    ));
    assert!(matches!(
        circuit.resolve("net:\"SIG\"", EntityKinds::NET),
        Resolution::One(_)
    ));

    // Zero-alloc bindings read (`XD9`).
    let bindings = circuit.bindings(doc).unwrap();
    assert!(bindings.nets().len() > 0);

    // Zero-alloc `Journal::since_with` (`CD6`, `CINV6`).
    match journal.since_with(fix.initial_rev, since_scratch) {
        SinceView::Delta { events, .. } => assert!(!events.is_empty()),
        other => panic!("expected Delta from journal.since_with, got {other:?}"),
    }

    // Doc-free `Circuit::render_since_with` in both Lines and Json.
    for fmt in [Format::Lines, Format::Json] {
        out.clear();
        let req = SinceRequest {
            revision: fix.initial_rev,
            budget: RenderBudget::Bytes(4_096),
            format: fmt,
            cursor: None,
        };
        let rendered = circuit
            .render_since_with(journal, req, render_scratch, out)
            .unwrap();
        assert!(rendered.bytes > 0);
    }

    // All composite view requests via `render_with_context`.
    for req in requests {
        out.clear();
        let mut ctx = ViewContext::new(circuit, doc, symbols)
            .with_journal(journal)
            .with_outline_cache(outline_cache)
            .with_scratch(render_scratch);
        let rendered = Circuit::render_with_context(&mut ctx, req, out).unwrap();
        assert!(rendered.bytes > 0);
    }

    // Cursor continuation via `render_since_with` reusing `cursor_buf`.
    out.clear();
    let req = SinceRequest {
        revision: fix.initial_rev,
        budget: RenderBudget::Bytes(4_096),
        format: Format::Lines,
        cursor: None,
    };
    circuit
        .render_since_with(journal, req, render_scratch, out)
        .unwrap();
    if copy_first_cursor_from_lines(out, cursor_buf) {
        out.clear();
        let cont_req = SinceRequest {
            revision: fix.initial_rev,
            budget: RenderBudget::Bytes(4_096),
            format: Format::Lines,
            cursor: Some(cursor_buf.as_str()),
        };
        circuit
            .render_since_with(journal, cont_req, render_scratch, out)
            .unwrap();
    }
}

fn build_view_requests(fix: &Fixture) -> Vec<ViewRequest> {
    let all_specs = vec![
        vec![], // Summary
        vec![ViewSpec::Outline { limit: None }],
        vec![ViewSpec::Net {
            name: "SIG".to_string(),
        }],
        vec![ViewSpec::Net {
            name: "GND".to_string(),
        }],
        vec![ViewSpec::Focus {
            at: "U1".to_string(),
            depth: Some(2),
        }],
        vec![ViewSpec::Since {
            revision: fix.initial_rev,
        }],
        vec![ViewSpec::Findings {
            tier: None,
            handle: None,
        }],
        vec![ViewSpec::Findings {
            tier: Some(0),
            handle: Some("R3".to_string()),
        }],
        vec![ViewSpec::Path {
            from: "R1".to_string(),
            to: "U1".to_string(),
        }],
        vec![ViewSpec::Check(CheckQuery::PinOnNet {
            pin: "R1.2".to_string(),
            net: "SIG".to_string(),
        })],
        vec![
            ViewSpec::Outline { limit: Some(4) },
            ViewSpec::Focus {
                at: "R1".to_string(),
                depth: Some(1),
            },
            ViewSpec::Net {
                name: "SIG".to_string(),
            },
            ViewSpec::Findings {
                tier: Some(0),
                handle: None,
            },
        ],
    ];
    let mut requests = Vec::new();
    for specs in all_specs {
        for fmt in [Format::Lines, Format::Json] {
            for budget in [RenderBudget::Bytes(4_096), RenderBudget::Unlimited] {
                if specs.len() > 1 && matches!(budget, RenderBudget::Unlimited) {
                    continue;
                }
                requests.push(ViewRequest {
                    views: specs.clone(),
                    budget,
                    format: fmt,
                });
            }
        }
    }
    requests
}

#[test]
fn cinv6_warm_queries_views_and_renders_zero_allocs() {
    let guard = lock_allocator();
    let mut fix = build_fixture();

    // Negative control: `Circuit::build` allocates (> 0).
    let (mut circuit, build_counts) = measure(&guard, || Circuit::build(&fix.doc, &fix.symbols));
    assert!(
        build_counts.total_calls() > 0 && build_counts.bytes > 0,
        "negative control: Circuit::build must allocate"
    );

    let mut journal = Journal::open(&circuit, &fix.doc);
    let mut outline_cache = OutlineCache::build(&circuit, &fix.doc, &fix.symbols);

    // Record several real journal edits so `since` has Move, LabelRenamed, PartChanged, Finding.
    let c1 = fix
        .doc
        .apply(Command::SetText {
            item: ItemId::Part(fix.r2),
            field: TextField::Value,
            text: Arc::from("22k"),
        })
        .unwrap();
    circuit.update(&fix.doc, &fix.symbols, &c1);
    journal.record(&circuit, &fix.doc, &c1);
    outline_cache.update(&circuit, &fix.doc, &fix.symbols, &c1);

    let c2 = fix
        .doc
        .apply(Command::SetText {
            item: ItemId::Label(fix.sig_label),
            field: TextField::Label,
            text: Arc::from("SIG"),
        })
        .unwrap();
    circuit.update(&fix.doc, &fix.symbols, &c2);
    journal.record(&circuit, &fix.doc, &c2);
    outline_cache.update(&circuit, &fix.doc, &fix.symbols, &c2);

    let c3 = fix
        .doc
        .apply(Command::SetText {
            item: ItemId::Part(fix.r3),
            field: TextField::Value,
            text: Arc::from("bad_value_edit"),
        })
        .unwrap();
    circuit.update(&fix.doc, &fix.symbols, &c3);
    journal.record(&circuit, &fix.doc, &c3);
    outline_cache.update(&circuit, &fix.doc, &fix.symbols, &c3);

    let requests = build_view_requests(&fix);
    let mut render_scratch = RenderScratch::new();
    let mut since_scratch = SinceScratch::new();
    let mut out = Vec::new();
    let mut cursor_buf = String::with_capacity(128);
    let mut bufs = WarmBuffers {
        outline_cache: &mut outline_cache,
        render_scratch: &mut render_scratch,
        since_scratch: &mut since_scratch,
        out: &mut out,
        cursor_buf: &mut cursor_buf,
    };

    // Warm pass (pass 1) + negative control asserting cold first pass allocates into scratch/out.
    let (_, warm_counts) = measure(&guard, || {
        run_query_and_view_pass(&circuit, &journal, &fix, &mut bufs, &requests);
    });
    assert!(
        warm_counts.total_calls() > 0 && warm_counts.bytes > 0,
        "negative control: cold first pass must allocate"
    );

    // Measured pass (pass 2) once warm: `CINV6` / `CB9` -> zero heap allocations and reallocs.
    let (_, measured_counts) = measure(&guard, || {
        run_query_and_view_pass(&circuit, &journal, &fix, &mut bufs, &requests);
    });
    assert_eq!(
        measured_counts,
        AllocCounts {
            alloc: 0,
            realloc: 0,
            bytes: 0,
        },
        "CINV6/CB9: warm queries, bindings, views, and renders must perform zero heap allocs/reallocs"
    );

    assert_scratch_byte_identical(
        &circuit,
        &fix,
        &journal,
        &mut outline_cache,
        &mut render_scratch,
        &requests,
        fix.initial_rev,
    );
}

fn assert_scratch_byte_identical(
    circuit: &Circuit,
    fix: &Fixture,
    journal: &Journal,
    outline_cache: &mut OutlineCache,
    render_scratch: &mut RenderScratch,
    requests: &[ViewRequest],
    since_rev: u64,
) {
    let mut with_scratch_out = Vec::new();
    let mut without_scratch_out = Vec::new();
    for req in requests {
        with_scratch_out.clear();
        let mut ctx_s = ViewContext::new(circuit, &fix.doc, &fix.symbols)
            .with_journal(journal)
            .with_outline_cache(outline_cache)
            .with_scratch(render_scratch);
        Circuit::render_with_context(&mut ctx_s, req, &mut with_scratch_out).unwrap();

        without_scratch_out.clear();
        let mut ctx_plain = ViewContext::new(circuit, &fix.doc, &fix.symbols)
            .with_journal(journal)
            .with_outline_cache(outline_cache);
        Circuit::render_with_context(&mut ctx_plain, req, &mut without_scratch_out).unwrap();

        assert_eq!(
            with_scratch_out, without_scratch_out,
            "scratch render_with_context drifted for {req:?}"
        );
    }

    for fmt in [Format::Lines, Format::Json] {
        with_scratch_out.clear();
        circuit
            .render_since_with(
                journal,
                SinceRequest {
                    revision: since_rev,
                    budget: RenderBudget::Bytes(4_096),
                    format: fmt,
                    cursor: None,
                },
                render_scratch,
                &mut with_scratch_out,
            )
            .unwrap();

        without_scratch_out.clear();
        circuit
            .render_since(
                journal,
                since_rev,
                RenderBudget::Bytes(4_096),
                fmt,
                None,
                &mut without_scratch_out,
            )
            .unwrap();

        assert_eq!(
            with_scratch_out, without_scratch_out,
            "render_since_with drifted from render_since for {fmt:?}"
        );

        let mut cursor_buf = String::new();
        if fmt == Format::Lines && copy_first_cursor_from_lines(&with_scratch_out, &mut cursor_buf)
        {
            with_scratch_out.clear();
            circuit
                .render_since_with(
                    journal,
                    SinceRequest {
                        revision: since_rev,
                        budget: RenderBudget::Bytes(4_096),
                        format: fmt,
                        cursor: Some(cursor_buf.as_str()),
                    },
                    render_scratch,
                    &mut with_scratch_out,
                )
                .unwrap();

            without_scratch_out.clear();
            circuit
                .render_since(
                    journal,
                    since_rev,
                    RenderBudget::Bytes(4_096),
                    fmt,
                    Some(cursor_buf.as_str()),
                    &mut without_scratch_out,
                )
                .unwrap();

            assert_eq!(
                with_scratch_out, without_scratch_out,
                "cursor continuation render_since_with drifted from render_since"
            );
        }
    }
}

#[test]
fn cinv6_warm_incremental_updates_zero_allocs() {
    let guard = lock_allocator();
    let mut fix = build_fixture();
    let preserve = FollowPolicy::new(false, 10, false).unwrap();

    // Negative control: building circuit + journal + outline allocates.
    let ((mut circuit, mut journal, mut outline_cache), init_counts) = measure(&guard, || {
        let c = Circuit::build(&fix.doc, &fix.symbols);
        let j = Journal::open(&c, &fix.doc);
        let o = OutlineCache::build(&c, &fix.doc, &fix.symbols);
        (c, j, o)
    });
    assert!(init_counts.total_calls() > 0 && init_counts.bytes > 0);

    let requests = vec![
        ViewRequest {
            views: vec![ViewSpec::Outline { limit: None }],
            budget: RenderBudget::Bytes(4_096),
            format: Format::Lines,
        },
        ViewRequest {
            views: vec![ViewSpec::Outline { limit: None }],
            budget: RenderBudget::Bytes(4_096),
            format: Format::Json,
        },
        ViewRequest {
            views: vec![ViewSpec::Focus {
                at: "R1".to_string(),
                depth: Some(2),
            }],
            budget: RenderBudget::Bytes(4_096),
            format: Format::Lines,
        },
        ViewRequest {
            views: vec![ViewSpec::Net {
                name: "SIG".to_string(),
            }],
            budget: RenderBudget::Bytes(4_096),
            format: Format::Json,
        },
        ViewRequest {
            views: vec![ViewSpec::Findings {
                tier: None,
                handle: None,
            }],
            budget: RenderBudget::Bytes(4_096),
            format: Format::Lines,
        },
    ];

    let mut render_scratch = RenderScratch::new();
    let mut since_scratch = SinceScratch::new();
    let mut out = Vec::new();
    let mut active_branch = fix.branch_wire;

    let measure_change = |change: &omnia_doc::Change,
                          doc: &Doc,
                          symbols: &SymbolLibrary,
                          circuit: &mut Circuit,
                          journal: &mut Journal,
                          outline_cache: &mut OutlineCache|
     -> AllocCounts {
        let (_, counts) = measure(&guard, || {
            circuit.update(doc, symbols, change);
            journal.record(circuit, doc, change);
            outline_cache.update(circuit, doc, symbols, change);
            assert!(circuit.bindings(doc).is_ok());
        });
        counts
    };

    let apply_step = |doc: &mut Doc,
                      symbols: &SymbolLibrary,
                      circuit: &mut Circuit,
                      journal: &mut Journal,
                      outline_cache: &mut OutlineCache,
                      cmd: Command|
     -> AllocCounts {
        let change = doc.apply(cmd).unwrap();
        measure_change(&change, doc, symbols, circuit, journal, outline_cache)
    };

    // Pass 0 (warm-up) runs one complete pass of the fixed edit/render sequence; passes 1..3
    // verify zero heap allocations/reallocs once warm (`CINV6`, `CB1`, `CB9`).
    for cycle in 0..4 {
        // Step 1: Move part R2 vertically off SIG/GND and restore via real `doc.undo()`.
        let c_move = apply_step(
            &mut fix.doc,
            &fix.symbols,
            &mut circuit,
            &mut journal,
            &mut outline_cache,
            Command::Move {
                follow: preserve,
                items: vec![ItemId::Part(fix.r2)],
                delta: pt(0, 1),
            },
        );
        let undo_change = fix.doc.undo().unwrap();
        let c_undo = measure_change(
            &undo_change,
            &fix.doc,
            &fix.symbols,
            &mut circuit,
            &mut journal,
            &mut outline_cache,
        );

        // Step 2: Value edit toggling ERC003 finding cleanly.
        let c_val1 = apply_step(
            &mut fix.doc,
            &fix.symbols,
            &mut circuit,
            &mut journal,
            &mut outline_cache,
            Command::SetText {
                item: ItemId::Part(fix.r3),
                field: TextField::Value,
                text: Arc::from("22k"),
            },
        );
        let c_val2 = apply_step(
            &mut fix.doc,
            &fix.symbols,
            &mut circuit,
            &mut journal,
            &mut outline_cache,
            Command::SetText {
                item: ItemId::Part(fix.r3),
                field: TextField::Value,
                text: Arc::from("not_a_value"),
            },
        );

        // Step 3: Designator edit clearing and re-adding duplicate designator finding.
        let c_des1 = apply_step(
            &mut fix.doc,
            &fix.symbols,
            &mut circuit,
            &mut journal,
            &mut outline_cache,
            Command::SetText {
                item: ItemId::Part(fix.dup_b),
                field: TextField::Designator,
                text: Arc::from("R10"),
            },
        );
        let c_des2 = apply_step(
            &mut fix.doc,
            &fix.symbols,
            &mut circuit,
            &mut journal,
            &mut outline_cache,
            Command::SetText {
                item: ItemId::Part(fix.dup_b),
                field: TextField::Designator,
                text: Arc::from("R9"),
            },
        );

        // Step 4: Label rename triggering and clearing `names.case` against `_bus_label` ("BUS").
        let c_lbl1 = apply_step(
            &mut fix.doc,
            &fix.symbols,
            &mut circuit,
            &mut journal,
            &mut outline_cache,
            Command::SetText {
                item: ItemId::Label(fix.sig_label),
                field: TextField::Label,
                text: Arc::from("bus"),
            },
        );
        assert!(
            circuit
                .tier0_findings()
                .iter()
                .any(|f| f.id == "names.case"),
            "expected names.case finding when renaming SIG -> bus against BUS"
        );
        let c_lbl2 = apply_step(
            &mut fix.doc,
            &fix.symbols,
            &mut circuit,
            &mut journal,
            &mut outline_cache,
            Command::SetText {
                item: ItemId::Label(fix.sig_label),
                field: TextField::Label,
                text: Arc::from("SIG"),
            },
        );
        assert!(
            !circuit
                .tier0_findings()
                .iter()
                .any(|f| f.id == "names.case"),
            "expected names.case finding to clear on restoring SIG"
        );

        // Step 5: Delete wire splitting net, then re-add wire merging net.
        let c_del_w = apply_step(
            &mut fix.doc,
            &fix.symbols,
            &mut circuit,
            &mut journal,
            &mut outline_cache,
            Command::Delete {
                items: vec![ItemId::Wire(active_branch)],
                with_wires: false,
            },
        );
        let wire_change = fix
            .doc
            .apply(Command::AddWires(vec![Wire {
                a: pt(0, 18),
                b: pt(0, 20),
            }]))
            .unwrap();
        active_branch = match wire_change.added[..] {
            [ItemId::Wire(id), ..] => id,
            ref other => panic!("expected AddedWire, got {other:?}"),
        };
        let (_, c_add_w) = measure(&guard, || {
            circuit.update(&fix.doc, &fix.symbols, &wire_change);
            journal.record(&circuit, &fix.doc, &wire_change);
            outline_cache.update(&circuit, &fix.doc, &fix.symbols, &wire_change);
        });

        // Step 6: Render after updates (including `since` across latest revision).
        let since_rev = fix.doc.revision().saturating_sub(1);
        let (_, c_render) = measure(&guard, || {
            match journal.since_with(since_rev, &mut since_scratch) {
                SinceView::Delta { events, .. } => assert!(!events.is_empty()),
                other => panic!("expected Delta, got {other:?}"),
            }
            for fmt in [Format::Lines, Format::Json] {
                out.clear();
                circuit
                    .render_since_with(
                        &journal,
                        SinceRequest {
                            revision: since_rev,
                            budget: RenderBudget::Bytes(4_096),
                            format: fmt,
                            cursor: None,
                        },
                        &mut render_scratch,
                        &mut out,
                    )
                    .unwrap();
            }
            for req in &requests {
                out.clear();
                let mut ctx = ViewContext::new(&circuit, &fix.doc, &fix.symbols)
                    .with_journal(&journal)
                    .with_outline_cache(&mut outline_cache)
                    .with_scratch(&mut render_scratch);
                Circuit::render_with_context(&mut ctx, req, &mut out).unwrap();
            }
        });

        let zero = AllocCounts {
            alloc: 0,
            realloc: 0,
            bytes: 0,
        };
        if cycle == 0 {
            let warm_total = c_move.total_calls()
                + c_undo.total_calls()
                + c_val1.total_calls()
                + c_des1.total_calls()
                + c_lbl1.total_calls()
                + c_render.total_calls();
            assert!(
                warm_total > 0,
                "negative control: initial warm-up pass must allocate"
            );
        } else {
            assert_eq!(c_move, zero, "cycle {cycle} move");
            assert_eq!(c_undo, zero, "cycle {cycle} undo");
            assert_eq!(c_val1, zero, "cycle {cycle} value fix");
            assert_eq!(c_val2, zero, "cycle {cycle} value unparsed");
            assert_eq!(c_des1, zero, "cycle {cycle} desig rename");
            assert_eq!(c_des2, zero, "cycle {cycle} desig restore");
            assert_eq!(c_lbl1, zero, "cycle {cycle} label rename");
            assert_eq!(c_lbl2, zero, "cycle {cycle} label restore");
            assert_eq!(c_del_w, zero, "cycle {cycle} wire delete");
            assert_eq!(c_add_w, zero, "cycle {cycle} wire add");
            assert_eq!(c_render, zero, "cycle {cycle} render after update");
        }
    }

    let final_since_rev = fix.doc.revision().saturating_sub(1);
    assert_scratch_byte_identical(
        &circuit,
        &fix,
        &journal,
        &mut outline_cache,
        &mut render_scratch,
        &requests,
        final_since_rev,
    );
}

fn collect_since_pages(
    circuit: &Circuit,
    journal: &Journal,
    revision: u64,
    budget: RenderBudget,
    format: Format,
    render_scratch: &mut RenderScratch,
) -> (Vec<String>, usize) {
    let mut rows = Vec::new();
    let mut pages = 0usize;
    let mut cursor: Option<String> = None;
    let mut out = Vec::new();
    loop {
        pages += 1;
        assert!(
            pages < 500,
            "pagination loop exceeded 500 pages (cursor={cursor:?})"
        );
        out.clear();
        let res = circuit
            .render_since_with(
                journal,
                SinceRequest {
                    revision,
                    budget,
                    format,
                    cursor: cursor.as_deref(),
                },
                render_scratch,
                &mut out,
            )
            .unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        match format {
            Format::Lines => {
                if let RenderBudget::Bytes(limit) = budget {
                    assert!(
                        res.bytes <= limit,
                        "budget overflow in lines: {} > {limit}",
                        res.bytes
                    );
                }
                let parsed = parse_lines(text).expect("valid lines/1");
                let mut next: Option<String> = None;
                for (raw, line) in text.split('\n').zip(parsed.iter()) {
                    match line {
                        ParsedLine::Elision { cursor: c, .. } => {
                            next = c.clone();
                        }
                        ParsedLine::Legend(_) | ParsedLine::Header { .. } => {}
                        _ => rows.push(raw.to_string()),
                    }
                }
                cursor = next;
            }
            Format::Json => {
                if let RenderBudget::Bytes(limit) = budget {
                    assert!(
                        res.bytes <= limit,
                        "budget overflow in json: {} > {limit}",
                        res.bytes
                    );
                }
                let doc_res: RenderedDocument =
                    serde_json::from_slice(&out).expect("valid RenderedDocument JSON");
                assert_eq!(doc_res.views.len(), 1);
                let view = &doc_res.views[0];
                if let Some(view_rows) = &view.rows {
                    for row in view_rows {
                        rows.push(serde_json::to_string(row).unwrap());
                    }
                }
                cursor = view.elided.as_ref().map(|e| e.next.clone());
            }
        }
        if cursor.is_none() {
            break;
        }
    }
    (rows, pages)
}

#[test]
fn ck8_oversized_journal_entry_alloc_eviction_and_next_ordinary_edit_zero_alloc() {
    let guard = lock_allocator();
    let symbols = SymbolLibrary::builtin();
    let sym_id = symbols.by_name("Resistor-IEEE-Standard").unwrap();
    let preserve = FollowPolicy::new(false, 10, false).unwrap();

    let mut local_pins = Vec::with_capacity(256);
    for px in 0..256i32 {
        local_pins.push(pt(px & 1, 0));
    }
    // W5.1: both pins land along the bus-facing edge, so neither bus cuts through the body.
    let local_bounds = Rect::new(pt(0, 0), pt(1, 2)).unwrap();

    let mut doc = Doc::new();
    let anchor = place_resistor(&mut doc, &symbols, pt(-360, -360), "R0", "10k");

    // Pre-lay 520 pairs of disjoint labeled horizontal bus wires within K1 bounds (`[-355..330]`):
    // bus A has wire `(x0-1, y)--(x0, y)` + `(x0, y)--(x0+1, y)` with label `A{idx}` at `(x0-1, y)`;
    // bus B has wire `(x0+3, y)--(x0+4, y)` + `(x0+4, y)--(x0+5, y)` with label `B{idx}` at `(x0+5, y)`.
    // Placing labels at non-pin wire endpoints keeps them anchored per WD9 when the 256-pin parts
    // move by `(3, 0)` between bus A and bus B, emitting `>= 266,240` `PinOnNet` facts
    // (`> JOURNAL_MAX_FACTS = 262,144`) with fixed PartIds.
    const PART_COUNT: i32 = 520;
    let mut bus_wires = Vec::with_capacity((PART_COUNT * 4) as usize);
    let mut label_cmds = Vec::with_capacity((PART_COUNT * 2) as usize);
    let mut part_cmds = Vec::with_capacity(PART_COUNT as usize);
    for idx in 0..PART_COUNT {
        let x0 = -350 + (idx % 85) * 8;
        let y = -345 + (idx / 85) * 5;
        bus_wires.push(Wire {
            a: pt(x0 - 1, y),
            b: pt(x0, y),
        });
        bus_wires.push(Wire {
            a: pt(x0, y),
            b: pt(x0 + 1, y),
        });
        bus_wires.push(Wire {
            a: pt(x0 + 3, y),
            b: pt(x0 + 4, y),
        });
        bus_wires.push(Wire {
            a: pt(x0 + 4, y),
            b: pt(x0 + 5, y),
        });
        label_cmds.push(Command::AddLabel(Label {
            at: pt(x0 - 1, y),
            text: Arc::from(format!("A{idx}")),
        }));
        label_cmds.push(Command::AddLabel(Label {
            at: pt(x0 + 5, y),
            text: Arc::from(format!("B{idx}")),
        }));
        part_cmds.push(Command::PlacePart {
            part: Part {
                symbol: sym_id,
                at: pt(x0, y),
                orient: Orient::IDENTITY,
                designator: Arc::from(format!("U{}", idx + 1)),
                value: Arc::from("10k"),
            },
            local_pins: local_pins.clone(),
            local_bounds,
            def: PlaceDef::Unmodelled,
            params: Params::new(),
        });
    }
    doc.apply(Command::AddWires(bus_wires)).unwrap();
    doc.apply(Command::Batch(label_cmds)).unwrap();
    let c_setup = doc.apply(Command::Batch(part_cmds)).unwrap();
    let moved_items = c_setup.added;
    assert_eq!(moved_items.len(), PART_COUNT as usize);

    // Negative control: initial build allocates (> 0).
    let ((mut circuit, mut journal, mut outline_cache), init_counts) = measure(&guard, || {
        let c = Circuit::build(&doc, &symbols);
        let j = Journal::open(&c, &doc);
        let o = OutlineCache::build(&c, &doc, &symbols);
        (c, j, o)
    });
    assert!(init_counts.total_calls() > 0 && init_counts.bytes > 0);

    // Warm up table & scratch capacities by running the oversized Move (+3, 0) and (-3, 0) once,
    // then cycling ordinary edits so the ring has non-empty prior history (`base_revision < current`).
    let c_warm_big = doc
        .apply(Command::Move {
            follow: preserve,
            items: moved_items.clone(),
            delta: pt(3, 0),
        })
        .unwrap();
    circuit.update(&doc, &symbols, &c_warm_big);
    journal.record(&circuit, &doc, &c_warm_big);
    outline_cache.update(&circuit, &doc, &symbols, &c_warm_big);

    let c_warm_back = doc
        .apply(Command::Move {
            follow: preserve,
            items: moved_items.clone(),
            delta: pt(-3, 0),
        })
        .unwrap();
    circuit.update(&doc, &symbols, &c_warm_back);
    journal.record(&circuit, &doc, &c_warm_back);
    outline_cache.update(&circuit, &doc, &symbols, &c_warm_back);

    let mut render_scratch = RenderScratch::new();
    let mut out = Vec::new();
    let warm_ord_base = doc.revision();
    for val in ["22k", "10k", "33k", "10k"] {
        let c_ord = doc
            .apply(Command::SetText {
                item: ItemId::Part(anchor),
                field: TextField::Value,
                text: Arc::from(val),
            })
            .unwrap();
        circuit.update(&doc, &symbols, &c_ord);
        journal.record(&circuit, &doc, &c_ord);
        outline_cache.update(&circuit, &doc, &symbols, &c_ord);
    }
    out.clear();
    circuit
        .render_since_with(
            &journal,
            SinceRequest {
                revision: warm_ord_base,
                budget: RenderBudget::Bytes(4_096),
                format: Format::Lines,
                cursor: None,
            },
            &mut render_scratch,
            &mut out,
        )
        .unwrap();
    let rev_before_oversized = doc.revision();
    let old_rev_to_evict = rev_before_oversized - 2;

    // Now apply the oversized `> 262,144`-fact Move (`520 * 256 * 2 = 266,240` pin-on-net facts).
    let c_big = doc
        .apply(Command::Move {
            follow: preserve,
            items: moved_items,
            delta: pt(3, 0),
        })
        .unwrap();
    let (_, update_over_counts) = measure(&guard, || {
        circuit.update(&doc, &symbols, &c_big);
    });
    assert_eq!(
        update_over_counts,
        AllocCounts {
            alloc: 0,
            realloc: 0,
            bytes: 0,
        },
        "CK8: Circuit::update for warm oversized move must stay zero-alloc"
    );

    let oversized_before = journal.churn().oversized_entries;
    let (_, journal_over_counts) = measure(&guard, || {
        journal.record(&circuit, &doc, &c_big);
    });
    assert_eq!(
        journal.churn().oversized_entries,
        oversized_before + 1,
        "CK8: oversized edit must increment oversized_entries"
    );
    assert_eq!(
        journal.base_revision(),
        rev_before_oversized,
        "CK8: oversized entry must evict all prior ring entries and set base_revision"
    );
    assert!(
        journal_over_counts.alloc > 0 && journal_over_counts.realloc == 0,
        "CK8: only oversized entry storage should allocate (got {journal_over_counts:?})"
    );
    let mut check_scratch = SinceScratch::new();
    let expected_facts = match journal.since_with(rev_before_oversized, &mut check_scratch) {
        SinceView::Delta { facts, .. } => {
            assert!(
                facts.len() > JOURNAL_MAX_FACTS,
                "CK8 requires > {JOURNAL_MAX_FACTS} facts, got {}",
                facts.len()
            );
            facts.len()
        }
        other => panic!("expected Delta for oversized entry, got {other:?}"),
    };
    let expected_bytes = expected_facts * std::mem::size_of::<omnia_circuit::SignedFact>();
    assert_eq!(
        journal_over_counts.alloc, 1,
        "CK8: expected exactly 1 Vec allocation for oversized storage, got {journal_over_counts:?}"
    );
    assert_eq!(
        journal_over_counts.bytes, expected_bytes,
        "CK8: expected exact oversized Vec byte size {expected_bytes}, got {journal_over_counts:?}"
    );

    // Eviction check: querying an older revision returns Truncated at `rev_before_oversized`.
    for fmt in [Format::Lines, Format::Json] {
        out.clear();
        circuit
            .render_since_with(
                &journal,
                SinceRequest {
                    revision: old_rev_to_evict,
                    budget: RenderBudget::Bytes(4_096),
                    format: fmt,
                    cursor: None,
                },
                &mut render_scratch,
                &mut out,
            )
            .unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        assert!(
            text.contains(&format!("history truncated at {rev_before_oversized}")),
            "expected truncation at {rev_before_oversized} in {fmt:?}:\n{text}"
        );
    }

    // Lossless paging check across `Format::Lines` and `Format::Json` for the oversized entry.
    let (unb_lines, _) = collect_since_pages(
        &circuit,
        &journal,
        rev_before_oversized,
        RenderBudget::Unlimited,
        Format::Lines,
        &mut render_scratch,
    );
    let (paged_lines, l_pages) = collect_since_pages(
        &circuit,
        &journal,
        rev_before_oversized,
        RenderBudget::Bytes(4_096),
        Format::Lines,
        &mut render_scratch,
    );
    assert!(l_pages >= 4, "expected >= 4 lines pages, got {l_pages}");
    assert!(!paged_lines.is_empty());
    assert_eq!(paged_lines, unb_lines);

    let (unb_json, _) = collect_since_pages(
        &circuit,
        &journal,
        rev_before_oversized,
        RenderBudget::Unlimited,
        Format::Json,
        &mut render_scratch,
    );
    let (paged_json, j_pages) = collect_since_pages(
        &circuit,
        &journal,
        rev_before_oversized,
        RenderBudget::Bytes(4_096),
        Format::Json,
        &mut render_scratch,
    );
    assert!(j_pages >= 4, "expected >= 4 json pages, got {j_pages}");
    assert!(!paged_json.is_empty());
    assert_eq!(paged_json, unb_json);

    // Next ordinary edit evicts the oversized entry (`base_revision` advances to `oversized_rev`)
    // and runs with zero heap allocations (`alloc == 0 && realloc == 0`)!
    let oversized_rev = doc.revision();
    let evicted_before = journal.churn().evicted_entries;

    let c_next_1 = doc
        .apply(Command::SetText {
            item: ItemId::Part(anchor),
            field: TextField::Value,
            text: Arc::from("22k"),
        })
        .unwrap();
    let (_, next_ord_counts_1) = measure(&guard, || {
        circuit.update(&doc, &symbols, &c_next_1);
        journal.record(&circuit, &doc, &c_next_1);
        outline_cache.update(&circuit, &doc, &symbols, &c_next_1);
    });
    assert_eq!(journal.base_revision(), oversized_rev);
    assert!(journal.churn().evicted_entries > evicted_before);
    assert_eq!(
        next_ord_counts_1,
        AllocCounts {
            alloc: 0,
            realloc: 0,
            bytes: 0,
        },
        "CK8: next ordinary edit after oversized entry must allocate 0 bytes"
    );

    let c_next_2 = doc
        .apply(Command::SetText {
            item: ItemId::Part(anchor),
            field: TextField::Value,
            text: Arc::from("10k"),
        })
        .unwrap();
    let (_, next_ord_counts_2) = measure(&guard, || {
        circuit.update(&doc, &symbols, &c_next_2);
        journal.record(&circuit, &doc, &c_next_2);
        outline_cache.update(&circuit, &doc, &symbols, &c_next_2);
        out.clear();
        circuit
            .render_since_with(
                &journal,
                SinceRequest {
                    revision: oversized_rev,
                    budget: RenderBudget::Bytes(4_096),
                    format: Format::Lines,
                    cursor: None,
                },
                &mut render_scratch,
                &mut out,
            )
            .unwrap();
        assert!(!out.is_empty());
    });
    assert_eq!(
        next_ord_counts_2,
        AllocCounts {
            alloc: 0,
            realloc: 0,
            bytes: 0,
        },
        "CK8: post-oversized ordinary edits and warm render must stay zero-alloc"
    );

    let res = circuit.render_since_with(
        &journal,
        SinceRequest {
            revision: doc.revision() + 10,
            budget: RenderBudget::Bytes(4_096),
            format: Format::Lines,
            cursor: None,
        },
        &mut render_scratch,
        &mut out,
    );
    assert!(matches!(res, Err(ViewError::UnknownRevision { .. })));
}

#[test]
fn counting_alloc_isolates_measuring_thread_and_detects_local_allocs() {
    let guard = lock_allocator();

    // (a) A real heap allocation on the measuring thread inside `measure(...)` is recorded.
    let (_, local_counts) = measure(&guard, || {
        let mut v = Vec::<u8>::with_capacity(64);
        v.resize(256, 0xAB);
        std::hint::black_box(v);
    });
    assert!(
        local_counts.alloc >= 1 && local_counts.bytes > 0,
        "measuring-thread allocation must be recorded, got {local_counts:?}"
    );

    // (b) Concurrent heap allocations on a background thread during `measure(...)` (simulating
    // libtest's 60s slow-test warning thread) must not pollute the measuring thread's counts.
    let bg_started = Arc::new(AtomicBool::new(false));
    let measure_entered = Arc::new(AtomicBool::new(false));
    let bg_done = Arc::new(AtomicBool::new(false));

    let bg_started_t = Arc::clone(&bg_started);
    let measure_entered_t = Arc::clone(&measure_entered);
    let bg_done_t = Arc::clone(&bg_done);

    let handle = std::thread::spawn(move || {
        bg_started_t.store(true, Ordering::Release);
        while !measure_entered_t.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        let mut v = vec![0u8; 128];
        v.resize(4096, 1);
        let msg = format!("test ... has been running for over 60 seconds: {}", v.len());
        std::hint::black_box((v, msg));
        bg_done_t.store(true, Ordering::Release);
    });

    while !bg_started.load(Ordering::Acquire) {
        std::thread::yield_now();
    }

    let (_, isolated_counts) = measure(&guard, || {
        measure_entered.store(true, Ordering::Release);
        while !bg_done.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
    });

    handle.join().unwrap();

    assert_eq!(
        isolated_counts,
        AllocCounts {
            alloc: 0,
            realloc: 0,
            bytes: 0,
        },
        "background-thread allocations must not pollute measuring-thread counts"
    );
}

#[test]
fn cinv6_first_edit_removing_finding_before_read_warms_pool_for_zero_alloc_updates() {
    let guard = lock_allocator();
    let symbols = SymbolLibrary::builtin();

    // Case 1: single-handle finding (`value.unparsed`) removed as the very first edit before any
    // `tier0_findings()` read, then restored.
    {
        let mut fix = build_fixture();
        let mut circuit = Circuit::build(&fix.doc, &fix.symbols);

        let ch_clear = fix
            .doc
            .apply(Command::SetText {
                item: ItemId::Part(fix.r3),
                field: TextField::Value,
                text: Arc::from("22k"),
            })
            .unwrap();
        // Negative control (`CINV6`): cold first finding-mutating edit allocates.
        let (_, warm_counts) = measure(&guard, || {
            circuit.update(&fix.doc, &fix.symbols, &ch_clear);
        });
        assert!(
            warm_counts.total_calls() > 0 && warm_counts.bytes > 0,
            "negative control: cold first removal edit must allocate"
        );
        let ch_restore = fix
            .doc
            .apply(Command::SetText {
                item: ItemId::Part(fix.r3),
                field: TextField::Value,
                text: Arc::from("not_a_value"),
            })
            .unwrap();
        circuit.update(&fix.doc, &fix.symbols, &ch_restore);

        let ch_clear2 = fix
            .doc
            .apply(Command::SetText {
                item: ItemId::Part(fix.r3),
                field: TextField::Value,
                text: Arc::from("22k"),
            })
            .unwrap();
        let (_, c_clear) = measure(&guard, || {
            circuit.update(&fix.doc, &fix.symbols, &ch_clear2);
        });
        assert_eq!(
            c_clear,
            AllocCounts {
                alloc: 0,
                realloc: 0,
                bytes: 0,
            },
            "CINV6/CB9: removing value.unparsed after removal-first warm-up must not allocate"
        );
        let ch_restore2 = fix
            .doc
            .apply(Command::SetText {
                item: ItemId::Part(fix.r3),
                field: TextField::Value,
                text: Arc::from("not_a_value"),
            })
            .unwrap();
        let (_, c_restore) = measure(&guard, || {
            circuit.update(&fix.doc, &fix.symbols, &ch_restore2);
        });
        assert_eq!(
            c_restore,
            AllocCounts {
                alloc: 0,
                realloc: 0,
                bytes: 0,
            },
            "CINV6/CB9: restoring value.unparsed after removal-first warm-up must not allocate"
        );
    }

    // Case 2: fresh circuit with a 5-member `designator.duplicate` group cleared via batch rename
    // as the very first edit before any `tier0_findings()` read, then restored via undo.
    {
        let mut doc = Doc::new();
        let r_sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
        let mut dup_parts = Vec::new();
        for i in 0..5 {
            let ch = doc
                .apply(symbols.place_command(
                    r_sym,
                    pt(i * 10, 0),
                    Orient::IDENTITY,
                    Arc::from("R9"),
                    Arc::from("10k"),
                ))
                .unwrap();
            let ItemId::Part(pid) = ch.added[0] else {
                panic!("expected part");
            };
            dup_parts.push(pid);
        }
        let mut circuit = Circuit::build(&doc, &symbols);

        let clear_batch = || {
            Command::Batch(
                dup_parts
                    .iter()
                    .enumerate()
                    .map(|(i, &pid)| Command::SetText {
                        item: ItemId::Part(pid),
                        field: TextField::Designator,
                        text: Arc::from(format!("R{}", 100 + i)),
                    })
                    .collect(),
            )
        };
        let ch_clear = doc.apply(clear_batch()).unwrap();
        let (_, warm_counts) = measure(&guard, || {
            circuit.update(&doc, &symbols, &ch_clear);
        });
        assert!(
            warm_counts.total_calls() > 0 && warm_counts.bytes > 0,
            "negative control: cold first 5-member duplicate removal must allocate"
        );
        let ch_restore = doc.undo().unwrap();
        circuit.update(&doc, &symbols, &ch_restore);

        let ch_clear2 = doc.apply(clear_batch()).unwrap();
        let (_, c_clear) = measure(&guard, || {
            circuit.update(&doc, &symbols, &ch_clear2);
        });
        assert_eq!(
            c_clear,
            AllocCounts {
                alloc: 0,
                realloc: 0,
                bytes: 0,
            },
            "CINV6/CB9: clearing 5-member designator.duplicate after warm-up must not allocate"
        );
        let ch_restore2 = doc.undo().unwrap();
        let (_, c_restore) = measure(&guard, || {
            circuit.update(&doc, &symbols, &ch_restore2);
        });
        assert_eq!(
            c_restore,
            AllocCounts {
                alloc: 0,
                realloc: 0,
                bytes: 0,
            },
            "CINV6/CB9: restoring 5-member designator.duplicate after warm-up must not allocate"
        );
    }

    // Case 3: fresh circuit with a long (>32 byte) labelled-net `net.single_pin` handle removed
    // as the very first edit (wiring a second resistor pin onto the net) before any read.
    {
        let mut doc = Doc::new();
        let r_sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
        let ch_a = doc
            .apply(symbols.place_command(
                r_sym,
                pt(0, 0),
                Orient::IDENTITY,
                Arc::from("R1"),
                Arc::from("10k"),
            ))
            .unwrap();
        let ItemId::Part(ra) = ch_a.added[0] else {
            panic!("expected part");
        };
        let ch_b = doc
            .apply(symbols.place_command(
                r_sym,
                pt(0, 10),
                Orient::IDENTITY,
                Arc::from("R2"),
                Arc::from("10k"),
            ))
            .unwrap();
        let ItemId::Part(rb) = ch_b.added[0] else {
            panic!("expected part");
        };
        let pin_a = doc.pins(ra).unwrap()[0];
        let pin_b = doc.pins(rb).unwrap()[0];
        doc.apply(Command::AddLabel(omnia_doc::Label {
            at: pin_a,
            text: Arc::from("LONG_LABEL_NAME_EXCEEDING_THIRTY_TWO_BYTES_FOR_POOL_TEST"),
        }))
        .unwrap();
        let mut circuit = Circuit::build(&doc, &symbols);

        let wire_cmd = || Command::AddWires(vec![Wire { a: pin_a, b: pin_b }]);
        let ch_connect = doc.apply(wire_cmd()).unwrap();
        let (_, warm_counts) = measure(&guard, || {
            circuit.update(&doc, &symbols, &ch_connect);
        });
        assert!(
            warm_counts.total_calls() > 0 && warm_counts.bytes > 0,
            "negative control: cold first long-handle net.single_pin removal must allocate"
        );
        let ch_disconnect = doc.undo().unwrap();
        circuit.update(&doc, &symbols, &ch_disconnect);

        let ch_connect2 = doc.apply(wire_cmd()).unwrap();
        let (_, c_connect) = measure(&guard, || {
            circuit.update(&doc, &symbols, &ch_connect2);
        });
        assert_eq!(
            c_connect,
            AllocCounts {
                alloc: 0,
                realloc: 0,
                bytes: 0,
            },
            "CINV6/CB9: removing long-handle net.single_pin after warm-up must not allocate"
        );
        let ch_disconnect2 = doc.undo().unwrap();
        let (_, c_disconnect) = measure(&guard, || {
            circuit.update(&doc, &symbols, &ch_disconnect2);
        });
        assert_eq!(
            c_disconnect,
            AllocCounts {
                alloc: 0,
                realloc: 0,
                bytes: 0,
            },
            "CINV6/CB9: restoring long-handle net.single_pin after warm-up must not allocate"
        );
    }

    // Case 4: grounded, finding-free legacy unmodelled resistor circuit alternating "10k"/"22k"
    // before any `tier0_findings()` read must stay zero-alloc once both values are warm (`CB9`).
    {
        let mut doc = Doc::new();
        let r_sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
        let gnd_sym = symbols.by_name("Ground-COM-General").unwrap();
        let ch1 = doc
            .apply(symbols.place_command(
                r_sym,
                pt(0, 0),
                Orient::IDENTITY,
                Arc::from("R1"),
                Arc::from("10k"),
            ))
            .unwrap();
        let ItemId::Part(r1) = ch1.added[0] else {
            panic!("expected part");
        };
        let ch2 = doc
            .apply(symbols.place_command(
                r_sym,
                pt(0, 6),
                Orient::IDENTITY,
                Arc::from("R2"),
                Arc::from("10k"),
            ))
            .unwrap();
        let ItemId::Part(r2) = ch2.added[0] else {
            panic!("expected part");
        };
        let ch_g = doc
            .apply(symbols.place_command(
                gnd_sym,
                pt(10, 0),
                Orient::IDENTITY,
                Arc::from("GND1"),
                Arc::from(""),
            ))
            .unwrap();
        let ItemId::Part(gnd) = ch_g.added[0] else {
            panic!("expected part");
        };
        let r1_p0 = doc.pins(r1).unwrap()[0];
        let r1_p1 = doc.pins(r1).unwrap()[1];
        let r2_p0 = doc.pins(r2).unwrap()[0];
        let r2_p1 = doc.pins(r2).unwrap()[1];
        let gnd_p = doc.pins(gnd).unwrap()[0];
        doc.apply(Command::AddWires(vec![
            Wire { a: r1_p0, b: r2_p0 },
            Wire { a: r1_p1, b: r2_p1 },
            Wire { a: r1_p1, b: gnd_p },
        ]))
        .unwrap();
        let mut circuit = Circuit::build(&doc, &symbols);

        // Warm-up: alternate 10k -> 22k -> 10k (negative control on first cold 22k).
        let ch_warm1 = doc
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Value,
                text: Arc::from("22k"),
            })
            .unwrap();
        let (_, warm_counts) = measure(&guard, || {
            circuit.update(&doc, &symbols, &ch_warm1);
        });
        assert!(
            warm_counts.total_calls() > 0 && warm_counts.bytes > 0,
            "negative control: cold first value edit on unmodelled resistor must allocate"
        );
        let ch_warm2 = doc
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Value,
                text: Arc::from("10k"),
            })
            .unwrap();
        circuit.update(&doc, &symbols, &ch_warm2);

        // Measured pass: alternating warm "22k" / "10k" must not allocate.
        for val in ["22k", "10k"] {
            let ch = doc
                .apply(Command::SetText {
                    item: ItemId::Part(r1),
                    field: TextField::Value,
                    text: Arc::from(val),
                })
                .unwrap();
            let (_, counts) = measure(&guard, || {
                circuit.update(&doc, &symbols, &ch);
            });
            assert_eq!(
                counts,
                AllocCounts {
                    alloc: 0,
                    realloc: 0,
                    bytes: 0,
                },
                "CINV6/CB9: warm value edit {val} on finding-free legacy circuit must not allocate"
            );
        }
    }
}

/// C3.1 / CINV6 / CB9: Warm incremental updates and view renders allocate zero heap memory with
/// embedded roles, named pins, Tier 1 finding toggles (`input.undriven`, `output.conflict`,
/// `pin.no_connect_wired` incl. 1-pin dangling wire), and `SetParam` edits on modelled parts.
#[test]
fn c3_1_warm_tier1_findings_roles_and_pin_names_zero_allocs() {
    let guard = lock_allocator();
    let symbols = SymbolLibrary::builtin();
    let opamp_sym = symbols.by_name("IC-COM-OpAmp").unwrap();

    let opamp_def = Arc::new(EmbeddedPartDef {
        source_id: Arc::from("alloc:opamp"),
        content_hash: Some([0x55; 32]),
        name: Arc::from("AllocOpamp"),
        category: Arc::from("Test"),
        description: Arc::from("Alloc test opamp"),
        designator_prefix: Arc::from("U"),
        symbol: opamp_sym,
        local_pins: vec![pt(0, 0), pt(0, 2), pt(0, 4), pt(0, 6)],
        local_bounds: Rect::new(pt(-1, -1), pt(1, 7)).unwrap(),
        pins: vec![
            EmbeddedPin {
                number: Arc::from("3"),
                name: Arc::from("IN+"),
                role: PinRole::Input,
            },
            EmbeddedPin {
                number: Arc::from("1"),
                name: Arc::from("OUT"),
                role: PinRole::Output,
            },
            EmbeddedPin {
                number: Arc::from("5"),
                name: Arc::from("V+"),
                role: PinRole::Power,
            },
            EmbeddedPin {
                number: Arc::from("6"),
                name: Arc::from("NC"),
                role: PinRole::NoConnect,
            },
        ],
        params: vec![EmbeddedParamSpec {
            name: Arc::from("variant_note"),
            label: Arc::from("Model"),
            kind: ParamKind::Text,
            default: ParamValue::Text(Arc::from("M1")),
            optional: false,
        }],
        primary_param: Some(Arc::from("variant_note")),
        sim: EmbeddedSimBinding::None,
    });
    let drv_def = Arc::new(EmbeddedPartDef {
        source_id: Arc::from("alloc:drv"),
        content_hash: Some([0x56; 32]),
        name: Arc::from("AllocDriver"),
        category: Arc::from("Test"),
        description: Arc::from("Alloc test driver"),
        designator_prefix: Arc::from("U"),
        symbol: opamp_sym,
        local_pins: vec![pt(0, 0), pt(0, 2)],
        local_bounds: Rect::new(pt(-1, -1), pt(1, 3)).unwrap(),
        pins: vec![
            EmbeddedPin {
                number: Arc::from("1"),
                name: Arc::from("Y1"),
                role: PinRole::Output,
            },
            EmbeddedPin {
                number: Arc::from("2"),
                name: Arc::from("Y2"),
                role: PinRole::Output,
            },
        ],
        params: vec![],
        primary_param: None,
        sim: EmbeddedSimBinding::None,
    });

    let mut doc = Doc::new();
    let [ItemId::Part(u1)] = doc
        .apply(Command::PlacePart {
            part: Part {
                symbol: opamp_sym,
                at: pt(0, 0),
                orient: Orient::IDENTITY,
                designator: Arc::from("U1"),
                value: Arc::from("M1"),
            },
            local_pins: opamp_def.local_pins.clone(),
            local_bounds: opamp_def.local_bounds,
            def: PlaceDef::Embed(opamp_def.clone()),
            params: Params::new(),
        })
        .unwrap()
        .added[..]
    else {
        panic!();
    };
    let [ItemId::Part(u2)] = doc
        .apply(Command::PlacePart {
            part: Part {
                symbol: opamp_sym,
                at: pt(10, 0),
                orient: Orient::IDENTITY,
                designator: Arc::from("U2"),
                value: Arc::from("D1"),
            },
            local_pins: drv_def.local_pins.clone(),
            local_bounds: drv_def.local_bounds,
            def: PlaceDef::Embed(drv_def),
            params: Params::new(),
        })
        .unwrap()
        .added[..]
    else {
        panic!();
    };
    let gnd_sym = symbols.by_name("Ground-COM-General").unwrap();
    doc.apply(symbols.place_command(
        gnd_sym,
        pt(20, 0),
        Orient::IDENTITY,
        Arc::from(""),
        Arc::from(""),
    ))
    .unwrap();

    let u1_pins = doc.pins(u1).unwrap().to_vec();
    let u2_pins = doc.pins(u2).unwrap().to_vec();

    let mut circuit = Circuit::build(&doc, &symbols);
    let mut journal = Journal::open(&circuit, &doc);
    let mut outline_cache = OutlineCache::build(&circuit, &doc, &symbols);
    let mut render_scratch = RenderScratch::new();
    let mut out = Vec::with_capacity(8_192);

    let requests = [
        ViewRequest {
            views: vec![ViewSpec::Outline { limit: None }],
            budget: RenderBudget::Bytes(4_096),
            format: Format::Lines,
        },
        ViewRequest {
            views: vec![ViewSpec::Outline { limit: None }],
            budget: RenderBudget::Bytes(4_096),
            format: Format::Json,
        },
        ViewRequest {
            views: vec![ViewSpec::Focus {
                at: "U1".to_owned(),
                depth: Some(1),
            }],
            budget: RenderBudget::Bytes(4_096),
            format: Format::Lines,
        },
        ViewRequest {
            views: vec![ViewSpec::Findings {
                tier: None,
                handle: None,
            }],
            budget: RenderBudget::Bytes(4_096),
            format: Format::Lines,
        },
    ];

    let apply_measured = |doc: &mut Doc,
                          circuit: &mut Circuit,
                          journal: &mut Journal,
                          outline_cache: &mut OutlineCache,
                          cmd: Command|
     -> (AllocCounts, Vec<ItemId>) {
        let ch = doc.apply(cmd).unwrap();
        let (_, counts) = measure(&guard, || {
            circuit.update(doc, &symbols, &ch);
            journal.record(circuit, doc, &ch);
            outline_cache.update(circuit, doc, &symbols, &ch);
            assert!(circuit.bindings(doc).is_ok());
        });
        (counts, ch.added)
    };

    let zero = AllocCounts {
        alloc: 0,
        realloc: 0,
        bytes: 0,
    };

    // Cycles 0..2 warm both Tier 1 finding pools and net-slot free-list orderings; cycles
    // 2..4 verify zero heap allocations (`CINV6`, `CB9`).
    for cycle in 0..4 {
        // Drive IN+ then undo -> toggles `input.undriven`.
        let (c_drv, _) = apply_measured(
            &mut doc,
            &mut circuit,
            &mut journal,
            &mut outline_cache,
            Command::AddWires(vec![Wire {
                a: u1_pins[0],
                b: u2_pins[0],
            }]),
        );
        let u1_ch = doc.undo().unwrap();
        let (_, c_undrv) = measure(&guard, || {
            circuit.update(&doc, &symbols, &u1_ch);
            journal.record(&circuit, &doc, &u1_ch);
            outline_cache.update(&circuit, &doc, &symbols, &u1_ch);
        });

        // Short OUT + Y2 then undo -> toggles `output.conflict`.
        let (c_conf, _) = apply_measured(
            &mut doc,
            &mut circuit,
            &mut journal,
            &mut outline_cache,
            Command::AddWires(vec![Wire {
                a: u1_pins[1],
                b: u2_pins[1],
            }]),
        );
        let u2_ch = doc.undo().unwrap();
        let (_, c_unconf) = measure(&guard, || {
            circuit.update(&doc, &symbols, &u2_ch);
            journal.record(&circuit, &doc, &u2_ch);
            outline_cache.update(&circuit, &doc, &symbols, &u2_ch);
        });

        // Dangling wire on 1-pin NC then undo -> toggles `pin.no_connect_wired`.
        let (c_nc, _) = apply_measured(
            &mut doc,
            &mut circuit,
            &mut journal,
            &mut outline_cache,
            Command::AddWires(vec![Wire {
                a: u1_pins[3],
                b: pt(2, 6),
            }]),
        );
        let u3_ch = doc.undo().unwrap();
        let (_, c_unnc) = measure(&guard, || {
            circuit.update(&doc, &symbols, &u3_ch);
            journal.record(&circuit, &doc, &u3_ch);
            outline_cache.update(&circuit, &doc, &symbols, &u3_ch);
        });

        // `SetParam` alternating on modelled part ("M2" / "M1") updating effective value.
        let val = if cycle % 2 == 0 { "M2" } else { "M1" };
        let (c_param, _) = apply_measured(
            &mut doc,
            &mut circuit,
            &mut journal,
            &mut outline_cache,
            Command::SetParam {
                part: u1,
                name: Arc::from("variant_note"),
                value: Some(ParamValue::Text(Arc::from(val))),
            },
        );
        let _ = apply_measured(
            &mut doc,
            &mut circuit,
            &mut journal,
            &mut outline_cache,
            Command::SetParam {
                part: u1,
                name: Arc::from("variant_note"),
                value: Some(ParamValue::Text(Arc::from(if val == "M2" {
                    "M1"
                } else {
                    "M2"
                }))),
            },
        );

        let (_, c_render) = measure(&guard, || {
            for req in &requests {
                out.clear();
                let mut ctx = ViewContext::new(&circuit, &doc, &symbols)
                    .with_journal(&journal)
                    .with_outline_cache(&mut outline_cache)
                    .with_scratch(&mut render_scratch);
                Circuit::render_with_context(&mut ctx, req, &mut out).unwrap();
            }
        });

        if cycle == 0 {
            let warm_total = c_drv.total_calls()
                + c_conf.total_calls()
                + c_nc.total_calls()
                + c_param.total_calls()
                + c_render.total_calls();
            assert!(warm_total > 0, "negative control: pass 0 must warm buffers");
        } else if cycle >= 2 {
            assert_eq!(c_drv, zero, "cycle {cycle} drive IN+");
            assert_eq!(c_undrv, zero, "cycle {cycle} undo IN+");
            assert_eq!(c_conf, zero, "cycle {cycle} output conflict");
            assert_eq!(c_unconf, zero, "cycle {cycle} undo conflict");
            assert_eq!(c_nc, zero, "cycle {cycle} NC wire");
            assert_eq!(c_unnc, zero, "cycle {cycle} undo NC wire");
            assert_eq!(c_param, zero, "cycle {cycle} modelled SetParam");
            assert_eq!(c_render, zero, "cycle {cycle} views render");
        }
    }
}
