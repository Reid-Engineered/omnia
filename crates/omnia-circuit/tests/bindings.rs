//! C1.9 tests: CINV14 property tests (including shuffled insertion orders and independent
//! connectivity, ground-evidence and CD18 ordering oracles), CTC-bind-01 (with `SetParam`, wire
//! delete, undo, and same-revision divergent forks), CTC-bind-02 (position and coincident-pin
//! tie-breaks, label-only net, perpendicular wire island under reversed insertion), CTC-gnd-02
//! (`Ground`-class part and `"0"` label vs non-reference heuristics and power rails), and
//! zero-allocation proof for `Circuit::bindings` reads.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    hint::black_box,
    sync::Arc,
};

use omnia_circuit::{
    Bindings, BoundNet, Circuit, CircuitKey, EvidenceTier, GroundEvidence, NetKind,
    PinRole as CircuitPinRole, Stale, SymbolClass, cmp_natural,
};
use omnia_doc::{
    Command, Doc, EmbeddedParamSpec, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding, FiniteF64,
    ItemId, Label, LabelId, NetId, Orient, ParamKind, ParamValue, Params, Part, PartId, PinRole,
    PlaceDef, PrimitiveKind, Pt, Rect, SupplyDecl, Wire, WireId, parse_value, prefs::FollowPolicy,
};
use omnia_symbols::SymbolLibrary;
use proptest::prelude::*;

const STEP: i32 = 2_540_000;

// ---- Thread-local counting allocator for zero-allocation read proof ----

struct ThreadCountingAlloc;

thread_local! {
    static THREAD_ALLOCS: Cell<u64> = const { Cell::new(0) };
}

#[inline]
fn record_thread_alloc() {
    let _ = THREAD_ALLOCS.try_with(|c| c.set(c.get().wrapping_add(1)));
}

// SAFETY: every method forwards to `System` unchanged and touches only a const-initialized
// thread-local integer that never allocates.
unsafe impl GlobalAlloc for ThreadCountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_thread_alloc();
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            record_thread_alloc();
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            record_thread_alloc();
        }
        new_ptr
    }
}

#[global_allocator]
static ALLOC: ThreadCountingAlloc = ThreadCountingAlloc;

fn count_allocs<R>(f: impl FnOnce() -> R) -> (R, u64) {
    let before = THREAD_ALLOCS.with(Cell::get);
    let result = f();
    let after = THREAD_ALLOCS.with(Cell::get);
    (result, after.wrapping_sub(before))
}

// ---- Fixture helpers ----

fn place_symbol(
    doc: &mut Doc,
    symbols: &SymbolLibrary,
    name: &str,
    at: Pt,
    orient: Orient,
    designator: &str,
    value: &str,
) -> PartId {
    let sym = symbols.by_name(name).expect("built-in symbol exists");
    let cmd = symbols.place_command(sym, at, orient, Arc::from(designator), Arc::from(value));
    let change = doc.apply(cmd).expect("place part succeeds");
    match change.added[..] {
        [ItemId::Part(id)] => id,
        ref other => panic!("expected one placed part, got {other:?}"),
    }
}

fn add_wire(doc: &mut Doc, a: Pt, b: Pt) -> WireId {
    let change = doc
        .apply(Command::AddWires(vec![Wire { a, b }]))
        .expect("add wire succeeds");
    match change.added[..] {
        [ItemId::Wire(id)] => id,
        ref other => panic!("expected one added wire, got {other:?}"),
    }
}

fn add_label(doc: &mut Doc, at: Pt, text: &str) -> LabelId {
    let change = doc
        .apply(Command::AddLabel(Label {
            at,
            text: Arc::from(text),
        }))
        .expect("add label succeeds");
    match change.added[..] {
        [ItemId::Label(id)] => id,
        ref other => panic!("expected one added label, got {other:?}"),
    }
}

fn real_param(raw: &str, unit: Option<&str>) -> ParamValue {
    ParamValue::Real {
        raw: Arc::from(raw),
        value: parse_value(raw, unit).expect("valid real value"),
    }
}

fn modelled_resistor_def(symbols: &SymbolLibrary) -> Arc<EmbeddedPartDef> {
    let sym_id = symbols.by_name("Resistor-IEEE-Standard").unwrap();
    let sym = symbols.get(sym_id);
    Arc::new(EmbeddedPartDef {
        source_id: Arc::from("omnia:resistor"),
        content_hash: Some([0x11; 32]),
        name: Arc::from("Resistor"),
        category: Arc::from("Passives"),
        description: Arc::from("Ideal linear resistor"),
        designator_prefix: Arc::from("R"),
        symbol: sym_id,
        local_pins: sym.pins.iter().map(|p| p.at).collect(),
        local_bounds: sym.bounds,
        pins: vec![
            EmbeddedPin {
                number: Arc::from("1"),
                name: Arc::from("a"),
                role: PinRole::Passive,
            },
            EmbeddedPin {
                number: Arc::from("2"),
                name: Arc::from("b"),
                role: PinRole::Passive,
            },
        ],
        params: vec![
            EmbeddedParamSpec {
                name: Arc::from("resistance"),
                label: Arc::from("Resistance"),
                kind: ParamKind::Real {
                    unit: Some(Arc::from("ohm")),
                    min: Some(FiniteF64::new(1e-6).unwrap()),
                    max: Some(FiniteF64::new(1e12).unwrap()),
                },
                default: real_param("10k", Some("ohm")),
                optional: false,
            },
            EmbeddedParamSpec {
                name: Arc::from("tc1"),
                label: Arc::from("Linear tempco"),
                kind: ParamKind::Real {
                    unit: None,
                    min: Some(FiniteF64::new(-1.0).unwrap()),
                    max: Some(FiniteF64::new(1.0).unwrap()),
                },
                default: real_param("0", None),
                optional: true,
            },
        ],
        primary_param: Some(Arc::from("resistance")),
        sim: EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::Resistor,
            terminals: vec![0, 1],
        },
    })
}

/// Owned snapshot of `BoundNet` values for cross-step equality assertions in tests.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OwnedBoundNet {
    key: CircuitKey,
    net: NetId,
    pins: Vec<(PartId, u32)>,
    labels: Vec<LabelId>,
    ground: Vec<GroundEvidence>,
}

fn snapshot_bindings(bindings: Bindings<'_>) -> Vec<OwnedBoundNet> {
    bindings
        .nets()
        .map(|n| OwnedBoundNet {
            key: n.key.clone(),
            net: n.net,
            pins: n.pins.to_vec(),
            labels: n.labels.to_vec(),
            ground: n.ground.to_vec(),
        })
        .collect()
}

// ---- Zero-allocation proof for `Circuit::bindings` reads ----

/// C1.9 Do: `Circuit::bindings(&doc)` and every read on `Bindings`/`BoundNet` borrow directly from
/// `Circuit` with zero heap allocations, proved with a negative control.
#[test]
fn bindings_read_allocates_nothing() {
    // Negative control: the allocator sees real allocations.
    let ((), neg) = count_allocs(|| {
        black_box(Vec::<u8>::with_capacity(64));
    });
    assert!(neg >= 1, "negative control must record at least one alloc");

    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    let r1 = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        Pt { x: 0, y: 0 },
        Orient::IDENTITY,
        "R1",
        "10k",
    );
    let gnd = place_symbol(
        &mut doc,
        &symbols,
        "Ground-COM-General",
        Pt { x: 4 * STEP, y: 0 },
        Orient::IDENTITY,
        "",
        "",
    );
    let r1_p2 = doc.pins(r1).unwrap()[1];
    let gnd_p = doc.pins(gnd).unwrap()[0];
    add_wire(&mut doc, r1_p2, gnd_p);
    add_label(&mut doc, r1_p2, "0");
    add_label(&mut doc, Pt { x: 0, y: 4 * STEP }, "SOLO");
    add_wire(
        &mut doc,
        Pt { x: 0, y: 8 * STEP },
        Pt {
            x: STEP,
            y: 8 * STEP,
        },
    );

    let circuit = Circuit::build(&doc, &symbols);
    let other_doc = doc.fork();

    let mut checksum = 0usize;
    let ((), allocs) = count_allocs(|| {
        let bindings = circuit.bindings(&doc).expect("fresh bindings");
        checksum ^= bindings.net_count();
        checksum ^= bindings.revision() as usize;
        for net in bindings.nets() {
            checksum ^= net.pins.len();
            checksum ^= net.labels.len();
            checksum ^= net.ground.len();
            checksum ^= usize::from(net.is_ground_reference());
            let by_id = bindings.net_by_doc_id(net.net);
            assert_eq!(by_id, Some(net));
            let by_key = bindings.net_by_key(net.key);
            assert_eq!(by_key, Some(net));
            for &(part, pin) in net.pins {
                let by_pin = bindings.net_of_pin(part, pin);
                assert_eq!(by_pin, Some(net));
            }
        }
        assert_eq!(bindings.net_of_pin(r1, u32::MAX), None);
        assert_eq!(bindings.net_of_pin(PartId(999), 0), None);
        assert!(circuit.bindings(&other_doc).is_err());
    });
    black_box(checksum);
    assert_eq!(
        allocs, 0,
        "C1.9: Circuit::bindings and all borrowed reads must perform zero heap allocations"
    );
}

// ---- CTC-bind-01 ----

