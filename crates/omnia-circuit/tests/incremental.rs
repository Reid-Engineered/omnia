//! `CINV2`, `CINV4` and `CINV14` on a deliberately crowded lattice: after every edit, undo and redo
//! the incrementally maintained circuit, outline cache and journal must equal ones rebuilt from
//! scratch.
//!
//! The lattice is a few cells wide, so edits keep merging and splitting bare wire islands, moving
//! the anchor wire, connecting and stranding labels, colliding designators and label texts, and
//! changing which part comes first. Those are the facts `CB1`'s incremental paths carry over
//! rather than recompute.

use std::{
    collections::BTreeSet,
    sync::{Arc, Weak},
};

use omnia_circuit::{Circuit, CircuitKey, Fact, Journal, OutlineCache, SignedFact, Since};
use omnia_doc::{
    Change, Command, Doc, ItemId, Label, LabelId, Orient, PIN_LATTICE_NM, PartId, Pt, TextField,
    Wire, WireId, prefs::FollowPolicy,
};
use omnia_symbols::SymbolLibrary;
use proptest::prelude::*;

const STEP: i32 = PIN_LATTICE_NM;

const SYMBOLS: [&str; 3] = [
    "Resistor-IEEE-Standard",
    "Capacitor-IEEE-NonPolarized",
    "Ground-COM-General",
];
const DESIGNATORS: [&str; 7] = ["R1", "R2", "r2", "R10", "", "C1", "A1"];
const VALUES: [&str; 4] = ["1k", "10k", "oops", ""];
/// Label texts, some of them also designators, values or generated net names.
const TEXTS: [&str; 9] = ["A", "a", "B", "0", "GND", "N(R1.1)", "x y", "1k", "R1"];

#[derive(Debug, Clone)]
enum Op {
    Wire {
        x: i32,
        y: i32,
        len: i32,
        vertical: bool,
    },
    /// A run of collinear unit wires, which normalisation may merge into one.
    Run {
        x: i32,
        y: i32,
        count: i32,
    },
    Label {
        x: i32,
        y: i32,
        text: usize,
    },
    Part {
        symbol: usize,
        x: i32,
        y: i32,
        orient: usize,
        designator: usize,
        value: usize,
    },
    Delete {
        picks: Vec<usize>,
        with_wires: bool,
    },
    Move {
        picks: Vec<usize>,
        dx: i32,
        dy: i32,
        follow: bool,
    },
    SetDesignator {
        pick: usize,
        text: usize,
    },
    SetValue {
        pick: usize,
        text: usize,
    },
    SetLabel {
        pick: usize,
        text: usize,
    },
    GlobalLabel {
        x: i32,
        y: i32,
        text: usize,
        shape: usize,
        orient: usize,
    },
    SetLabelKind {
        pick: usize,
        global: bool,
        shape: usize,
        orient: usize,
    },
    /// Several edits as one transaction, so rows and ids freed by one step are reused by another.
    Batch {
        delete: Vec<usize>,
        label: (i32, i32, usize),
        wire: (i32, i32),
        part: (usize, i32, i32, usize),
    },
    Undo,
    Redo,
}

fn coordinate() -> impl Strategy<Value = i32> {
    0i32..7
}

fn op() -> impl Strategy<Value = Op> {
    let picks = || prop::collection::vec(0usize..64, 1..5);
    prop_oneof![
        5 => (coordinate(), coordinate(), 1i32..4, any::<bool>())
            .prop_map(|(x, y, len, vertical)| Op::Wire { x, y, len, vertical }),
        2 => (coordinate(), coordinate(), 2i32..5).prop_map(|(x, y, count)| Op::Run { x, y, count }),
        3 => (coordinate(), coordinate(), 0..TEXTS.len())
            .prop_map(|(x, y, text)| Op::Label { x, y, text }),
        3 => (0..SYMBOLS.len(), coordinate(), coordinate(), 0usize..8, 0..DESIGNATORS.len(), 0..VALUES.len())
            .prop_map(|(symbol, x, y, orient, designator, value)| Op::Part {
                symbol, x, y, orient, designator, value,
            }),
        3 => (picks(), any::<bool>()).prop_map(|(picks, with_wires)| Op::Delete { picks, with_wires }),
        4 => (picks(), -2i32..3, -2i32..3, any::<bool>())
            .prop_map(|(picks, dx, dy, follow)| Op::Move { picks, dx, dy, follow }),
        2 => (0usize..64, 0..DESIGNATORS.len()).prop_map(|(pick, text)| Op::SetDesignator { pick, text }),
        1 => (0usize..64, 0..VALUES.len()).prop_map(|(pick, text)| Op::SetValue { pick, text }),
        2 => (0usize..64, 0..TEXTS.len()).prop_map(|(pick, text)| Op::SetLabel { pick, text }),
        2 => (coordinate(), coordinate(), 0..TEXTS.len(), 0usize..5, 0usize..8)
            .prop_map(|(x, y, text, shape, orient)| Op::GlobalLabel { x, y, text, shape, orient }),
        2 => (0usize..64, any::<bool>(), 0usize..5, 0usize..8)
            .prop_map(|(pick, global, shape, orient)| Op::SetLabelKind { pick, global, shape, orient }),
        3 => (picks(), (coordinate(), coordinate(), 0..TEXTS.len()), (coordinate(), coordinate()),
              (0..SYMBOLS.len(), coordinate(), coordinate(), 0..DESIGNATORS.len()))
            .prop_map(|(delete, label, wire, part)| Op::Batch { delete, label, wire, part }),
        2 => Just(Op::Undo),
        1 => Just(Op::Redo),
    ]
}

