//! Warm-path zero-allocation proof for `C5.1` snapshots (`CINV6`, `CB9`, section 11.3).
//!
//! Proves that:
//! 1. The thread-local counting allocator detects real heap allocations (negative control).
//! 2. Warm `SnapshotStore::update` after `Doc::apply` performs zero heap allocations (`alloc == 0`,
//!    `realloc == 0`) — even while a reader holds a previously published `CircuitSnapshot` — because
//!    snapshot publication never happens inside `apply` or `update`.
//! 3. Repeated `SnapshotReader::snapshot` calls at the same revision and `SnapshotReader::latest`
//!    calls perform zero heap allocations.
//! 4. Lazy publication occurs only on the first read after a revision move, replacing only dirty
//!    `4,096`-row chunks.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::{Arc, Mutex, MutexGuard};

use omnia_circuit::{Circuit, CircuitSnapshot, SNAPSHOT_CHUNK_ROWS, SnapshotStore};
use omnia_doc::prefs::FollowPolicy;
use omnia_doc::{
    Command, Doc, ItemId, Label, Orient, Params, Part, PartId, PlaceDef, Pt, Rect, TextField, Wire,
    WireId,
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

// SAFETY: forwards unchanged to `System` and updates only const-initialized thread-local counters.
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
    let active = ActiveGuard;
    let out = f();
    drop(active);
    let counts = AllocCounts {
        alloc: ALLOC_CALLS.with(Cell::get),
        realloc: REALLOC_CALLS.with(Cell::get),
        bytes: ALLOC_BYTES.with(Cell::get),
    };
    (out, counts)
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

#[test]
fn cinv6_snapshot_store_update_and_cached_reads_zero_allocs() {
    let guard = lock_allocator();

    // Negative control (CINV6): the allocator hook must count real heap allocations.
    let (_neg, neg_counts) = measure(&guard, || {
        let mut v = Vec::with_capacity(64);
        v.push(1u64);
        v
    });
    assert!(
        neg_counts.alloc > 0 && neg_counts.bytes >= 64 * std::mem::size_of::<u64>(),
        "CINV6 negative control must observe heap allocation, got {neg_counts:?}"
    );

    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    let r1 = place_resistor(&mut doc, &symbols, pt(0, 0), "R1", "1k");
    let r2 = place_resistor(&mut doc, &symbols, pt(10, 0), "R2", "2k");
    let r3 = place_resistor(&mut doc, &symbols, pt(20, 0), "R3", "3k");
    let p_r1_2 = doc.pins(r1).unwrap()[1];
    let p_r2_1 = doc.pins(r2).unwrap()[0];
    let p_r2_2 = doc.pins(r2).unwrap()[1];
    let p_r3_1 = doc.pins(r3).unwrap()[0];
    let w12 = add_wire(&mut doc, p_r1_2, p_r2_1);
    doc.apply(Command::AddLabel(Label {
        at: doc.pins(r1).unwrap()[0],
        text: Arc::from("0"),
    }))
    .unwrap();
    doc.apply(Command::AddLabel(Label {
        at: p_r1_2,
        text: Arc::from("SIG"),
    }))
    .unwrap();

    let store = SnapshotStore::build(&doc, &symbols);
    let reader = store.reader();
    let preserve = FollowPolicy::new(false, 10, false).unwrap();
    let mut active_wire = w12;

    // Pass 0 warms the fixed edit/publish cycle (matching `alloc_circuit.rs`'s `CINV6` warm
    // definition); passes 1..4 prove zero heap allocations on every `SnapshotStore::update`,
    // same-revision `SnapshotReader::snapshot`, and `SnapshotReader::latest` (`CINV6`, `CB9`).
    for cycle in 0..4usize {
        let held_snap: CircuitSnapshot = reader.snapshot();
        assert_eq!(held_snap.revision(), doc.revision());

        // Repeated same-revision reads and `latest()` must perform zero heap allocations.
        let (same_snap, read_counts) = measure(&guard, || reader.snapshot());
        assert_eq!(
            read_counts.total_calls(),
            0,
            "cycle {cycle}: same-revision SnapshotReader::snapshot allocated: {read_counts:?}"
        );
        assert!(same_snap.ptr_eq(&held_snap));

        let (latest_snap, latest_counts) = measure(&guard, || reader.latest());
        assert_eq!(
            latest_counts.total_calls(),
            0,
            "cycle {cycle}: SnapshotReader::latest allocated: {latest_counts:?}"
        );
        assert!(latest_snap.unwrap().ptr_eq(&held_snap));

        // 1. Move part + undo (without publishing inside update).
        let c1 = doc
            .apply(Command::Move {
                follow: preserve,
                items: vec![ItemId::Part(r3)],
                delta: pt(0, 1),
            })
            .unwrap();
        let (_, u1) = measure(&guard, || store.update(&doc, &symbols, &c1));
        assert!(reader.latest().unwrap().ptr_eq(&held_snap));

        let c2 = doc.undo().unwrap();
        let (_, u2) = measure(&guard, || store.update(&doc, &symbols, &c2));
        assert!(reader.latest().unwrap().ptr_eq(&held_snap));

        // 2. Add/undo branch wire on untouched pins.
        let c3 = doc
            .apply(Command::AddWires(vec![Wire {
                a: p_r2_2,
                b: p_r3_1,
            }]))
            .unwrap();
        let (_, u3) = measure(&guard, || store.update(&doc, &symbols, &c3));
        let c4 = doc.undo().unwrap();
        let (_, u4) = measure(&guard, || store.update(&doc, &symbols, &c4));
        assert!(reader.latest().unwrap().ptr_eq(&held_snap));

        // 3. Delete wire splitting net -> lazy publish -> re-add wire merging net.
        let c5 = doc
            .apply(Command::Delete {
                items: vec![ItemId::Wire(active_wire)],
                with_wires: false,
            })
            .unwrap();
        let (_, u5) = measure(&guard, || store.update(&doc, &symbols, &c5));
        assert!(reader.latest().unwrap().ptr_eq(&held_snap));

        // Lazy publication runs only on this first read after the edit sequence.
        let (published_snap, pub_counts) = measure(&guard, || reader.snapshot());
        assert!(
            pub_counts.alloc > 0,
            "cycle {cycle}: first read after revision change must publish lazily"
        );
        assert_eq!(published_snap.revision(), doc.revision());
        assert!(reader.last_stats().published);
        assert!(!published_snap.ptr_eq(&held_snap));

        // Subsequent read at the new revision is zero-alloc again.
        let (cached_again, cached_counts) = measure(&guard, || reader.snapshot());
        assert_eq!(cached_counts.total_calls(), 0);
        assert!(cached_again.ptr_eq(&published_snap));

        // Re-add wire after publishing is still zero-alloc on `SnapshotStore::update`.
        let c6 = doc
            .apply(Command::AddWires(vec![Wire {
                a: p_r1_2,
                b: p_r2_1,
            }]))
            .unwrap();
        active_wire = match c6.added[..] {
            [ItemId::Wire(id), ..] => id,
            ref other => panic!("expected AddedWire, got {other:?}"),
        };
        let (_, u6) = measure(&guard, || store.update(&doc, &symbols, &c6));
        assert!(reader.latest().unwrap().ptr_eq(&published_snap));

        // 4. Designator edit toggling `designator.duplicate` + undo (after publishing).
        let c7 = doc
            .apply(Command::SetText {
                item: ItemId::Part(r3),
                field: TextField::Designator,
                text: Arc::from("R2"),
            })
            .unwrap();
        let (_, u7) = measure(&guard, || store.update(&doc, &symbols, &c7));
        assert!(reader.latest().unwrap().ptr_eq(&published_snap));

        let c8 = doc.undo().unwrap();
        let (_, u8) = measure(&guard, || store.update(&doc, &symbols, &c8));
        assert!(reader.latest().unwrap().ptr_eq(&published_snap));

        if cycle > 0 {
            assert_eq!(
                u1.total_calls(),
                0,
                "cycle {cycle}: move part update allocated: {u1:?}"
            );
            assert_eq!(
                u2.total_calls(),
                0,
                "cycle {cycle}: undo move update allocated: {u2:?}"
            );
            assert_eq!(
                u3.total_calls(),
                0,
                "cycle {cycle}: add branch wire update allocated: {u3:?}"
            );
            assert_eq!(
                u4.total_calls(),
                0,
                "cycle {cycle}: undo branch wire update allocated: {u4:?}"
            );
            assert_eq!(
                u5.total_calls(),
                0,
                "cycle {cycle}: delete wire update allocated: {u5:?}"
            );
            assert_eq!(
                u6.total_calls(),
                0,
                "cycle {cycle}: post-publish add wire update allocated: {u6:?}"
            );
            assert_eq!(
                u7.total_calls(),
                0,
                "cycle {cycle}: rename update allocated: {u7:?}"
            );
            assert_eq!(
                u8.total_calls(),
                0,
                "cycle {cycle}: undo rename update allocated: {u8:?}"
            );
        }
    }
}

#[test]
fn cinv6_large_sheet_update_zero_alloc_and_lazy_cow_replaces_only_dirty_chunks() {
    let guard = lock_allocator();

    // Per-test negative control (CINV6): counting allocator must observe real heap allocations.
    let (_neg, neg_counts) = measure(&guard, || {
        let mut v = Vec::with_capacity(32);
        v.push(42u64);
        v
    });
    assert!(
        neg_counts.alloc > 0 && neg_counts.bytes >= 32 * std::mem::size_of::<u64>(),
        "CINV6 negative control must observe heap allocation, got {neg_counts:?}"
    );

    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();

    // > 4,096 parts so every primary column spans multiple chunks.
    let part_count = SNAPSHOT_CHUNK_ROWS + 64;
    let sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
    let mut cmds = Vec::with_capacity(part_count);
    for i in 0..part_count {
        let x = ((i as i32 % 64) - 32) * 6;
        let y = ((i as i32 / 64) - 34) * 4;
        cmds.push(Command::PlacePart {
            part: Part {
                symbol: sym,
                at: pt(x, y),
                orient: Orient::IDENTITY,
                designator: Arc::from(format!("R{}", i + 1)),
                value: Arc::from("1k"),
            },
            local_pins: vec![pt(-2, 0), pt(2, 0)],
            local_bounds: Rect::new(pt(-2, -1), pt(2, 1)).unwrap(),
            def: PlaceDef::Unmodelled,
            params: Params::new(),
        });
    }
    doc.apply(Command::Batch(cmds)).unwrap();

    let p0_2 = doc.pins(PartId(0)).unwrap()[1];
    let p1_1 = doc.pins(PartId(1)).unwrap()[0];

    // Pair an identical forked doc + bare `Circuit` beside `SnapshotStore` to prove that the full
    // `Doc::apply` + `SnapshotStore::update` path adds zero allocations over `Doc::apply` +
    // `Circuit::update`, while warm `SnapshotStore::update` itself allocates zero bytes.
    let mut bare_doc = doc.fork();
    let mut bare_circuit = Circuit::build(&bare_doc, &symbols);

    let store = SnapshotStore::build(&doc, &symbols);
    let reader = store.reader();

    // Warm pass: publish + add/undo wire on both pairs.
    let _ = reader.snapshot();
    let _ = bare_circuit.tier0_findings();
    let _ = bare_circuit.tier1_findings();
    let _ = bare_circuit.all_findings();
    for _ in 0..2 {
        let warm_add = doc
            .apply(Command::AddWires(vec![Wire { a: p0_2, b: p1_1 }]))
            .unwrap();
        store.update(&doc, &symbols, &warm_add);
        let warm_undo = doc.undo().unwrap();
        store.update(&doc, &symbols, &warm_undo);

        let bare_warm_add = bare_doc
            .apply(Command::AddWires(vec![Wire { a: p0_2, b: p1_1 }]))
            .unwrap();
        bare_circuit.update(&bare_doc, &symbols, &bare_warm_add);
        let bare_warm_undo = bare_doc.undo().unwrap();
        bare_circuit.update(&bare_doc, &symbols, &bare_warm_undo);
    }

    let snap_before = reader.snapshot();

    // 1. Measure `Doc::apply` + `SnapshotStore::update` together against `Doc::apply` + bare
    //    `Circuit::update`: snapshot support adds zero allocations to the `apply` path.
    let (_, store_apply_and_update) = measure(&guard, || {
        let add = doc
            .apply(Command::AddWires(vec![Wire { a: p0_2, b: p1_1 }]))
            .unwrap();
        store.update(&doc, &symbols, &add);
    });
    let (_, bare_apply_and_update) = measure(&guard, || {
        let add = bare_doc
            .apply(Command::AddWires(vec![Wire { a: p0_2, b: p1_1 }]))
            .unwrap();
        bare_circuit.update(&bare_doc, &symbols, &add);
    });
    assert_eq!(
        store_apply_and_update, bare_apply_and_update,
        "SnapshotStore added allocations to Doc::apply + update: store={store_apply_and_update:?} bare={bare_apply_and_update:?}"
    );
    assert!(
        reader.latest().unwrap().ptr_eq(&snap_before),
        "apply + update must never publish eagerly"
    );

    // 2. Measure `SnapshotStore::update` directly (matching `alloc_circuit.rs`'s `CINV6` boundary):
    //    zero heap allocations on warm undo and warm add.
    let undo_change = doc.undo().unwrap();
    let (_, undo_update_counts) = measure(&guard, || store.update(&doc, &symbols, &undo_change));
    assert_eq!(
        undo_update_counts.total_calls(),
        0,
        "large-sheet SnapshotStore::update (undo) allocated: {undo_update_counts:?}"
    );
    let add = doc
        .apply(Command::AddWires(vec![Wire { a: p0_2, b: p1_1 }]))
        .unwrap();
    let (_, update_counts) = measure(&guard, || store.update(&doc, &symbols, &add));
    assert_eq!(
        update_counts.total_calls(),
        0,
        "large-sheet SnapshotStore::update allocated: {update_counts:?}"
    );

    // Lazy publish replaces only dirty chunks and shares untouched 4,096-row chunks by Arc.
    let snap_after = reader.snapshot();
    let stats = reader.last_stats();
    assert!(stats.published);
    assert!(stats.reused_interner);
    assert!(stats.reused_chunks > stats.replaced_chunks);
    assert_eq!(
        snap_after.chunk_sharing_with(&snap_before).shared_chunks,
        stats.reused_chunks
    );
}