/// CTC-bind-01 (CD18, CINV14, XD4, XD7):
/// - CTC-key-01's sheet; read `bindings`.
/// - Apply `SetParam` on R1 (changes no binding, advances revision, makes old circuit stale).
/// - Delete the wire (splits the net), then undo both commands.
/// - Fork twice at the same revision, delete the wire on one fork and move R2 on the other so
///   both forks reach equal revisions; verify the first fork's circuit refuses the second fork's
///   document as `Stale` despite equal revisions.
#[test]
fn ctc_bind_01_lifecycle_set_param_wire_delete_undo_and_divergent_forks() {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();

    // Empty document bindings work cleanly and refuse other empty documents' lineages.
    let empty_a = Doc::new();
    let empty_b = Doc::new();
    let c_empty = Circuit::build(&empty_a, &symbols);
    let b_empty = c_empty.bindings(&empty_a).expect("empty doc bindings");
    assert_eq!(b_empty.lineage(), empty_a.lineage());
    assert_eq!(b_empty.revision(), 0);
    assert_eq!(b_empty.net_count(), 0);
    assert_eq!(b_empty.nets().len(), 0);
    assert_eq!(b_empty.net_of_pin(PartId(0), 0), None);
    assert!(c_empty.bindings(&empty_b).is_err());

    // Place R1 with a modelled resistor definition so Command::SetParam is valid.
    let res_def = modelled_resistor_def(&symbols);
    let r1_cmd = Command::PlacePart {
        part: Part {
            symbol: res_def.symbol,
            at: Pt { x: 0, y: 0 },
            orient: Orient::IDENTITY,
            designator: Arc::from("R1"),
            value: Arc::from("10k"),
        },
        local_pins: res_def.local_pins.clone(),
        local_bounds: res_def.local_bounds,
        def: PlaceDef::Embed(Arc::clone(&res_def)),
        params: Params::new(),
    };
    let [ItemId::Part(r1)] = doc.apply(r1_cmd).expect("place R1").added[..] else {
        panic!("expected one part");
    };
    let r2 = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        Pt { x: 6 * STEP, y: 0 },
        Orient::IDENTITY,
        "R2",
        "10k",
    );
    assert_eq!(r1, PartId(0));
    assert_eq!(r2, PartId(1));

    let r1_pin2 = doc.pins(r1).unwrap()[1];
    let r2_pin1 = doc.pins(r2).unwrap()[0];
    let wire = add_wire(&mut doc, r1_pin2, r2_pin1);

    // 1. Initial bindings read.
    let c0 = Circuit::build(&doc, &symbols);
    let b0 = c0.bindings(&doc).expect("c0 matches doc");
    assert_eq!(b0.lineage(), doc.lineage());
    assert_eq!(b0.revision(), doc.revision());
    assert_eq!(b0.net_count(), 3);
    let snap0 = snapshot_bindings(b0);

    let joined_net = b0.net_of_pin(r1, 1).expect("R1.2 bound");
    assert_eq!(b0.net_of_pin(r2, 0), Some(joined_net));
    assert_eq!(joined_net.key, &CircuitKey::Pin { part: r1, pin: 1 });
    assert_eq!(joined_net.pins, &[(r1, 1), (r2, 0)]);
    assert!(joined_net.labels.is_empty());
    assert!(joined_net.ground.is_empty());
    assert!(!joined_net.is_ground_reference());

    // 2. Apply SetParam on R1 (a non-primary parameter so neither topology nor display text
    //    changes, XD7): changes no binding, advances revision, makes c0 stale.
    let rev_before_param = doc.revision();
    let lineage = doc.lineage();
    doc.apply(Command::SetParam {
        part: r1,
        name: Arc::from("tc1"),
        value: Some(real_param("1e-4", None)),
    })
    .expect("SetParam succeeds");
    assert_eq!(doc.part(r1).unwrap().value.as_ref(), "10k");
    assert_eq!(doc.lineage(), lineage);
    assert_eq!(doc.revision(), rev_before_param + 1);

    let stale_after_param = c0.bindings(&doc).unwrap_err();
    assert_eq!(
        stale_after_param,
        Stale {
            circuit_lineage: lineage,
            circuit_revision: rev_before_param,
            doc_lineage: lineage,
            doc_revision: doc.revision(),
        }
    );
    assert!(stale_after_param.to_string().contains("revision"));

    let c1 = Circuit::build(&doc, &symbols);
    let b1 = c1.bindings(&doc).expect("c1 matches doc after SetParam");
    assert_eq!(b1.lineage(), doc.lineage());
    assert_eq!(b1.revision(), doc.revision());
    let snap1 = snapshot_bindings(b1);
    assert_eq!(
        snap1, snap0,
        "SetParam must not change bindings, only advance revision"
    );

    // 3. Delete the wire: splits the joined net, makes c1 stale.
    doc.apply(Command::Delete {
        items: vec![ItemId::Wire(wire)],
        with_wires: false,
    })
    .expect("delete wire");
    assert!(c1.bindings(&doc).is_err());

    let c2 = Circuit::build(&doc, &symbols);
    let b2 = c2.bindings(&doc).expect("c2 matches doc after wire delete");
    assert_eq!(b2.lineage(), doc.lineage());
    assert_eq!(b2.revision(), doc.revision());
    assert_eq!(b2.net_count(), 4);
    let n_r1_2 = b2.net_of_pin(r1, 1).expect("R1.2 net");
    let n_r2_1 = b2.net_of_pin(r2, 0).expect("R2.1 net");
    assert_ne!(n_r1_2.net, n_r2_1.net);
    assert_eq!(n_r1_2.key, &CircuitKey::Pin { part: r1, pin: 1 });
    assert_eq!(n_r1_2.pins, &[(r1, 1)]);
    assert_eq!(n_r2_1.key, &CircuitKey::Pin { part: r2, pin: 0 });
    assert_eq!(n_r2_1.pins, &[(r2, 0)]);
    assert_eq!(
        snapshot_bindings(b2),
        snapshot_bindings(Circuit::build(&doc, &symbols).bindings(&doc).unwrap())
    );

    // 4. Undo wire delete: makes c2 stale; fresh build restores joined net.
    assert!(doc.undo().is_some());
    assert!(c2.bindings(&doc).is_err());
    let c3 = Circuit::build(&doc, &symbols);
    let b3 = c3.bindings(&doc).expect("c3 matches doc after undo delete");
    assert_eq!(b3.lineage(), doc.lineage());
    assert_eq!(b3.revision(), doc.revision());
    assert_eq!(b3.net_count(), 3);
    assert_eq!(
        b3.net_of_pin(r1, 1).unwrap().key,
        &CircuitKey::Pin { part: r1, pin: 1 }
    );
    assert_eq!(b3.net_of_pin(r1, 1).unwrap().pins, &[(r1, 1), (r2, 0)]);
    assert_eq!(
        snapshot_bindings(b3),
        snapshot_bindings(Circuit::build(&doc, &symbols).bindings(&doc).unwrap())
    );

    // 5. Undo SetParam: makes c3 stale; fresh build matches initial bindings (with new revision).
    assert!(doc.undo().is_some());
    assert!(c3.bindings(&doc).is_err());
    let c4 = Circuit::build(&doc, &symbols);
    let b4 = c4
        .bindings(&doc)
        .expect("c4 matches doc after undo SetParam");
    assert_eq!(b4.lineage(), doc.lineage());
    assert_eq!(b4.revision(), doc.revision());
    assert_eq!(
        snapshot_bindings(b4),
        snapshot_bindings(Circuit::build(&doc, &symbols).bindings(&doc).unwrap())
    );
    assert_eq!(b4.net_count(), snap0.len());
    for (got, orig) in b4.nets().zip(&snap0) {
        assert_eq!(got.key, &orig.key);
        assert_eq!(got.pins, orig.pins.as_slice());
        assert_eq!(got.labels, orig.labels.as_slice());
        assert_eq!(got.ground, orig.ground.as_slice());
    }

    // 6. Fork twice at the same revision; diverge with one edit each so revisions stay equal.
    let mut fork1 = doc.fork();
    let mut fork2 = doc.fork();
    assert_eq!(fork1.revision(), doc.revision());
    assert_eq!(fork2.revision(), doc.revision());
    assert_ne!(fork1.lineage(), doc.lineage());
    assert_ne!(fork2.lineage(), doc.lineage());
    assert_ne!(fork1.lineage(), fork2.lineage());

    // Even before diverging, c4 cannot serve a fork because lineages differ (CD18).
    assert!(c4.bindings(&fork1).is_err());

    // Fork 1: delete the wire.
    fork1
        .apply(Command::Delete {
            items: vec![ItemId::Wire(wire)],
            with_wires: false,
        })
        .expect("delete wire on fork1");

    // Fork 2: move R2 away.
    fork2
        .apply(Command::Move {
            items: vec![ItemId::Part(r2)],
            delta: Pt { x: 0, y: 2 * STEP },
            follow: FollowPolicy::new(false, 10, false).unwrap(),
        })
        .expect("move R2 on fork2");

    assert_eq!(
        fork1.revision(),
        fork2.revision(),
        "both forks must reach the exact same revision number"
    );

    let c_fork1 = Circuit::build(&fork1, &symbols);
    let b_fork1 = c_fork1.bindings(&fork1).expect("c_fork1 matches fork1");
    assert_eq!(b_fork1.lineage(), fork1.lineage());
    assert_eq!(b_fork1.revision(), fork1.revision());

    // Cross-fork read MUST be refused as Stale despite identical revisions (CD18, CINV14).
    let cross_err = c_fork1.bindings(&fork2).unwrap_err();
    assert_eq!(
        cross_err,
        Stale {
            circuit_lineage: fork1.lineage(),
            circuit_revision: fork1.revision(),
            doc_lineage: fork2.lineage(),
            doc_revision: fork2.revision(),
        }
    );
    assert!(cross_err.to_string().contains("lineage"));
}

// ---- CTC-bind-02 ----

#[derive(Debug, PartialEq, Eq)]
struct RemappedBoundNet {
    key: String,
    pins: Vec<(usize, u32)>,
    labels: Vec<usize>,
    ground: Vec<String>,
}

fn remap_bindings(
    bindings: Bindings<'_>,
    part_to_spec: &BTreeMap<u32, usize>,
    wire_to_spec: &BTreeMap<u32, usize>,
    label_to_spec: &BTreeMap<u32, usize>,
) -> Vec<RemappedBoundNet> {
    bindings
        .nets()
        .map(|n| {
            let key = match n.key {
                CircuitKey::Label(t) => format!("label:{t}"),
                CircuitKey::Pin { part, pin } => {
                    format!("pin:{}.{pin}", part_to_spec[&part.0])
                }
                CircuitKey::Wire(w) => format!("wire:{}", wire_to_spec[&w.0]),
            };
            let pins = n
                .pins
                .iter()
                .map(|&(p, idx)| (part_to_spec[&p.0], idx))
                .collect();
            let labels = n.labels.iter().map(|l| label_to_spec[&l.0]).collect();
            let ground = n
                .ground
                .iter()
                .map(|g| match g {
                    GroundEvidence::GroundSymbol(p) => format!("part:{}", part_to_spec[&p.0]),
                    GroundEvidence::ZeroLabel(l) => format!("label:{}", label_to_spec[&l.0]),
                })
                .collect();
            RemappedBoundNet {
                key,
                pins,
                labels,
                ground,
            }
        })
        .collect()
}

/// Helper to build a sheet from `(Part, local_pins, local_bounds)` specs, wires and labels in
/// either forward or reversed order, verifying that keys and ordered bindings match identically
/// after id remapping.
fn assert_forward_vs_reversed_bindings(
    symbols: &SymbolLibrary,
    parts: &[(Part, Vec<Pt>, Rect)],
    wires: &[Wire],
    labels: &[(Pt, &str)],
) -> (
    Doc,
    Circuit,
    Vec<PartId>,
    Vec<WireId>,
    Vec<LabelId>,
    Vec<RemappedBoundNet>,
) {
    let build = |rev: bool| {
        let mut doc = Doc::new();
        let mut part_to_spec = BTreeMap::new();
        let mut wire_to_spec = BTreeMap::new();
        let mut label_to_spec = BTreeMap::new();
        let mut spec_to_part = vec![PartId(0); parts.len()];
        let mut spec_to_wire = vec![WireId(0); wires.len()];
        let mut spec_to_label = vec![LabelId(0); labels.len()];

        let p_indices: Vec<usize> = if rev {
            (0..parts.len()).rev().collect()
        } else {
            (0..parts.len()).collect()
        };
        for idx in p_indices {
            let (part, local_pins, local_bounds) = &parts[idx];
            let change = doc
                .apply(Command::PlacePart {
                    part: part.clone(),
                    local_pins: local_pins.clone(),
                    local_bounds: *local_bounds,
                    def: PlaceDef::Unmodelled,
                    params: Params::new(),
                })
                .expect("place part");
            let [ItemId::Part(pid)] = change.added[..] else {
                panic!()
            };
            part_to_spec.insert(pid.0, idx);
            spec_to_part[idx] = pid;
        }

        let w_indices: Vec<usize> = if rev {
            (0..wires.len()).rev().collect()
        } else {
            (0..wires.len()).collect()
        };
        for idx in w_indices {
            let w = if rev {
                Wire {
                    a: wires[idx].b,
                    b: wires[idx].a,
                }
            } else {
                wires[idx]
            };
            let wid = add_wire(&mut doc, w.a, w.b);
            wire_to_spec.insert(wid.0, idx);
            spec_to_wire[idx] = wid;
        }

        let l_indices: Vec<usize> = if rev {
            (0..labels.len()).rev().collect()
        } else {
            (0..labels.len()).collect()
        };
        for idx in l_indices {
            let (at, text) = labels[idx];
            let lid = add_label(&mut doc, at, text);
            label_to_spec.insert(lid.0, idx);
            spec_to_label[idx] = lid;
        }

        let circuit = Circuit::build(&doc, symbols);
        let remapped = remap_bindings(
            circuit.bindings(&doc).expect("fresh bindings"),
            &part_to_spec,
            &wire_to_spec,
            &label_to_spec,
        );
        (
            doc,
            circuit,
            spec_to_part,
            spec_to_wire,
            spec_to_label,
            remapped,
        )
    };

    let (doc_fwd, circuit_fwd, parts_fwd, wires_fwd, labels_fwd, remapped_fwd) = build(false);
    let (_, _, _, _, _, remapped_rev) = build(true);
    assert_eq!(
        remapped_fwd, remapped_rev,
        "CTC-bind-02: forward and reversed insertion orders must produce identical remapped bindings"
    );
    (
        doc_fwd,
        circuit_fwd,
        parts_fwd,
        wires_fwd,
        labels_fwd,
        remapped_fwd,
    )
}