fn at(x: i32, y: i32) -> Pt {
    Pt {
        x: x * STEP,
        y: y * STEP,
    }
}

fn items(doc: &Doc) -> Vec<ItemId> {
    doc.parts()
        .map(|(id, _)| ItemId::Part(id))
        .chain(doc.wires().map(|(id, _)| ItemId::Wire(id)))
        .chain(doc.labels().map(|(id, _)| ItemId::Label(id)))
        .collect()
}

fn chosen(doc: &Doc, picks: &[usize]) -> Vec<ItemId> {
    let all = items(doc);
    if all.is_empty() {
        return Vec::new();
    }
    let mut seen = BTreeSet::new();
    picks
        .iter()
        .map(|p| p % all.len())
        .filter(|i| seen.insert(*i))
        .map(|i| all[i])
        .collect()
}

fn nth<T: Copy>(ids: &[T], pick: usize) -> Option<T> {
    (!ids.is_empty()).then(|| ids[pick % ids.len()])
}

/// Applies `op`, returning `None` when it does not apply or the document refuses it.
fn perform(doc: &mut Doc, symbols: &SymbolLibrary, op: &Op) -> Option<Change> {
    let parts: Vec<PartId> = doc.parts().map(|(id, _)| id).collect();
    let labels: Vec<LabelId> = doc.labels().map(|(id, _)| id).collect();
    let command = match op {
        Op::Wire {
            x,
            y,
            len,
            vertical,
        } => {
            let a = at(*x, *y);
            let b = if *vertical {
                at(*x, y + len)
            } else {
                at(x + len, *y)
            };
            Command::AddWires(vec![Wire { a, b }])
        }
        Op::Run { x, y, count } => Command::AddWires(
            (0..*count)
                .map(|i| Wire {
                    a: at(x + i, *y),
                    b: at(x + i + 1, *y),
                })
                .collect(),
        ),
        Op::Label { x, y, text } => Command::AddLabel(Label {
            at: at(*x, *y),
            text: Arc::from(TEXTS[*text]),
        }),
        Op::GlobalLabel {
            x,
            y,
            text,
            shape,
            orient,
        } => Command::AddGlobalLabel {
            at: at(*x, *y),
            text: Arc::from(TEXTS[*text]),
            shape: omnia_doc::GlobalLabelShape::ALL[*shape],
            orient: Orient::ALL[*orient],
        },
        Op::SetLabelKind {
            pick,
            global,
            shape,
            orient,
        } => {
            let kind = if *global {
                omnia_doc::LabelKind::Global {
                    shape: omnia_doc::GlobalLabelShape::ALL[*shape],
                    orient: Orient::ALL[*orient],
                }
            } else {
                omnia_doc::LabelKind::Local
            };
            Command::SetLabelKind {
                label: nth(&labels, *pick)?,
                kind,
            }
        }
        Op::Part {
            symbol,
            x,
            y,
            orient,
            designator,
            value,
        } => symbols.place_command(
            symbols.by_name(SYMBOLS[*symbol]).expect("built-in symbol"),
            at(*x, *y),
            Orient::ALL[*orient],
            Arc::from(DESIGNATORS[*designator]),
            Arc::from(VALUES[*value]),
        ),
        Op::Delete { picks, with_wires } => Command::Delete {
            items: chosen(doc, picks),
            with_wires: *with_wires,
        },
        Op::Move {
            picks,
            dx,
            dy,
            follow,
        } => Command::Move {
            items: chosen(doc, picks),
            delta: at(*dx, *dy),
            follow: FollowPolicy::new(*follow, 10, false).expect("valid follow policy"),
        },
        Op::SetDesignator { pick, text } => Command::SetText {
            item: ItemId::Part(nth(&parts, *pick)?),
            field: TextField::Designator,
            text: Arc::from(DESIGNATORS[*text]),
        },
        Op::SetValue { pick, text } => Command::SetText {
            item: ItemId::Part(nth(&parts, *pick)?),
            field: TextField::Value,
            text: Arc::from(VALUES[*text]),
        },
        Op::SetLabel { pick, text } => Command::SetText {
            item: ItemId::Label(nth(&labels, *pick)?),
            field: TextField::Label,
            text: Arc::from(TEXTS[*text]),
        },
        Op::Batch {
            delete,
            label,
            wire,
            part,
        } => Command::Batch(vec![
            Command::Delete {
                items: chosen(doc, delete),
                with_wires: false,
            },
            symbols.place_command(
                symbols.by_name(SYMBOLS[part.0]).expect("built-in symbol"),
                at(part.1, part.2),
                Orient::IDENTITY,
                Arc::from(DESIGNATORS[part.3]),
                Arc::from("1k"),
            ),
            Command::AddWires(vec![Wire {
                a: at(wire.0, wire.1),
                b: at(wire.0 + 1, wire.1),
            }]),
            Command::AddLabel(Label {
                at: at(label.0, label.1),
                text: Arc::from(TEXTS[label.2]),
            }),
        ]),
        Op::Undo => return doc.undo(),
        Op::Redo => return doc.redo(),
    };
    doc.apply(command).ok()
}