/// CTC-bind-02 (CD18, CK1, CINV3, CINV14):
/// - Two parts both designated `R3` with pin 1 at different positions on an unlabelled net.
/// - Coincident-pin variants exercising every CD18 tie-break: symbol, value, orientation, bounds.
/// - Label-only net `"A"` (after every pin net, before wire-only islands).
/// - Wire-only island of two perpendicular wires sharing the lower endpoint (`+x` and `+y`):
///   the `+y` wire is the CK1 anchor in both orders.
/// - Every case repeated in forward and reversed insertion order.
#[test]
fn ctc_bind_02_tie_breakers_and_net_groups_under_reversed_insertion() {
    let symbols = SymbolLibrary::builtin();
    let res_id = symbols.by_name("Resistor-IEEE-Standard").unwrap();
    let cap_id = symbols.by_name("Capacitor-IEEE-NonPolarized").unwrap();
    assert!(cap_id.raw() < res_id.raw());

    let res_def = symbols.get(res_id);
    let res_pins: Vec<Pt> = res_def.pins.iter().map(|p| p.at).collect();
    let res_bounds = res_def.bounds;
    let std_bounds = Rect::new(Pt { x: -STEP, y: -STEP }, Pt { x: STEP, y: STEP }).unwrap();

    // 1. Position tie-break (two R3 parts at different positions on one unlabelled net), plus
    //    label-only net "A" and perpendicular wire island (+x and +y from same lower endpoint).
    {
        // Spec 0 is at higher y (sorts second); spec 1 is at lower y (sorts first).
        let parts = [
            (
                Part {
                    symbol: res_id,
                    at: Pt { x: 0, y: 4 * STEP },
                    orient: Orient::IDENTITY,
                    designator: Arc::from("R3"),
                    value: Arc::from("1k"),
                },
                res_pins.clone(),
                res_bounds,
            ),
            (
                Part {
                    symbol: res_id,
                    at: Pt { x: 0, y: 0 },
                    orient: Orient::IDENTITY,
                    designator: Arc::from("R3"),
                    value: Arc::from("1k"),
                },
                res_pins.clone(),
                res_bounds,
            ),
        ];
        // Join pin 1 of spec 0 (-2*STEP, 4*STEP) and pin 1 of spec 1 (-2*STEP, 0).
        // Wire-only island at (0, 10*STEP): wire 1 goes +x, wire 2 goes +y.
        let wires = [
            Wire {
                a: Pt { x: -2 * STEP, y: 0 },
                b: Pt {
                    x: -2 * STEP,
                    y: 4 * STEP,
                },
            },
            Wire {
                a: Pt { x: 0, y: 10 * STEP },
                b: Pt {
                    x: STEP,
                    y: 10 * STEP,
                },
            },
            Wire {
                a: Pt { x: 0, y: 10 * STEP },
                b: Pt { x: 0, y: 11 * STEP },
            },
        ];
        let labels = [(Pt { x: 10 * STEP, y: 0 }, "A")];

        let (doc, circuit, pids, wids, lids, _) =
            assert_forward_vs_reversed_bindings(&symbols, &parts, &wires, &labels);
        let bindings = circuit.bindings(&doc).unwrap();
        let nets: Vec<BoundNet<'_>> = bindings.nets().collect();
        // 3 pin nets + 1 label-only net "A" + 1 wire-only island = 5 nets.
        assert_eq!(nets.len(), 5);

        // Joined pin net: spec 1 (y=0) beats spec 0 (y=4*STEP).
        let joined = bindings.net_of_pin(pids[1], 0).unwrap();
        assert_eq!(
            joined.key,
            &CircuitKey::Pin {
                part: pids[1],
                pin: 0
            }
        );
        assert_eq!(joined.pins, &[(pids[1], 0), (pids[0], 0)]);

        // Net order: all pin nets (0..3), then label-only "A" (3), then wire-only island (4).
        for net in &nets[..3] {
            assert!(!net.pins.is_empty());
        }
        assert!(nets[3].pins.is_empty());
        assert_eq!(nets[3].key, &CircuitKey::Label(Arc::from("A")));
        assert_eq!(nets[3].labels, &[lids[0]]);

        assert!(nets[4].pins.is_empty());
        assert!(nets[4].labels.is_empty());
        // Wire 2 (+y) beats wire 1 (+x) because upper endpoint (0, 11*STEP) < (STEP, 10*STEP).
        assert_eq!(nets[4].key, &CircuitKey::Wire(wids[2]));
    }

    // 2. Coincident-pin symbol tie-break: lower SymbolId (cap_id < res_id) sorts first.
    {
        let parts = [
            (
                Part {
                    symbol: res_id,
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: Arc::from("R3"),
                    value: Arc::from("1k"),
                },
                vec![Pt::ZERO],
                std_bounds,
            ),
            (
                Part {
                    symbol: cap_id,
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: Arc::from("R3"),
                    value: Arc::from("1k"),
                },
                vec![Pt::ZERO],
                std_bounds,
            ),
        ];
        let (doc, circuit, pids, _, _, _) =
            assert_forward_vs_reversed_bindings(&symbols, &parts, &[], &[]);
        let bindings = circuit.bindings(&doc).unwrap();
        let net = bindings.net_of_pin(pids[0], 0).unwrap();
        assert_eq!(
            net.key,
            &CircuitKey::Pin {
                part: pids[1],
                pin: 0
            }
        );
        assert_eq!(net.pins, &[(pids[1], 0), (pids[0], 0)]);
    }

    // 3. Coincident-pin value tie-break: byte order ("1k" < "2k") sorts first.
    {
        let parts = [
            (
                Part {
                    symbol: res_id,
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: Arc::from("R3"),
                    value: Arc::from("2k"),
                },
                vec![Pt::ZERO],
                std_bounds,
            ),
            (
                Part {
                    symbol: res_id,
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: Arc::from("R3"),
                    value: Arc::from("1k"),
                },
                vec![Pt::ZERO],
                std_bounds,
            ),
        ];
        let (doc, circuit, pids, _, _, _) =
            assert_forward_vs_reversed_bindings(&symbols, &parts, &[], &[]);
        let bindings = circuit.bindings(&doc).unwrap();
        let net = bindings.net_of_pin(pids[0], 0).unwrap();
        assert_eq!(
            net.key,
            &CircuitKey::Pin {
                part: pids[1],
                pin: 0
            }
        );
        assert_eq!(net.pins, &[(pids[1], 0), (pids[0], 0)]);
    }

    // 4. Coincident-pin orientation tie-break: encoded Orient raw order (IDENTITY < ROT_90).
    {
        assert!(Orient::IDENTITY.to_raw() < Orient::ROT_90.to_raw());
        let parts = [
            (
                Part {
                    symbol: res_id,
                    at: Pt::ZERO,
                    orient: Orient::ROT_90,
                    designator: Arc::from("R3"),
                    value: Arc::from("1k"),
                },
                vec![Pt::ZERO],
                std_bounds,
            ),
            (
                Part {
                    symbol: res_id,
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: Arc::from("R3"),
                    value: Arc::from("1k"),
                },
                vec![Pt::ZERO],
                std_bounds,
            ),
        ];
        let (doc, circuit, pids, _, _, _) =
            assert_forward_vs_reversed_bindings(&symbols, &parts, &[], &[]);
        let bindings = circuit.bindings(&doc).unwrap();
        let net = bindings.net_of_pin(pids[0], 0).unwrap();
        assert_eq!(
            net.key,
            &CircuitKey::Pin {
                part: pids[1],
                pin: 0
            }
        );
        assert_eq!(net.pins, &[(pids[1], 0), (pids[0], 0)]);
    }

    // 5. Coincident-pin bounds tie-break: world body rectangle (min.x, min.y, max.x, max.y).
    {
        let larger_bounds = Rect::new(Pt { x: 0, y: 0 }, Pt { x: STEP, y: STEP }).unwrap();
        let smaller_bounds = Rect::new(Pt { x: -STEP, y: 0 }, Pt { x: STEP, y: STEP }).unwrap();
        let parts = [
            (
                Part {
                    symbol: res_id,
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: Arc::from("R3"),
                    value: Arc::from("1k"),
                },
                vec![Pt::ZERO],
                larger_bounds,
            ),
            (
                Part {
                    symbol: res_id,
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: Arc::from("R3"),
                    value: Arc::from("1k"),
                },
                vec![Pt::ZERO],
                smaller_bounds,
            ),
        ];
        let (doc, circuit, pids, _, _, _) =
            assert_forward_vs_reversed_bindings(&symbols, &parts, &[], &[]);
        let bindings = circuit.bindings(&doc).unwrap();
        let net = bindings.net_of_pin(pids[0], 0).unwrap();
        assert_eq!(
            net.key,
            &CircuitKey::Pin {
                part: pids[1],
                pin: 0
            }
        );
        assert_eq!(net.pins, &[(pids[1], 0), (pids[0], 0)]);
    }

    // 6. Coincident-pin full stored pin geometry tie-break (CD18, CINV3, CINV14):
    //    Two unmodelled parts share symbol, designator, value, orientation, body bounds, origin,
    //    and first pin location while having different second pin locations. Reversing insertion
    //    via `Doc::from_items` must preserve the CK1 anchor and member order after id remapping.
    {
        let shared_bounds = Rect::new(
            Pt { x: 0, y: 0 },
            Pt {
                x: 2 * STEP,
                y: STEP,
            },
        )
        .unwrap();
        let parts = [
            (
                Part {
                    symbol: res_id,
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: Arc::from("R3"),
                    value: Arc::from("1k"),
                },
                vec![Pt::ZERO, Pt { x: 2 * STEP, y: 0 }],
                shared_bounds,
            ),
            (
                Part {
                    symbol: res_id,
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: Arc::from("R3"),
                    value: Arc::from("1k"),
                },
                vec![Pt::ZERO, Pt { x: STEP, y: 0 }],
                shared_bounds,
            ),
        ];
        let (doc, circuit, pids, _, _, _) =
            assert_forward_vs_reversed_bindings(&symbols, &parts, &[], &[]);
        let bindings = circuit.bindings(&doc).unwrap();
        let net = bindings.net_of_pin(pids[0], 0).unwrap();
        assert_eq!(
            net.key,
            &CircuitKey::Pin {
                part: pids[1],
                pin: 0
            }
        );
        assert_eq!(net.pins, &[(pids[1], 0), (pids[0], 0)]);
    }

    // 7. Coincident-pin part origin tie-break (CD18, CINV3, CINV14):
    //    Two unmodelled parts share symbol, designator, value, orientation, world body bounds,
    //    and every world pin position while having different origins `part.at`.
    {
        let bounds_at_step = Rect::new(Pt { x: -STEP, y: 0 }, Pt { x: STEP, y: STEP }).unwrap();
        let bounds_at_zero = Rect::new(
            Pt { x: 0, y: 0 },
            Pt {
                x: 2 * STEP,
                y: STEP,
            },
        )
        .unwrap();
        let parts = [
            (
                Part {
                    symbol: res_id,
                    at: Pt { x: STEP, y: 0 },
                    orient: Orient::IDENTITY,
                    designator: Arc::from("R3"),
                    value: Arc::from("1k"),
                },
                vec![Pt { x: -STEP, y: 0 }],
                bounds_at_step,
            ),
            (
                Part {
                    symbol: res_id,
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: Arc::from("R3"),
                    value: Arc::from("1k"),
                },
                vec![Pt::ZERO],
                bounds_at_zero,
            ),
        ];
        let (doc, circuit, pids, _, _, _) =
            assert_forward_vs_reversed_bindings(&symbols, &parts, &[], &[]);
        let bindings = circuit.bindings(&doc).unwrap();
        let net = bindings.net_of_pin(pids[0], 0).unwrap();
        assert_eq!(
            net.key,
            &CircuitKey::Pin {
                part: pids[1],
                pin: 0
            }
        );
        assert_eq!(net.pins, &[(pids[1], 0), (pids[0], 0)]);
    }
}

/// Reversed-insertion regression via `Doc::from_items` (CD18, CINV3, CINV14):
/// Two unmodelled parts share symbol, designator, value, orientation, world body bounds, and
/// first pin position while differing in their second pin position (and a second pair shares
/// every world pin position and world bounds while differing in `part.at`). Reversing insertion
/// order must keep the same physical CK1 anchor and member order after CINV3 canonical remapping.
#[test]
fn cinv14_unmodelled_coincident_pin_full_geometry_from_items_regression() {
    let symbols = SymbolLibrary::builtin();
    let res_id = symbols.by_name("Resistor-IEEE-Standard").unwrap();
    let shared_bounds = Rect::new(
        Pt { x: 0, y: 0 },
        Pt {
            x: 2 * STEP,
            y: STEP,
        },
    )
    .unwrap();

    // Case A: identical symbol, designator, value, orient, origin, bounds, and pin 0,
    // differing only in pin 1 location.
    let pair_a = [
        (
            Part {
                symbol: res_id,
                at: Pt::ZERO,
                orient: Orient::IDENTITY,
                designator: Arc::from("R3"),
                value: Arc::from("1k"),
            },
            vec![Pt::ZERO, Pt { x: 2 * STEP, y: 0 }],
            shared_bounds,
        ),
        (
            Part {
                symbol: res_id,
                at: Pt::ZERO,
                orient: Orient::IDENTITY,
                designator: Arc::from("R3"),
                value: Arc::from("1k"),
            },
            vec![Pt::ZERO, Pt { x: STEP, y: 0 }],
            shared_bounds,
        ),
    ];

    let doc_fwd = Doc::from_items(pair_a.iter().cloned(), [], []).expect("forward doc");
    let doc_rev = Doc::from_items(pair_a.iter().rev().cloned(), [], []).expect("reversed doc");
    let c_fwd = Circuit::build(&doc_fwd, &symbols);
    let c_rev = Circuit::build(&doc_rev, &symbols);
    let b_fwd = c_fwd.bindings(&doc_fwd).expect("forward bindings");
    let b_rev = c_rev.bindings(&doc_rev).expect("reversed bindings");

    assert_eq!(
        canonicalize_bindings(&doc_fwd, b_fwd),
        canonicalize_bindings(&doc_rev, b_rev),
        "CINV3/CINV14: reversed Doc::from_items must preserve anchor and member order for differing second pin"
    );
    // In forward order PartId(1) has the lower second pin (STEP, 0) < (2*STEP, 0), so it anchors.
    let fwd_net = b_fwd.net_of_pin(PartId(0), 0).unwrap();
    assert_eq!(
        fwd_net.key,
        &CircuitKey::Pin {
            part: PartId(1),
            pin: 0,
        }
    );
    assert_eq!(fwd_net.pins, &[(PartId(1), 0), (PartId(0), 0)]);
    // In reversed order that same physical part is PartId(0), so PartId(0) anchors.
    let rev_net = b_rev.net_of_pin(PartId(0), 0).unwrap();
    assert_eq!(
        rev_net.key,
        &CircuitKey::Pin {
            part: PartId(0),
            pin: 0,
        }
    );
    assert_eq!(rev_net.pins, &[(PartId(0), 0), (PartId(1), 0)]);

    // Case B: identical symbol, designator, value, orient, world bounds, and all world pins,
    // differing only in part origin `part.at`.
    let pair_b = [
        (
            Part {
                symbol: res_id,
                at: Pt { x: STEP, y: 0 },
                orient: Orient::IDENTITY,
                designator: Arc::from("R3"),
                value: Arc::from("1k"),
            },
            vec![Pt { x: -STEP, y: 0 }],
            Rect::new(Pt { x: -STEP, y: 0 }, Pt { x: STEP, y: STEP }).unwrap(),
        ),
        (
            Part {
                symbol: res_id,
                at: Pt::ZERO,
                orient: Orient::IDENTITY,
                designator: Arc::from("R3"),
                value: Arc::from("1k"),
            },
            vec![Pt::ZERO],
            Rect::new(
                Pt { x: 0, y: 0 },
                Pt {
                    x: 2 * STEP,
                    y: STEP,
                },
            )
            .unwrap(),
        ),
    ];
    let doc_b_fwd = Doc::from_items(pair_b.iter().cloned(), [], []).expect("forward origin doc");
    let doc_b_rev =
        Doc::from_items(pair_b.iter().rev().cloned(), [], []).expect("reversed origin doc");
    let c_b_fwd = Circuit::build(&doc_b_fwd, &symbols);
    let c_b_rev = Circuit::build(&doc_b_rev, &symbols);
    let b_b_fwd = c_b_fwd
        .bindings(&doc_b_fwd)
        .expect("forward origin bindings");
    let b_b_rev = c_b_rev
        .bindings(&doc_b_rev)
        .expect("reversed origin bindings");
    assert_eq!(
        canonicalize_bindings(&doc_b_fwd, b_b_fwd),
        canonicalize_bindings(&doc_b_rev, b_b_rev),
        "CINV3/CINV14: reversed Doc::from_items must preserve anchor and member order for differing part origin"
    );
}

/// Reversed-insertion regression for coincident modelled parts (CD18, CINV3, CINV14):
/// - Case A: two otherwise identical modelled `R3` resistors at the same origin with identical
///   displayed primary value (`1k`) and different non-primary `tc1` parameter overrides.
/// - Case B: two otherwise identical modelled `R3` resistors at the same origin with empty
///   parameter overrides and different embedded definitions (`source_id`).
///
/// Reversing insertion must keep the same physical CK1 anchor and member order after CINV3
/// canonical remapping (where parts with distinct stored `Params` or `EmbeddedPartDef` are NOT
/// treated as interchangeable).
#[test]
fn cinv14_modelled_coincident_parts_params_and_def_regression() {
    let symbols = SymbolLibrary::builtin();
    let base_def = modelled_resistor_def(&symbols);

    // Case A: differing non-primary `tc1` override, identical displayed value ("1k").
    {
        let mut high_tc = Params::new();
        high_tc.insert(Arc::from("resistance"), real_param("1k", Some("ohm")));
        high_tc.insert(Arc::from("tc1"), real_param("2e-4", None));

        let mut low_tc = Params::new();
        low_tc.insert(Arc::from("resistance"), real_param("1k", Some("ohm")));
        low_tc.insert(Arc::from("tc1"), real_param("1e-4", None));

        let specs = [high_tc, low_tc];
        let build = |rev: bool| {
            let mut doc = Doc::new();
            let indices: [usize; 2] = if rev { [1, 0] } else { [0, 1] };
            for idx in indices {
                doc.apply(Command::PlacePart {
                    part: Part {
                        symbol: base_def.symbol,
                        at: Pt::ZERO,
                        orient: Orient::IDENTITY,
                        designator: Arc::from("R3"),
                        value: Arc::from("1k"),
                    },
                    local_pins: base_def.local_pins.clone(),
                    local_bounds: base_def.local_bounds,
                    def: PlaceDef::Embed(Arc::clone(&base_def)),
                    params: specs[idx].clone(),
                })
                .expect("place modelled resistor");
            }
            let circuit = Circuit::build(&doc, &symbols);
            (doc, circuit)
        };

        let (doc_fwd, c_fwd) = build(false);
        let (doc_rev, c_rev) = build(true);
        let b_fwd = c_fwd.bindings(&doc_fwd).expect("forward bindings");
        let b_rev = c_rev.bindings(&doc_rev).expect("reversed bindings");

        assert_eq!(
            canonicalize_bindings(&doc_fwd, b_fwd),
            canonicalize_bindings(&doc_rev, b_rev),
            "CINV14: reversed modelled parts differing only in tc1 must match canonically"
        );
        // Forward order: PartId(1) has lower tc1 ("1e-4" < "2e-4") so it anchors both pins' nets.
        let fwd_net = b_fwd.net_of_pin(PartId(0), 0).unwrap();
        assert_eq!(
            fwd_net.key,
            &CircuitKey::Pin {
                part: PartId(1),
                pin: 0,
            }
        );
        assert_eq!(fwd_net.pins, &[(PartId(1), 0), (PartId(0), 0)]);
        // Reversed order: that same physical resistor is PartId(0).
        let rev_net = b_rev.net_of_pin(PartId(0), 0).unwrap();
        assert_eq!(
            rev_net.key,
            &CircuitKey::Pin {
                part: PartId(0),
                pin: 0,
            }
        );
        assert_eq!(rev_net.pins, &[(PartId(0), 0), (PartId(1), 0)]);
    }

    // Case B: identical empty `Params`, differing `EmbeddedPartDef` (`source_id`).
    {
        let mut def_b = (*base_def).clone();
        def_b.source_id = Arc::from("omnia:resistor_b");
        let def_b = Arc::new(def_b);

        let mut def_a = (*base_def).clone();
        def_a.source_id = Arc::from("omnia:resistor_a");
        let def_a = Arc::new(def_a);

        let defs = [def_b, def_a];
        let build = |rev: bool| {
            let mut doc = Doc::new();
            let indices: [usize; 2] = if rev { [1, 0] } else { [0, 1] };
            for idx in indices {
                let d = &defs[idx];
                doc.apply(Command::PlacePart {
                    part: Part {
                        symbol: d.symbol,
                        at: Pt::ZERO,
                        orient: Orient::IDENTITY,
                        designator: Arc::from("R3"),
                        value: Arc::from("10k"),
                    },
                    local_pins: d.local_pins.clone(),
                    local_bounds: d.local_bounds,
                    def: PlaceDef::Embed(Arc::clone(d)),
                    params: Params::new(),
                })
                .expect("place modelled resistor with distinct def");
            }
            let circuit = Circuit::build(&doc, &symbols);
            (doc, circuit)
        };

        let (doc_fwd, c_fwd) = build(false);
        let (doc_rev, c_rev) = build(true);
        let b_fwd = c_fwd.bindings(&doc_fwd).expect("forward def bindings");
        let b_rev = c_rev.bindings(&doc_rev).expect("reversed def bindings");

        assert_eq!(
            canonicalize_bindings(&doc_fwd, b_fwd),
            canonicalize_bindings(&doc_rev, b_rev),
            "CINV14: reversed modelled parts differing only in EmbeddedPartDef must match canonically"
        );
        // Forward order: PartId(1) has "omnia:resistor_a" < "omnia:resistor_b".
        let fwd_net = b_fwd.net_of_pin(PartId(0), 0).unwrap();
        assert_eq!(
            fwd_net.key,
            &CircuitKey::Pin {
                part: PartId(1),
                pin: 0,
            }
        );
        assert_eq!(fwd_net.pins, &[(PartId(1), 0), (PartId(0), 0)]);
        // Reversed order: that same physical resistor is PartId(0).
        let rev_net = b_rev.net_of_pin(PartId(0), 0).unwrap();
        assert_eq!(
            rev_net.key,
            &CircuitKey::Pin {
                part: PartId(0),
                pin: 0,
            }
        );
        assert_eq!(rev_net.pins, &[(PartId(0), 0), (PartId(1), 0)]);
    }
}