fn check_circuit(inc: &Circuit, doc: &Doc, symbols: &SymbolLibrary) {
    let fresh = Circuit::build(doc, symbols);
    assert_eq!(inc.part_count(), fresh.part_count());
    assert_eq!(inc.pin_count(), fresh.pin_count());
    assert_eq!(inc.net_count(), fresh.net_count());
    let mut names = BTreeSet::new();
    for (a, b) in inc.net_rows().zip(fresh.net_rows()) {
        assert_eq!(inc.net_doc_id(a), fresh.net_doc_id(b), "CD18 net order");
        assert_eq!(inc.net_key(a), fresh.net_key(b));
        assert_eq!(inc.net_display_name(a), fresh.net_display_name(b));
        assert!(inc.net_candidate_names(a).eq(fresh.net_candidate_names(b)));
        assert_eq!(inc.net_kind(a), fresh.net_kind(b));
        assert_eq!(inc.net_kind_evidence(a), fresh.net_kind_evidence(b));
        assert_eq!(inc.net_flags(a), fresh.net_flags(b));
        assert_eq!(inc.net_pins(a), fresh.net_pins(b));
        assert_eq!(inc.net_labels(a), fresh.net_labels(b));
        assert_eq!(inc.net_ground_evidence(a), fresh.net_ground_evidence(b));
        assert_eq!(inc.net_by_key(inc.net_key(a)).map(|r| r.row()), Some(a));
        assert_eq!(inc.net_row_by_doc_id(inc.net_doc_id(a)), Some(a));
        for &pin in inc.net_pin_rows(a) {
            assert_eq!(inc.pin_net_row(pin), a);
        }
        names.insert(fresh.net_display_name(b).to_owned());
        names.extend(fresh.net_candidate_names(b).map(str::to_owned));
    }
    for name in names {
        let ids = |c: &Circuit| {
            c.nets_by_name(&name)
                .iter()
                .map(|&r| c.net_doc_id(r))
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(inc), ids(&fresh), "nets named {name:?}");
    }
    assert_eq!(inc.tier0_findings(), fresh.tier0_findings());
}

fn check_outline(cache: &OutlineCache, circuit: &Circuit, doc: &Doc, symbols: &SymbolLibrary) {
    let fresh = OutlineCache::build(circuit, doc, symbols);
    assert_eq!(cache.ordered_parts(), fresh.ordered_parts());
    for &row in fresh.ordered_parts() {
        assert_eq!(cache.cached_line(row), fresh.cached_line(row));
    }
}

/// `CINV4`: the journal's consolidated diff over one revision equals the diff of two snapshots.
fn snapshot_diff(before: &[Fact], after: &[Fact]) -> Vec<SignedFact> {
    let old: BTreeSet<&Fact> = before.iter().collect();
    let new: BTreeSet<&Fact> = after.iter().collect();
    let mut diff: Vec<SignedFact> = old
        .difference(&new)
        .map(|&f| SignedFact {
            fact: f.clone(),
            sign: -1,
        })
        .chain(new.difference(&old).map(|&f| SignedFact {
            fact: f.clone(),
            sign: 1,
        }))
        .collect();
    diff.sort_by(|a, b| a.fact.cmp(&b.fact));
    diff
}