// ---- CTC-gnd-02 ----

/// CTC-gnd-02 (CK4, CD13, XD4, SK10, SQ3):
/// - Net with a `Ground`-class part (`SymbolClass::Ground`) -> `is_ground_reference` true with
///   `GroundEvidence::GroundSymbol(part)`.
/// - Net labelled `"0"` -> `is_ground_reference` true with `GroundEvidence::ZeroLabel(label)`.
/// - Net labelled `"AGND"` with an embedded `PinRole::Ground` pin -> `NetKind::Ground`
///   (`Declared`), NOT a ground reference (`is_ground_reference` false, `bindings` lists no ground
///   evidence).
/// - Heuristic ground names (`"GND"`, `"DGND"`, `"PGND"`, `"VSS"`), near-zero labels (`"00"`,
///   `" 0"`), and `PowerRail`-class symbols never produce ground reference evidence in bindings.
#[test]
fn ctc_gnd_02_declared_ground_evidence_only() {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();

    // Net 1: Ground-class part (`Ground-COM-General`).
    let gnd_part = place_symbol(
        &mut doc,
        &symbols,
        "Ground-COM-General",
        Pt { x: 0, y: 0 },
        Orient::IDENTITY,
        "",
        "",
    );

    // Net 2: Label "0".
    let zero_label = add_label(&mut doc, Pt { x: 6 * STEP, y: 0 }, "0");

    // Net 3: Label "AGND" with an embedded part carrying a PinRole::Ground pin.
    let res_sym_id = symbols.by_name("Resistor-IEEE-Standard").unwrap();
    let res_sym = symbols.get(res_sym_id);
    let agnd_part_def = Arc::new(EmbeddedPartDef {
        source_id: Arc::from("test:ground-pin-device"),
        content_hash: Some([0x22; 32]),
        name: Arc::from("GroundPinDevice"),
        category: Arc::from("Test"),
        description: Arc::from("Test part with a ground-role pin"),
        designator_prefix: Arc::from("U"),
        symbol: res_sym_id,
        local_pins: res_sym.pins.iter().map(|p| p.at).collect(),
        local_bounds: res_sym.bounds,
        pins: vec![
            EmbeddedPin {
                number: Arc::from("1"),
                name: Arc::from("gnd"),
                role: PinRole::Ground,
            },
            EmbeddedPin {
                number: Arc::from("2"),
                name: Arc::from("sig"),
                role: PinRole::Passive,
            },
        ],
        params: vec![],
        primary_param: None,
        sim: EmbeddedSimBinding::None,
    });
    let [ItemId::Part(agnd_part)] = doc
        .apply(Command::PlacePart {
            part: Part {
                symbol: res_sym_id,
                at: Pt { x: 12 * STEP, y: 0 },
                orient: Orient::IDENTITY,
                designator: Arc::from("U1"),
                value: Arc::from(""),
            },
            local_pins: agnd_part_def.local_pins.clone(),
            local_bounds: agnd_part_def.local_bounds,
            def: PlaceDef::Embed(agnd_part_def),
            params: Params::new(),
        })
        .expect("place AGND device")
        .added[..]
    else {
        panic!("expected one part");
    };
    let agnd_pin = doc.pins(agnd_part).unwrap()[0];
    add_label(&mut doc, agnd_pin, "AGND");

    // Heuristic ground names and near-zero labels (none may set ground reference).
    let non_ref_labels = ["GND", "DGND", "PGND", "VSS", "00", " 0", "0 "];
    for (i, &text) in non_ref_labels.iter().enumerate() {
        add_label(
            &mut doc,
            Pt {
                x: (i as i32) * 3 * STEP,
                y: 6 * STEP,
            },
            text,
        );
    }

    // PowerRail-class symbols (from sim S1.1) must not appear as ground evidence.
    let rail_pos = place_symbol(
        &mut doc,
        &symbols,
        "Power-Omnia-RailPos",
        Pt { x: 0, y: 12 * STEP },
        Orient::IDENTITY,
        "",
        "+5V",
    );
    let rail_neg = place_symbol(
        &mut doc,
        &symbols,
        "Power-Omnia-RailNeg",
        Pt {
            x: 6 * STEP,
            y: 12 * STEP,
        },
        Orient::IDENTITY,
        "",
        "-5V",
    );

    let circuit = Circuit::build(&doc, &symbols);
    assert_eq!(
        circuit.part_symbol_class(circuit.part_row(gnd_part).unwrap()),
        SymbolClass::Ground
    );
    assert_eq!(
        circuit.part_symbol_class(circuit.part_row(rail_pos).unwrap()),
        SymbolClass::PowerRail
    );
    assert_eq!(
        circuit.part_symbol_class(circuit.part_row(rail_neg).unwrap()),
        SymbolClass::PowerRail
    );

    let bindings = circuit.bindings(&doc).expect("fresh bindings");

    // Net 1: Ground-class part.
    let gnd_net = bindings.net_of_pin(gnd_part, 0).expect("ground part net");
    assert!(gnd_net.is_ground_reference());
    assert_eq!(gnd_net.ground, &[GroundEvidence::GroundSymbol(gnd_part)]);

    // Net 2: "0" label.
    let zero_net = bindings
        .net_by_key(&CircuitKey::Label(Arc::from("0")))
        .expect("zero-label net");
    assert!(zero_net.is_ground_reference());
    assert_eq!(zero_net.ground, &[GroundEvidence::ZeroLabel(zero_label)]);

    // Net 3: "AGND" with ground-role pin -> Declared Ground kind, NO ground reference evidence.
    let agnd_net = bindings.net_of_pin(agnd_part, 0).expect("AGND net");
    assert!(!agnd_net.is_ground_reference());
    assert!(agnd_net.ground.is_empty());
    let agnd_row = circuit.net_of_pin(agnd_part, 0).expect("AGND row").row();
    assert_eq!(circuit.net_kind(agnd_row), NetKind::Ground);
    assert_eq!(circuit.net_kind_evidence(agnd_row), EvidenceTier::Declared);
    assert!(!circuit.net_is_ground_reference(agnd_row));
    let agnd_pin0_row = circuit.pin_row(agnd_part, 0).unwrap();
    let agnd_pin1_row = circuit.pin_row(agnd_part, 1).unwrap();
    assert_eq!(circuit.pin_role(agnd_pin0_row), CircuitPinRole::Ground);
    assert_eq!(circuit.pin_name(agnd_pin0_row), Some("gnd"));
    assert_eq!(circuit.pin_role(agnd_pin1_row), CircuitPinRole::Passive);
    assert_eq!(circuit.pin_name(agnd_pin1_row), Some("sig"));

    // PowerRail nets -> NetKind::Power (Declared), NO ground reference evidence.
    for rail in [rail_pos, rail_neg] {
        let net = bindings.net_of_pin(rail, 0).expect("rail net");
        assert!(!net.is_ground_reference());
        assert!(net.ground.is_empty());
        let rail_row = circuit.net_of_pin(rail, 0).expect("rail row").row();
        assert_eq!(circuit.net_kind(rail_row), NetKind::Power);
        assert_eq!(circuit.net_kind_evidence(rail_row), EvidenceTier::Declared);
        assert!(!circuit.net_is_ground_reference(rail_row));
    }
}

/// Complete `CTC-gnd-02` verification:
/// - `PinRole::Ground` sets `NetKind::Ground` (`Declared`) without ground reference evidence, so
///   `ground.missing` still fires when no `Ground`-class symbol or `"0"` label exists and
///   `ground.name_only` stays suppressed on that declared-ground net.
/// - `PinRole::Power` sets `NetKind::Power` (`Declared`).
/// - Heuristic ground labels (`"GND"`) alone yield `NetKind::Ground` (`Heuristic`) and raise
///   `ground.name_only`.
#[test]
fn ctc_gnd_02_full_net_kinds_and_ground_missing_scope() {
    let symbols = SymbolLibrary::builtin();
    let res_sym_id = symbols.by_name("Resistor-IEEE-Standard").unwrap();
    let res_sym = symbols.get(res_sym_id);

    let gnd_pwr_def = Arc::new(EmbeddedPartDef {
        source_id: Arc::from("test:gnd-pwr-device"),
        content_hash: Some([0x33; 32]),
        name: Arc::from("GndPwrDevice"),
        category: Arc::from("Test"),
        description: Arc::from("Device with ground and power pin roles"),
        designator_prefix: Arc::from("U"),
        symbol: res_sym_id,
        local_pins: res_sym.pins.iter().map(|p| p.at).collect(),
        local_bounds: res_sym.bounds,
        pins: vec![
            EmbeddedPin {
                number: Arc::from("1"),
                name: Arc::from("AGND_PIN"),
                role: PinRole::Ground,
            },
            EmbeddedPin {
                number: Arc::from("2"),
                name: Arc::from("VDD_PIN"),
                role: PinRole::Power,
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
                symbol: res_sym_id,
                at: Pt { x: 0, y: 0 },
                orient: Orient::IDENTITY,
                designator: Arc::from("U1"),
                value: Arc::from(""),
            },
            local_pins: gnd_pwr_def.local_pins.clone(),
            local_bounds: gnd_pwr_def.local_bounds,
            def: PlaceDef::Embed(gnd_pwr_def),
            params: Params::new(),
        })
        .unwrap()
        .added[..]
    else {
        panic!("expected part");
    };
    let u1_pins = doc.pins(u1).unwrap().to_vec();
    add_label(&mut doc, u1_pins[0], "AGND");
    add_label(&mut doc, u1_pins[1], "VCC_PIN");
    add_label(&mut doc, Pt { x: 8 * STEP, y: 0 }, "GND");

    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).expect("fresh bindings");

    let agnd_row = circuit.net_of_pin(u1, 0).unwrap().row();
    assert_eq!(circuit.net_kind(agnd_row), NetKind::Ground);
    assert_eq!(circuit.net_kind_evidence(agnd_row), EvidenceTier::Declared);
    assert!(!circuit.net_is_ground_reference(agnd_row));
    assert!(bindings.net_of_pin(u1, 0).unwrap().ground.is_empty());

    let pwr_row = circuit.net_of_pin(u1, 1).unwrap().row();
    assert_eq!(circuit.net_kind(pwr_row), NetKind::Power);
    assert_eq!(circuit.net_kind_evidence(pwr_row), EvidenceTier::Declared);
    assert!(!circuit.net_is_ground_reference(pwr_row));

    let gnd_heur_nid = bindings
        .net_by_key(&CircuitKey::Label(Arc::from("GND")))
        .unwrap()
        .net;
    let heur_row = circuit.net_row_by_doc_id(gnd_heur_nid).unwrap();
    assert_eq!(circuit.net_kind(heur_row), NetKind::Ground);
    assert_eq!(circuit.net_kind_evidence(heur_row), EvidenceTier::Heuristic);
    assert!(!circuit.net_is_ground_reference(heur_row));

    let findings = circuit.tier0_findings();
    assert!(
        findings.iter().any(|f| f.id == "ground.missing"),
        "PinRole::Ground is not a declared ground reference so ground.missing must fire: {findings:?}"
    );
    let name_only: Vec<_> = findings
        .iter()
        .filter(|f| f.id == "ground.name_only")
        .collect();
    assert_eq!(
        name_only.len(),
        2,
        "CK4: neither AGND (PinRole::Ground) nor GND carries declared ground evidence: {name_only:?}"
    );
    assert_eq!(name_only[0].handles, vec!["net:\"AGND\""]);
    assert_eq!(name_only[1].handles, vec!["net:\"GND\""]);
}

/// Multiple declared ground evidence items on one net (`Ground`-class parts + `"0"` labels)
/// are deterministic across reversed insertion orders.
#[test]
fn ctc_gnd_02_multiple_evidence_items_deterministic() {
    let symbols = SymbolLibrary::builtin();
    let gnd_id = symbols.by_name("Ground-COM-General").unwrap();
    let gnd_def = symbols.get(gnd_id);
    let gnd_pins: Vec<Pt> = gnd_def.pins.iter().map(|p| p.at).collect();
    let gnd_bounds = gnd_def.bounds;

    let parts = [
        (
            Part {
                symbol: gnd_id,
                at: Pt { x: 4 * STEP, y: 0 },
                orient: Orient::IDENTITY,
                designator: Arc::from(""),
                value: Arc::from(""),
            },
            gnd_pins.clone(),
            gnd_bounds,
        ),
        (
            Part {
                symbol: gnd_id,
                at: Pt { x: 0, y: 0 },
                orient: Orient::IDENTITY,
                designator: Arc::from(""),
                value: Arc::from(""),
            },
            gnd_pins,
            gnd_bounds,
        ),
    ];
    let p0 = Pt { x: 0, y: 0 } + gnd_def.pins[0].at;
    let p1 = Pt { x: 4 * STEP, y: 0 } + gnd_def.pins[0].at;
    let wires = [Wire { a: p0, b: p1 }];
    let labels = [(p1, "0"), (p0, "0"), (p0, "GND")];

    let (doc, circuit, pids, _, lids, _) =
        assert_forward_vs_reversed_bindings(&symbols, &parts, &wires, &labels);
    let bindings = circuit.bindings(&doc).unwrap();
    let net = bindings.net_of_pin(pids[0], 0).unwrap();
    assert!(net.is_ground_reference());
    // Spec 1 (x=0) precedes spec 0 (x=4*STEP); label 1 (at p0, x=0) precedes label 0 (at p1, x=4*STEP).
    assert_eq!(
        net.ground,
        &[
            GroundEvidence::GroundSymbol(pids[1]),
            GroundEvidence::GroundSymbol(pids[0]),
            GroundEvidence::ZeroLabel(lids[1]),
            GroundEvidence::ZeroLabel(lids[0]),
        ]
    );
}

// ---- CINV14 property test ----

#[derive(Debug, Clone)]
struct RandPart {
    symbol_idx: usize,
    gx: i32,
    gy: i32,
    orient_idx: usize,
    des_idx: usize,
    val_idx: usize,
}

#[derive(Debug, Clone)]
struct RandWire {
    gx: i32,
    gy: i32,
    horiz: bool,
    len: i32,
}

#[derive(Debug, Clone)]
struct RandLabel {
    gx: i32,
    gy: i32,
    text_idx: usize,
}

const RAND_SYMBOLS: &[&str] = &[
    "Resistor-IEEE-Standard",
    "Capacitor-IEEE-NonPolarized",
    "Ground-COM-General",
    "Power-Omnia-RailPos",
    "IC-COM-OpAmp",
];
const RAND_DESIGNATORS: &[&str] = &["R1", "R2", "R10", "C1", "U1", ""];
const RAND_VALUES: &[&str] = &["1k", "10k", "100n", "+5V", ""];
const RAND_LABELS: &[&str] = &["0", "GND", "AGND", "VCC", "SIG", "A", "B"];

#[derive(Debug, Clone)]
struct RandSheet {
    parts: Vec<RandPart>,
    wires: Vec<RandWire>,
    labels: Vec<RandLabel>,
}

#[derive(Debug, Clone)]
struct SheetOrder {
    parts: Vec<usize>,
    wires: Vec<usize>,
    wire_flips: Vec<bool>,
    labels: Vec<usize>,
}

#[derive(Debug, Clone)]
struct RandSheetCase {
    sheet: RandSheet,
    shuffled: SheetOrder,
}

type WireTuple = ((i32, i32), (i32, i32), u32);

fn rand_sheet_strategy() -> impl Strategy<Value = RandSheetCase> {
    (
        prop::collection::vec(
            (
                0..RAND_SYMBOLS.len(),
                -4i32..=4,
                -4i32..=4,
                0..Orient::ALL.len(),
                0..RAND_DESIGNATORS.len(),
                0..RAND_VALUES.len(),
            )
                .prop_map(|(symbol_idx, gx, gy, orient_idx, des_idx, val_idx)| {
                    RandPart {
                        symbol_idx,
                        gx,
                        gy,
                        orient_idx,
                        des_idx,
                        val_idx,
                    }
                }),
            1..=10,
        ),
        prop::collection::vec(
            (-4i32..=4, -4i32..=4, any::<bool>(), 1i32..=4)
                .prop_map(|(gx, gy, horiz, len)| RandWire { gx, gy, horiz, len }),
            0..=10,
        ),
        prop::collection::vec(
            (-4i32..=4, -4i32..=4, 0..RAND_LABELS.len()).prop_map(|(gx, gy, text_idx)| RandLabel {
                gx,
                gy,
                text_idx,
            }),
            0..=8,
        ),
    )
        .prop_flat_map(|(parts, wires, labels)| {
            let p_len = parts.len();
            let w_len = wires.len();
            let l_len = labels.len();
            (
                Just(RandSheet {
                    parts,
                    wires,
                    labels,
                }),
                Just((0..p_len).collect::<Vec<_>>()).prop_shuffle(),
                Just((0..w_len).collect::<Vec<_>>()).prop_shuffle(),
                prop::collection::vec(any::<bool>(), w_len),
                Just((0..l_len).collect::<Vec<_>>()).prop_shuffle(),
            )
                .prop_map(|(sheet, parts, wires, wire_flips, labels)| RandSheetCase {
                    sheet,
                    shuffled: SheetOrder {
                        parts,
                        wires,
                        wire_flips,
                        labels,
                    },
                })
        })
}

fn oracle_cmp_param_value(a: &ParamValue, b: &ParamValue) -> Ordering {
    let rank = |v: &ParamValue| match v {
        ParamValue::Real { .. } => 0u8,
        ParamValue::Int(_) => 1,
        ParamValue::Bool(_) => 2,
        ParamValue::Enum(_) => 3,
        ParamValue::Text(_) => 4,
    };
    rank(a).cmp(&rank(b)).then_with(|| match (a, b) {
        (ParamValue::Real { raw: ra, value: va }, ParamValue::Real { raw: rb, value: vb }) => {
            ra.as_bytes().cmp(rb.as_bytes()).then_with(|| va.cmp(vb))
        }
        (ParamValue::Int(x), ParamValue::Int(y)) => x.cmp(y),
        (ParamValue::Bool(x), ParamValue::Bool(y)) => x.cmp(y),
        (ParamValue::Enum(x), ParamValue::Enum(y)) | (ParamValue::Text(x), ParamValue::Text(y)) => {
            x.as_bytes().cmp(y.as_bytes())
        }
        _ => unreachable!(),
    })
}