fn run(ops: &[Op]) {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut journal = Journal::open(&circuit, &doc);
    let mut cache = OutlineCache::build(&circuit, &doc, &symbols);
    let opened = journal.revision();
    let first = Journal::snapshot_facts(&circuit, &doc);
    let mut previous = first.clone();
    // A ring small enough that most edits evict, so packed entries are freed and reused, and some
    // edits take the oversized path.
    let mut small = Journal::with_limits(&circuit, &doc, 3, 48);
    let mut history = vec![(opened, first.clone())];

    for op in ops {
        let Some(change) = perform(&mut doc, &symbols, op) else {
            continue;
        };
        let revision_before = journal.revision();
        circuit.update(&doc, &symbols, &change);
        journal.record(&circuit, &doc, &change);
        small.record(&circuit, &doc, &change);
        cache.update(&circuit, &doc, &symbols, &change);

        check_circuit(&circuit, &doc, &symbols);
        check_outline(&cache, &circuit, &doc, &symbols);
        let now = Journal::snapshot_facts(&circuit, &doc);
        assert_eq!(
            journal
                .consolidate_facts(revision_before, journal.revision())
                .expect("one revision is retained"),
            snapshot_diff(&previous, &now)
        );
        history.push((small.revision(), now.clone()));
        for (revision, then) in &history {
            if *revision >= small.base_revision() {
                assert_eq!(
                    small
                        .consolidate_facts(*revision, small.revision())
                        .expect("revisions from base are retained"),
                    snapshot_diff(then, &now)
                );
            }
        }
        history.retain(|(revision, _)| *revision >= small.base_revision());
        previous = now;
    }
    assert_eq!(
        journal
            .consolidate_facts(opened, journal.revision())
            .expect("the whole run is retained"),
        snapshot_diff(&first, &previous)
    );
}

fn cases() -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(192)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: cases(),
        ..ProptestConfig::default()
    })]

    #[test]
    fn cinv2_cinv4_crowded_lattice_edits_match_rebuild(ops in prop::collection::vec(op(), 1..60)) {
        run(&ops);
    }
}

/// Records a weak handle to every label payload reachable from `doc` or `since`.
fn watch_label_payloads(doc: &Doc, journal: &Journal, seen: &mut Vec<Weak<str>>) {
    seen.extend(doc.labels().map(|(_, label)| Arc::downgrade(&label.text)));
    let newest = journal.revision().saturating_sub(1);
    for from in [journal.base_revision(), newest.max(journal.base_revision())] {
        let Since::Delta { facts, .. } = journal.since(from) else {
            panic!("revisions from base are retained");
        };
        for signed in &facts {
            if let Fact::LabelText { text, .. } = &signed.fact {
                seen.push(Arc::downgrade(text));
            }
            if let Some(CircuitKey::Label(text)) = signed.fact.net_key() {
                seen.push(Arc::downgrade(text));
                if let Fact::NetName { name, .. } = &signed.fact {
                    seen.push(Arc::downgrade(name));
                }
            }
        }
    }
}