fn oracle_cmp_params(a: Option<&Params>, b: Option<&Params>) -> Ordering {
    let mut ia = a.into_iter().flat_map(|m| m.iter());
    let mut ib = b.into_iter().flat_map(|m| m.iter());
    loop {
        match (ia.next(), ib.next()) {
            (Some((ka, va)), Some((kb, vb))) => {
                let ord = ka
                    .as_bytes()
                    .cmp(kb.as_bytes())
                    .then_with(|| oracle_cmp_param_value(va, vb));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
        }
    }
}

fn oracle_cmp_embedded_def(a: Option<&EmbeddedPartDef>, b: Option<&EmbeddedPartDef>) -> Ordering {
    let opt_str = |x: Option<&Arc<str>>, y: Option<&Arc<str>>| match (x, y) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(l), Some(r)) => l.as_bytes().cmp(r.as_bytes()),
    };
    let role_rank = |r: PinRole| match r {
        PinRole::Passive => 0u8,
        PinRole::Input => 1,
        PinRole::Output => 2,
        PinRole::Bidir => 3,
        PinRole::Power => 4,
        PinRole::Ground => 5,
        PinRole::NoConnect => 6,
    };
    let prim_rank = |k: PrimitiveKind| match k {
        PrimitiveKind::Resistor => 0u8,
        PrimitiveKind::Capacitor => 1,
        PrimitiveKind::Inductor => 2,
        PrimitiveKind::Potentiometer => 3,
        PrimitiveKind::VSource => 4,
        PrimitiveKind::ISource => 5,
        PrimitiveKind::Vcvs => 6,
        PrimitiveKind::Cccs => 7,
        PrimitiveKind::Vccs => 8,
        PrimitiveKind::Ccvs => 9,
        PrimitiveKind::Ground => 10,
        PrimitiveKind::Switch => 11,
        PrimitiveKind::Rail => 12,
    };
    let cmp_supply = |x: Option<&SupplyDecl>, y: Option<&SupplyDecl>| match (x, y) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(l), Some(r)) => l
            .pos
            .cmp(&r.pos)
            .then_with(|| l.neg.cmp(&r.neg))
            .then_with(|| l.implicit.cmp(&r.implicit)),
    };
    let cmp_kind = |x: &ParamKind, y: &ParamKind| {
        let rk = |k: &ParamKind| match k {
            ParamKind::Real { .. } => 0u8,
            ParamKind::Int { .. } => 1,
            ParamKind::Bool => 2,
            ParamKind::Enum(_) => 3,
            ParamKind::Text => 4,
        };
        rk(x).cmp(&rk(y)).then_with(|| match (x, y) {
            (
                ParamKind::Real {
                    unit: ua,
                    min: mina,
                    max: maxa,
                },
                ParamKind::Real {
                    unit: ub,
                    min: minb,
                    max: maxb,
                },
            ) => opt_str(ua.as_ref(), ub.as_ref())
                .then_with(|| mina.cmp(minb))
                .then_with(|| maxa.cmp(maxb)),
            (
                ParamKind::Int {
                    min: mina,
                    max: maxa,
                },
                ParamKind::Int {
                    min: minb,
                    max: maxb,
                },
            ) => mina.cmp(minb).then_with(|| maxa.cmp(maxb)),
            (ParamKind::Bool, ParamKind::Bool) | (ParamKind::Text, ParamKind::Text) => {
                Ordering::Equal
            }
            (ParamKind::Enum(va), ParamKind::Enum(vb)) => va
                .iter()
                .map(|s| s.as_bytes())
                .cmp(vb.iter().map(|s| s.as_bytes())),
            _ => unreachable!(),
        })
    };
    let cmp_sim = |x: &EmbeddedSimBinding, y: &EmbeddedSimBinding| {
        let rk = |s: &EmbeddedSimBinding| match s {
            EmbeddedSimBinding::None => 0u8,
            EmbeddedSimBinding::Primitive { .. } => 1,
            EmbeddedSimBinding::Model { .. } => 2,
            EmbeddedSimBinding::Subckt { .. } => 3,
        };
        rk(x).cmp(&rk(y)).then_with(|| match (x, y) {
            (EmbeddedSimBinding::None, EmbeddedSimBinding::None) => Ordering::Equal,
            (
                EmbeddedSimBinding::Primitive {
                    kind: ka,
                    terminals: ta,
                },
                EmbeddedSimBinding::Primitive {
                    kind: kb,
                    terminals: tb,
                },
            ) => prim_rank(*ka).cmp(&prim_rank(*kb)).then_with(|| ta.cmp(tb)),
            (
                EmbeddedSimBinding::Model {
                    spice_prefix: pa,
                    entry: ea,
                    terminals: ta,
                    spice: sa,
                    supply: sua,
                },
                EmbeddedSimBinding::Model {
                    spice_prefix: pb,
                    entry: eb,
                    terminals: tb,
                    spice: sb,
                    supply: sub,
                },
            ) => pa
                .cmp(pb)
                .then_with(|| ea.as_bytes().cmp(eb.as_bytes()))
                .then_with(|| ta.cmp(tb))
                .then_with(|| sa.as_bytes().cmp(sb.as_bytes()))
                .then_with(|| cmp_supply(sua.as_ref(), sub.as_ref())),
            (
                EmbeddedSimBinding::Subckt {
                    entry: ea,
                    terminals: ta,
                    spice: sa,
                    supply: sua,
                },
                EmbeddedSimBinding::Subckt {
                    entry: eb,
                    terminals: tb,
                    spice: sb,
                    supply: sub,
                },
            ) => ea
                .as_bytes()
                .cmp(eb.as_bytes())
                .then_with(|| ta.cmp(tb))
                .then_with(|| sa.as_bytes().cmp(sb.as_bytes()))
                .then_with(|| cmp_supply(sua.as_ref(), sub.as_ref())),
            _ => unreachable!(),
        })
    };

    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(a), Some(b)) => a
            .source_id
            .as_bytes()
            .cmp(b.source_id.as_bytes())
            .then_with(|| a.content_hash.cmp(&b.content_hash))
            .then_with(|| a.name.as_bytes().cmp(b.name.as_bytes()))
            .then_with(|| a.category.as_bytes().cmp(b.category.as_bytes()))
            .then_with(|| a.description.as_bytes().cmp(b.description.as_bytes()))
            .then_with(|| {
                a.designator_prefix
                    .as_bytes()
                    .cmp(b.designator_prefix.as_bytes())
            })
            .then_with(|| a.symbol.raw().cmp(&b.symbol.raw()))
            .then_with(|| {
                a.local_pins
                    .iter()
                    .map(|p| (p.x, p.y))
                    .cmp(b.local_pins.iter().map(|p| (p.x, p.y)))
            })
            .then_with(|| {
                (
                    a.local_bounds.min.x,
                    a.local_bounds.min.y,
                    a.local_bounds.max.x,
                    a.local_bounds.max.y,
                )
                    .cmp(&(
                        b.local_bounds.min.x,
                        b.local_bounds.min.y,
                        b.local_bounds.max.x,
                        b.local_bounds.max.y,
                    ))
            })
            .then_with(|| {
                for (pa, pb) in a.pins.iter().zip(b.pins.iter()) {
                    let ord = pa
                        .number
                        .as_bytes()
                        .cmp(pb.number.as_bytes())
                        .then_with(|| pa.name.as_bytes().cmp(pb.name.as_bytes()))
                        .then_with(|| role_rank(pa.role).cmp(&role_rank(pb.role)));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                a.pins.len().cmp(&b.pins.len())
            })
            .then_with(|| {
                for (pa, pb) in a.params.iter().zip(b.params.iter()) {
                    let ord = pa
                        .name
                        .as_bytes()
                        .cmp(pb.name.as_bytes())
                        .then_with(|| pa.label.as_bytes().cmp(pb.label.as_bytes()))
                        .then_with(|| cmp_kind(&pa.kind, &pb.kind))
                        .then_with(|| oracle_cmp_param_value(&pa.default, &pb.default))
                        .then_with(|| pa.optional.cmp(&pb.optional));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                a.params.len().cmp(&b.params.len())
            })
            .then_with(|| opt_str(a.primary_param.as_ref(), b.primary_param.as_ref()))
            .then_with(|| cmp_sim(&a.sim, &b.sim)),
    }
}

/// Independent CD18 pin comparison oracle using only public `Doc` and `SymbolLibrary` APIs.
fn oracle_cmp_pin(
    doc: &Doc,
    symbols: &SymbolLibrary,
    a: (PartId, u32),
    b: (PartId, u32),
) -> Ordering {
    let pa = doc.part(a.0).unwrap();
    let pb = doc.part(b.0).unwrap();
    let pin_num = |p: &Part, idx: u32| -> Option<&str> {
        symbols
            .try_get(p.symbol)
            .and_then(|d| d.pins.get(idx as usize))
            .map(|pin| pin.number)
    };
    let cmp_num = |na: Option<&str>, nb: Option<&str>| match (na, nb) {
        (Some(x), Some(y)) => cmp_natural(x, y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    };
    let at_a = doc.pins(a.0).unwrap()[a.1 as usize];
    let at_b = doc.pins(b.0).unwrap()[b.1 as usize];
    let body_a = doc.part_body(a.0).unwrap();
    let body_b = doc.part_body(b.0).unwrap();
    let pins_a = doc.pins(a.0).unwrap();
    let pins_b = doc.pins(b.0).unwrap();
    let params_a = doc.part_params(a.0);
    let params_b = doc.part_params(b.0);
    let def_a = doc.part_def_id(a.0).and_then(|id| doc.part_def(id));
    let def_b = doc.part_def_id(b.0).and_then(|id| doc.part_def(id));

    cmp_natural(&pa.designator, &pb.designator)
        .then_with(|| cmp_num(pin_num(pa, a.1), pin_num(pb, b.1)))
        .then_with(|| (at_a.x, at_a.y).cmp(&(at_b.x, at_b.y)))
        .then_with(|| pa.symbol.raw().cmp(&pb.symbol.raw()))
        .then_with(|| pa.value.as_bytes().cmp(pb.value.as_bytes()))
        .then_with(|| pa.orient.to_raw().cmp(&pb.orient.to_raw()))
        .then_with(|| {
            (body_a.min.x, body_a.min.y, body_a.max.x, body_a.max.y).cmp(&(
                body_b.min.x,
                body_b.min.y,
                body_b.max.x,
                body_b.max.y,
            ))
        })
        .then_with(|| {
            pins_a
                .iter()
                .map(|p| (p.x, p.y))
                .cmp(pins_b.iter().map(|p| (p.x, p.y)))
        })
        .then_with(|| (pa.at.x, pa.at.y).cmp(&(pb.at.x, pb.at.y)))
        .then_with(|| oracle_cmp_params(params_a, params_b))
        .then_with(|| oracle_cmp_embedded_def(def_a, def_b))
        .then_with(|| a.0.0.cmp(&b.0.0))
        .then_with(|| a.1.cmp(&b.1))
}

fn oracle_cmp_label(doc: &Doc, a: LabelId, b: LabelId) -> Ordering {
    let la = doc.label(a).unwrap();
    let lb = doc.label(b).unwrap();
    la.text
        .as_bytes()
        .cmp(lb.text.as_bytes())
        .then_with(|| (la.at.x, la.at.y).cmp(&(lb.at.x, lb.at.y)))
        .then_with(|| a.0.cmp(&b.0))
}

fn oracle_wire_tuple(w: Wire, id: WireId) -> WireTuple {
    let a = (w.a.x, w.a.y);
    let b = (w.b.x, w.b.y);
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    (lo, hi, id.0)
}

/// Content-and-geometry canonicalization for CINV3/CINV14: maps indistinguishable items (same
/// content and geometry) by ascending id within each tied group, as CINV3 specifies.
#[derive(Debug, PartialEq, Eq)]
struct CanonicalBindings {
    nets: Vec<CanonicalNet>,
}

#[derive(Debug, PartialEq, Eq)]
struct CanonicalNet {
    key: String,
    pins: Vec<(usize, u32)>,
    labels: Vec<usize>,
    ground: Vec<String>,
}

fn canonicalize_bindings(doc: &Doc, bindings: Bindings<'_>) -> CanonicalBindings {
    // Rank every live part by ALL stored content + geometry (including parameter overrides and
    // embedded definitions), breaking only truly identical ties by ascending PartId.
    let mut part_ids: Vec<PartId> = doc.parts().map(|(id, _)| id).collect();
    part_ids.sort_by(|&a, &b| {
        let pa = doc.part(a).unwrap();
        let pb = doc.part(b).unwrap();
        let body_a = doc.part_body(a).unwrap();
        let body_b = doc.part_body(b).unwrap();
        let pins_a = doc.pins(a).unwrap();
        let pins_b = doc.pins(b).unwrap();
        let def_a = doc.part_def_id(a).and_then(|id| doc.part_def(id));
        let def_b = doc.part_def_id(b).and_then(|id| doc.part_def(id));

        pa.symbol
            .raw()
            .cmp(&pb.symbol.raw())
            .then_with(|| (pa.at.x, pa.at.y).cmp(&(pb.at.x, pb.at.y)))
            .then_with(|| pa.orient.to_raw().cmp(&pb.orient.to_raw()))
            .then_with(|| pa.designator.as_bytes().cmp(pb.designator.as_bytes()))
            .then_with(|| pa.value.as_bytes().cmp(pb.value.as_bytes()))
            .then_with(|| {
                (body_a.min.x, body_a.min.y, body_a.max.x, body_a.max.y).cmp(&(
                    body_b.min.x,
                    body_b.min.y,
                    body_b.max.x,
                    body_b.max.y,
                ))
            })
            .then_with(|| {
                pins_a
                    .iter()
                    .map(|p| (p.x, p.y))
                    .cmp(pins_b.iter().map(|p| (p.x, p.y)))
            })
            .then_with(|| oracle_cmp_params(doc.part_params(a), doc.part_params(b)))
            .then_with(|| oracle_cmp_embedded_def(def_a, def_b))
            .then_with(|| a.0.cmp(&b.0))
    });
    let mut part_rank = BTreeMap::new();
    for (rank, id) in part_ids.into_iter().enumerate() {
        part_rank.insert(id.0, rank);
    }

    // Rank every live wire by normalized endpoints (lo, hi), breaking ties by ascending WireId.
    let mut wire_entries: Vec<_> = doc
        .wires()
        .map(|(id, &w)| {
            let (lo, hi, raw) = oracle_wire_tuple(w, id);
            ((lo, hi), raw)
        })
        .collect();
    wire_entries.sort();
    let mut wire_rank = BTreeMap::new();
    for (rank, (_, id)) in wire_entries.into_iter().enumerate() {
        wire_rank.insert(id, rank);
    }

    // Rank every live label by (text, x, y), breaking ties by ascending LabelId.
    let mut label_entries: Vec<_> = doc
        .labels()
        .map(|(id, l)| ((l.text.to_string(), l.at.x, l.at.y), id.0))
        .collect();
    label_entries.sort();
    let mut label_rank = BTreeMap::new();
    for (rank, (_, id)) in label_entries.into_iter().enumerate() {
        label_rank.insert(id, rank);
    }

    let nets = bindings
        .nets()
        .map(|n| {
            let key = match n.key {
                CircuitKey::Label(t) => format!("label:{t}"),
                CircuitKey::Pin { part, pin } => format!("pin:{}.{pin}", part_rank[&part.0]),
                CircuitKey::Wire(w) => format!("wire:{}", wire_rank[&w.0]),
            };
            let pins = n
                .pins
                .iter()
                .map(|&(p, idx)| (part_rank[&p.0], idx))
                .collect();
            let labels = n.labels.iter().map(|l| label_rank[&l.0]).collect();
            let ground = n
                .ground
                .iter()
                .map(|g| match g {
                    GroundEvidence::GroundSymbol(p) => format!("part:{}", part_rank[&p.0]),
                    GroundEvidence::ZeroLabel(l) => format!("label:{}", label_rank[&l.0]),
                })
                .collect();
            CanonicalNet {
                key,
                pins,
                labels,
                ground,
            }
        })
        .collect();

    CanonicalBindings { nets }
}

fn build_rand_doc(symbols: &SymbolLibrary, sheet: &RandSheet, order: &SheetOrder) -> Doc {
    // Use `Doc::from_items` so both insertion orders carry the exact same set of parts, wires
    // (modulo endpoint flip) and labels with identical revisions, even when random wires cross
    // pins or overlap.
    let part_items = order.parts.iter().map(|&idx| {
        let p = &sheet.parts[idx];
        let sym_id = symbols.by_name(RAND_SYMBOLS[p.symbol_idx]).unwrap();
        let sym = symbols.get(sym_id);
        let part = Part {
            symbol: sym_id,
            at: Pt {
                x: p.gx * STEP,
                y: p.gy * STEP,
            },
            orient: Orient::ALL[p.orient_idx],
            designator: Arc::from(RAND_DESIGNATORS[p.des_idx]),
            value: Arc::from(RAND_VALUES[p.val_idx]),
        };
        let local_pins: Vec<Pt> = sym.pins.iter().map(|pin| pin.at).collect();
        (part, local_pins, sym.bounds)
    });
    let wire_items = order.wires.iter().map(|&idx| {
        let w = &sheet.wires[idx];
        let a = Pt {
            x: w.gx * STEP,
            y: w.gy * STEP,
        };
        let b = if w.horiz {
            Pt {
                x: (w.gx + w.len) * STEP,
                y: w.gy * STEP,
            }
        } else {
            Pt {
                x: w.gx * STEP,
                y: (w.gy + w.len) * STEP,
            }
        };
        if order.wire_flips[idx] {
            Wire { a: b, b: a }
        } else {
            Wire { a, b }
        }
    });
    let label_items = order.labels.iter().map(|&idx| {
        let l = &sheet.labels[idx];
        Label {
            at: Pt {
                x: l.gx * STEP,
                y: l.gy * STEP,
            },
            text: Arc::from(RAND_LABELS[l.text_idx]),
        }
    });
    Doc::from_items(part_items, wire_items, label_items).expect("valid random sheet")
}

/// CINV14 property test:
/// - `(lineage, revision)` match required; divergent same-revision forks refused as `Stale`.
/// - Every live pin appears exactly once on the net connectivity reports, matching `net_of_pin`.
/// - Every live label appears exactly once on the net connectivity reports.
/// - Ground evidence is exactly the declared CK4 set (`SymbolClass::Ground` parts and `"0"`
///   labels), unaffected by name heuristics or `PowerRail` parts.
/// - Pins, labels and nets are strictly in CD18 order.
/// - Result equals a fresh `Circuit::build`, and is identical across shuffled insertion orders
///   after CINV3 id remapping.
#[test]
fn cinv14_bindings_invariants_and_shuffled_insertion_order_proptest() {
    let symbols = SymbolLibrary::builtin();
    let mut runner = proptest::test_runner::TestRunner::new(ProptestConfig::with_cases(64));

    runner
        .run(&rand_sheet_strategy(), |case| {
            let forward = SheetOrder {
                parts: (0..case.sheet.parts.len()).collect(),
                wires: (0..case.sheet.wires.len()).collect(),
                wire_flips: vec![false; case.sheet.wires.len()],
                labels: (0..case.sheet.labels.len()).collect(),
            };

            let doc_a = build_rand_doc(&symbols, &case.sheet, &forward);
            let doc_b = build_rand_doc(&symbols, &case.sheet, &case.shuffled);

            let circuit_a = Circuit::build(&doc_a, &symbols);
            let circuit_b = Circuit::build(&doc_b, &symbols);

            let bindings_a = circuit_a.bindings(&doc_a).expect("fresh bindings_a");
            let bindings_b = circuit_b.bindings(&doc_b).expect("fresh bindings_b");

            // 1. State identity: carries lineage & revision, refuses cross-document reads even
            //    when both documents reached the same revision number.
            prop_assert_eq!(bindings_a.lineage(), doc_a.lineage());
            prop_assert_eq!(bindings_a.revision(), doc_a.revision());
            prop_assert_eq!(doc_a.revision(), doc_b.revision());
            prop_assert!(circuit_a.bindings(&doc_b).is_err());
            prop_assert!(circuit_b.bindings(&doc_a).is_err());

            // 2. Fresh rebuild equality.
            let fresh_a = Circuit::build(&doc_a, &symbols);
            prop_assert_eq!(
                snapshot_bindings(bindings_a),
                snapshot_bindings(fresh_a.bindings(&doc_a).unwrap())
            );

            // 3. Every live pin appears exactly once on the connectivity-reported net; every
            //    live label appears exactly once; ground evidence matches independent CK4
            //    oracle; pins, labels and nets follow CD18 order.
            let nets: Vec<BoundNet<'_>> = bindings_a.nets().collect();
            prop_assert_eq!(nets.len(), bindings_a.net_count());
            prop_assert_eq!(nets.len(), doc_a.net_count());

            let mut seen_net_ids = BTreeSet::new();
            let mut seen_pins = BTreeSet::new();
            let mut seen_labels = BTreeSet::new();

            // Precompute wire-only anchor tuples per NetId for the net-order oracle.
            let mut min_wire_by_net: BTreeMap<NetId, WireTuple> = BTreeMap::new();
            for (wid, &w) in doc_a.wires() {
                let net_id = doc_a.net_of(wid).unwrap();
                let key = oracle_wire_tuple(w, wid);
                min_wire_by_net
                    .entry(net_id)
                    .and_modify(|cur| {
                        if key < *cur {
                            *cur = key;
                        }
                    })
                    .or_insert(key);
            }

            for (idx, net) in nets.iter().enumerate() {
                prop_assert!(seen_net_ids.insert(net.net));
                prop_assert_eq!(bindings_a.net_by_doc_id(net.net), Some(*net));
                prop_assert_eq!(bindings_a.net_by_key(net.key), Some(*net));

                // Pin ordering & membership oracle.
                for pair in net.pins.windows(2) {
                    prop_assert_eq!(
                        oracle_cmp_pin(&doc_a, &symbols, pair[0], pair[1]),
                        Ordering::Less
                    );
                }
                for &(pid, pin_idx) in net.pins {
                    prop_assert!(seen_pins.insert((pid.0, pin_idx)));
                    let pin_pt = doc_a.pins(pid).unwrap()[pin_idx as usize];
                    prop_assert_eq!(doc_a.net_at(pin_pt), Some(net.net));
                    prop_assert_eq!(bindings_a.net_of_pin(pid, pin_idx), Some(*net));
                }

                // Label ordering & membership oracle.
                for pair in net.labels.windows(2) {
                    prop_assert_eq!(oracle_cmp_label(&doc_a, pair[0], pair[1]), Ordering::Less);
                }
                for &lid in net.labels {
                    prop_assert!(seen_labels.insert(lid.0));
                    let l = doc_a.label(lid).unwrap();
                    prop_assert_eq!(doc_a.net_at(l.at), Some(net.net));
                }

                // Independent CK4 ground-evidence oracle.
                let mut expected_ground: Vec<GroundEvidence> = Vec::new();
                let mut seen_gnd_part = BTreeSet::new();
                for &(pid, _) in net.pins {
                    let part = doc_a.part(pid).unwrap();
                    if symbols.get(part.symbol).class == SymbolClass::Ground
                        && seen_gnd_part.insert(pid.0)
                    {
                        expected_ground.push(GroundEvidence::GroundSymbol(pid));
                    }
                }
                for &lid in net.labels {
                    if doc_a.label(lid).unwrap().text.as_ref() == "0" {
                        expected_ground.push(GroundEvidence::ZeroLabel(lid));
                    }
                }
                prop_assert_eq!(net.ground, expected_ground.as_slice());
                prop_assert_eq!(net.is_ground_reference(), !expected_ground.is_empty());

                // Net ordering oracle (pin nets -> label-only nets -> wire-only islands).
                if idx > 0 {
                    let prev = &nets[idx - 1];
                    let group = |n: &BoundNet<'_>| -> u8 {
                        if !n.pins.is_empty() {
                            0
                        } else if !n.labels.is_empty() {
                            1
                        } else {
                            2
                        }
                    };
                    let gp = group(prev);
                    let gc = group(net);
                    prop_assert!(gp <= gc);
                    if gp == gc {
                        let ord = match gc {
                            0 => oracle_cmp_pin(&doc_a, &symbols, prev.pins[0], net.pins[0]),
                            1 => oracle_cmp_label(&doc_a, prev.labels[0], net.labels[0]),
                            _ => min_wire_by_net[&prev.net].cmp(&min_wire_by_net[&net.net]),
                        };
                        prop_assert_eq!(ord, Ordering::Less);
                    }
                }
            }

            // Every live pin and label in doc_a was accounted for.
            let mut expected_pins = BTreeSet::new();
            for (pid, _) in doc_a.parts() {
                let count = doc_a.pins(pid).unwrap().len() as u32;
                for pin_idx in 0..count {
                    expected_pins.insert((pid.0, pin_idx));
                }
                prop_assert_eq!(bindings_a.net_of_pin(pid, count), None);
            }
            prop_assert_eq!(seen_pins, expected_pins);

            let expected_labels: BTreeSet<u32> = doc_a.labels().map(|(id, _)| id.0).collect();
            prop_assert_eq!(seen_labels, expected_labels);

            // 4. Shuffled insertion order yields identical bindings after CINV3 id remapping.
            prop_assert_eq!(
                canonicalize_bindings(&doc_a, bindings_a),
                canonicalize_bindings(&doc_b, bindings_b)
            );

            // 5. Same-revision divergent forks are told apart.
            let mut f1 = doc_a.fork();
            let mut f2 = doc_a.fork();
            add_label(&mut f1, Pt { x: 20 * STEP, y: 0 }, "FORK_1");
            add_label(&mut f2, Pt { x: 20 * STEP, y: 0 }, "FORK_2");
            prop_assert_eq!(f1.revision(), f2.revision());
            let cf1 = Circuit::build(&f1, &symbols);
            prop_assert!(cf1.bindings(&f1).is_ok());
            prop_assert!(cf1.bindings(&f2).is_err());

            Ok(())
        })
        .expect("CINV14 property test failed");
}