/// `CK8`: once the labels are gone and their history has left the ring, a journal that is still
/// alive keeps none of the label payloads it ever saw, whatever else shared their text, and
/// whether history left by eviction, by the oversized path or by reset, including a reset to a
/// state that lost labels the journal never saw removed.
fn retention(
    ops: &[Op],
    max_revisions: usize,
    max_facts: usize,
    reset_every: usize,
    drop_labels_unrecorded: bool,
) {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut journal = Journal::with_limits(&circuit, &doc, max_revisions, max_facts);
    let mut seen = Vec::new();
    for (step, op) in ops.iter().enumerate() {
        let Some(change) = perform(&mut doc, &symbols, op) else {
            continue;
        };
        circuit.update(&doc, &symbols, &change);
        journal.record(&circuit, &doc, &change);
        watch_label_payloads(&doc, &journal, &mut seen);
        if step % reset_every == reset_every - 1 {
            let labels: Vec<ItemId> = doc.labels().map(|(id, _)| ItemId::Label(id)).collect();
            if drop_labels_unrecorded && !labels.is_empty() {
                doc.apply(Command::Delete {
                    items: labels,
                    with_wires: false,
                })
                .expect("labels delete");
            }
            circuit = Circuit::build(&doc, &symbols);
            journal.reset(&circuit, &doc);
        }
    }

    let labels: Vec<ItemId> = doc.labels().map(|(id, _)| ItemId::Label(id)).collect();
    let mut finish = |doc: &mut Doc, journal: &mut Journal, command| {
        let change = doc.apply(command).expect("closing edit applies");
        circuit.update(doc, &symbols, &change);
        journal.record(&circuit, doc, &change);
    };
    if !labels.is_empty() {
        finish(
            &mut doc,
            &mut journal,
            Command::Delete {
                items: labels,
                with_wires: false,
            },
        );
        watch_label_payloads(&doc, &journal, &mut seen);
    }
    for i in 0..=max_revisions {
        let x = 100 + 3 * i32::try_from(i).expect("small ring");
        finish(
            &mut doc,
            &mut journal,
            Command::AddWires(vec![Wire {
                a: at(x, 100),
                b: at(x + 1, 100),
            }]),
        );
    }

    drop(doc);
    drop(circuit);
    for payload in seen {
        assert_eq!(
            payload.upgrade(),
            None,
            "a label payload outlived its history"
        );
    }
    assert!(journal.retained_revisions() <= max_revisions);
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: cases(),
        ..ProptestConfig::default()
    })]

    #[test]
    fn ck8_no_label_payload_outlives_its_history(
        ops in prop::collection::vec(op(), 1..40),
        max_revisions in 1usize..4,
        max_facts in prop::sample::select(vec![8usize, 48, 4_096]),
        reset_every in 5usize..60,
        drop_labels_unrecorded in any::<bool>(),
    ) {
        retention(&ops, max_revisions, max_facts, reset_every, drop_labels_unrecorded);
    }
}

/// Merging and splitting a long bare run keeps the CK1 anchor wire right, including when
/// normalisation rewrites the anchor itself.
#[test]
fn ck1_island_anchor_follows_merges_and_splits_of_a_bare_run() {
    let symbols = SymbolLibrary::builtin();
    let wires: Vec<Wire> = (0..64)
        .filter(|&i| i != 32)
        .map(|i| Wire {
            a: at(i, 0),
            b: at(i + 1, 0),
        })
        .collect();
    let mut doc = Doc::from_items([], wires, []).expect("chain fits");
    let mut circuit = Circuit::build(&doc, &symbols);
    let apply = |doc: &mut Doc, circuit: &mut Circuit, command| {
        let change = doc.apply(command).expect("edit applies");
        circuit.update(doc, &symbols, &change);
        check_circuit(circuit, doc, &symbols);
        let change = doc.undo().expect("undo applies");
        circuit.update(doc, &symbols, &change);
        check_circuit(circuit, doc, &symbols);
        let change = doc.redo().expect("redo applies");
        circuit.update(doc, &symbols, &change);
        check_circuit(circuit, doc, &symbols);
    };
    apply(
        &mut doc,
        &mut circuit,
        Command::AddWires(vec![Wire {
            a: at(32, 0),
            b: at(33, 0),
        }]),
    );
    let ids: Vec<WireId> = doc.wires().map(|(id, _)| id).collect();
    apply(
        &mut doc,
        &mut circuit,
        Command::Delete {
            items: vec![ItemId::Wire(ids[0])],
            with_wires: false,
        },
    );
}

/// `CK9`, `CINV2`: a label whose text equals the generated name of the pin net it joins leaves the
/// display name string unchanged but makes it document text, which the line form quotes. The
/// incremental outline cache has to restate the line.
#[test]
fn ck9_label_equal_to_generated_name_requotes_the_cached_line() {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    doc.apply(
        symbols.place_command(
            symbols
                .by_name("Resistor-IEEE-Standard")
                .expect("built-in symbol"),
            at(0, 0),
            Orient::IDENTITY,
            Arc::from("R1"),
            Arc::from("1k"),
        ),
    )
    .expect("part places");
    let pin = doc.pins(PartId(0)).expect("placed part has pins")[0];
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut cache = OutlineCache::build(&circuit, &doc, &symbols);
    let change = doc
        .apply(Command::AddLabel(Label {
            at: pin,
            text: Arc::from("N(R1.1)"),
        }))
        .expect("label places");
    circuit.update(&doc, &symbols, &change);
    cache.update(&circuit, &doc, &symbols, &change);
    let line = cache
        .cached_line(cache.ordered_parts()[0])
        .expect("line is cached");
    assert!(line.contains("1:\"N(R1.1)\""), "{line}");
    check_outline(&cache, &circuit, &doc, &symbols);
}
