//! C1.1 (`CD2`, `CINV12`, `PD8`, `XD7`): transaction-level `NetDelta` and surviving-item edit
//! lists (`modified`, `edited_parts`, `modified_wires`, `modified_labels`) across `apply`, `undo`
//! and `redo`.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use omnia_doc::{
    Change, Command, Doc, EmbeddedParamSpec, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding,
    FiniteF64, ItemId, Label, LabelId, MovedMember, NetId, NetMapping, NetMember, NetRenumber,
    Orient, PIN_LATTICE_NM, ParamKind, ParamValue, Params, Part, PartDefId, PartId, PinRole,
    PlaceDef, PrimitiveKind, Pt, Rect, SHEET_LIMIT_NM, SymbolId, TextField, Wire, WireId,
    parse_value, prefs::FollowPolicy,
};
use proptest::prelude::*;
use smallvec::SmallVec;

// ---- Independent CINV12 oracle (public Doc API only) ----------------------------------------

#[derive(Debug, Clone)]
struct DocOracleState {
    parts: BTreeMap<u32, (Part, Vec<Pt>, PartDefId, Params)>,
    wires: BTreeMap<u32, Wire>,
    labels: BTreeMap<u32, Label>,
    partition: BTreeMap<NetId, BTreeSet<NetMember>>,
}

impl DocOracleState {
    fn capture(doc: &Doc) -> Self {
        let mut parts = BTreeMap::new();
        let mut wires = BTreeMap::new();
        let mut labels = BTreeMap::new();
        let mut partition: BTreeMap<NetId, BTreeSet<NetMember>> = BTreeMap::new();

        for (id, part) in doc.parts() {
            let pins = doc.pins(id).expect("live part has pins").to_vec();
            let def_id = doc.part_def_id(id).expect("live part has def");
            let params = doc.part_params(id).expect("live part has params").clone();
            for (pin_idx, &at) in pins.iter().enumerate() {
                let net = doc.net_at(at).expect("live pin occupies a net");
                partition.entry(net).or_default().insert(NetMember::Pin {
                    part: id,
                    pin: u32::try_from(pin_idx).unwrap(),
                });
            }
            parts.insert(id.0, (part.clone(), pins, def_id, params));
        }
        for (id, &wire) in doc.wires() {
            let net = doc.net_of(id).expect("live wire belongs to a net");
            partition
                .entry(net)
                .or_default()
                .insert(NetMember::Wire(id));
            wires.insert(id.0, wire);
        }
        for (id, label) in doc.labels() {
            let net = doc.net_at(label.at).expect("live label occupies a net");
            partition
                .entry(net)
                .or_default()
                .insert(NetMember::Label(id));
            labels.insert(id.0, label.clone());
        }

        assert_eq!(
            partition.len(),
            doc.net_count(),
            "oracle partition net count must match Doc::net_count"
        );
        Self {
            parts,
            wires,
            labels,
            partition,
        }
    }

    fn net_of_member(&self, member: NetMember) -> Option<NetId> {
        for (&net, members) in &self.partition {
            if members.contains(&member) {
                return Some(net);
            }
        }
        None
    }
}

fn assert_strictly_ascending<T: Ord + std::fmt::Debug>(slice: &[T], name: &str) {
    for pair in slice.windows(2) {
        assert!(
            pair[0] < pair[1],
            "{name} must be strictly ascending & deduplicated: {pair:?}"
        );
    }
}

/// Checks every requirement of `CINV12`, `CD2`, and `PD8` for one transition `pre -> post`.
fn assert_cinv12(pre: &DocOracleState, post: &DocOracleState, doc: &Doc, change: &Change) {
    let delta = &change.net_delta;

    // 1. One-way rule (CD2) and validated no-op contract.
    assert!(
        delta.is_empty() || change.nets_changed,
        "CD2/CINV12: !net_delta.is_empty() must imply nets_changed; delta={delta:?}"
    );
    if change.dirty.is_none() {
        assert!(delta.is_empty(), "no-op must have empty net_delta");
        assert!(!change.nets_changed, "no-op must have nets_changed=false");
        assert!(change.added.is_empty());
        assert!(change.removed.is_empty());
        assert!(change.modified.is_empty());
        assert!(change.edited_parts.is_empty());
        assert!(change.modified_wires.is_empty());
        assert!(change.modified_labels.is_empty());
        assert_eq!(pre.partition, post.partition);
        return;
    }

    // 2. Deterministic ascending order and deduplication of every list.
    assert_strictly_ascending(
        &change.modified.iter().map(|id| id.0).collect::<Vec<_>>(),
        "change.modified",
    );
    assert_strictly_ascending(
        &change
            .edited_parts
            .iter()
            .map(|id| id.0)
            .collect::<Vec<_>>(),
        "change.edited_parts",
    );
    assert_strictly_ascending(
        &change
            .modified_wires
            .iter()
            .map(|id| id.0)
            .collect::<Vec<_>>(),
        "change.modified_wires",
    );
    assert_strictly_ascending(
        &change
            .modified_labels
            .iter()
            .map(|id| id.0)
            .collect::<Vec<_>>(),
        "change.modified_labels",
    );
    assert_strictly_ascending(&delta.retired, "net_delta.retired");
    assert_strictly_ascending(&delta.created, "net_delta.created");
    assert_strictly_ascending(
        &delta.labels.iter().map(|id| id.0).collect::<Vec<_>>(),
        "net_delta.labels",
    );
    assert_strictly_ascending(
        &delta.renumbered.iter().map(|r| r.from).collect::<Vec<_>>(),
        "net_delta.renumbered",
    );
    assert_strictly_ascending(
        &delta.moved.iter().map(|m| m.member).collect::<Vec<_>>(),
        "net_delta.moved",
    );
    assert_strictly_ascending(
        &delta.mapping.iter().map(|m| m.net).collect::<Vec<_>>(),
        "net_delta.mapping",
    );
    for m in &delta.mapping {
        assert!(!m.from.is_empty(), "mapping entry {m:?} must be non-empty");
        assert_strictly_ascending(&m.from, "net_delta.mapping[i].from");
    }
    for r in &delta.renumbered {
        assert_ne!(r.from, r.to, "renumbered must have from != to");
    }
    for mv in &delta.moved {
        assert_ne!(mv.from, mv.to, "moved must have from != to");
    }

    // 3. Surviving-item edit lists (`modified`, `edited_parts`, `modified_wires`,
    // `modified_labels`, `net_delta.labels`).
    let mut expected_modified = Vec::new();
    let mut expected_edited_parts = Vec::new();
    for (&raw_id, (pre_part, _, pre_def, pre_params)) in &pre.parts {
        if let Some((post_part, _, post_def, post_params)) = post.parts.get(&raw_id) {
            if pre_def != post_def || pre_params != post_params {
                expected_modified.push(PartId(raw_id));
            }
            if pre_part.designator != post_part.designator
                || pre_part.value != post_part.value
                || pre_part.at != post_part.at
                || pre_part.orient != post_part.orient
            {
                expected_edited_parts.push(PartId(raw_id));
            }
        }
    }
    assert_eq!(change.modified, expected_modified, "Change::modified");
    assert_eq!(
        change.edited_parts, expected_edited_parts,
        "Change::edited_parts"
    );

    let mut expected_modified_wires = Vec::new();
    for (&raw_id, pre_wire) in &pre.wires {
        if let Some(post_wire) = post.wires.get(&raw_id)
            && pre_wire != post_wire
        {
            expected_modified_wires.push(WireId(raw_id));
        }
    }
    assert_eq!(
        change.modified_wires, expected_modified_wires,
        "Change::modified_wires"
    );

    let mut expected_modified_labels = Vec::new();
    let mut expected_label_text = Vec::new();
    for (&raw_id, pre_label) in &pre.labels {
        if let Some(post_label) = post.labels.get(&raw_id) {
            let text_changed = pre_label.text != post_label.text;
            if text_changed || pre_label.at != post_label.at {
                expected_modified_labels.push(LabelId(raw_id));
            }
            if text_changed {
                expected_label_text.push(LabelId(raw_id));
            }
        }
    }
    assert_eq!(
        change.modified_labels, expected_modified_labels,
        "Change::modified_labels"
    );
    assert_eq!(delta.labels, expected_label_text, "net_delta.labels");

    // 4. `added` and `removed` membership check.
    let mut removed_members = BTreeSet::new();
    for &item in &change.removed {
        match item {
            ItemId::Part(id) => {
                let (_, pins, _, _) = pre
                    .parts
                    .get(&id.0)
                    .expect("removed part must have existed before");
                assert!(!post.parts.contains_key(&id.0));
                for pin_idx in 0..pins.len() {
                    removed_members.insert(NetMember::Pin {
                        part: id,
                        pin: u32::try_from(pin_idx).unwrap(),
                    });
                }
            }
            ItemId::Wire(id) => {
                assert!(pre.wires.contains_key(&id.0));
                assert!(!post.wires.contains_key(&id.0));
                removed_members.insert(NetMember::Wire(id));
            }
            ItemId::Label(id) => {
                assert!(pre.labels.contains_key(&id.0));
                assert!(!post.labels.contains_key(&id.0));
                removed_members.insert(NetMember::Label(id));
            }
        }
    }

    let mut added_members: Vec<(NetMember, NetId)> = Vec::new();
    for &item in &change.added {
        match item {
            ItemId::Part(id) => {
                assert!(!pre.parts.contains_key(&id.0));
                let pins = doc.pins(id).expect("added part exists in doc");
                for (pin_idx, &at) in pins.iter().enumerate() {
                    let net = doc.net_at(at).expect("added pin has net");
                    added_members.push((
                        NetMember::Pin {
                            part: id,
                            pin: u32::try_from(pin_idx).unwrap(),
                        },
                        net,
                    ));
                }
            }
            ItemId::Wire(id) => {
                assert!(!pre.wires.contains_key(&id.0));
                let net = doc.net_of(id).expect("added wire has net");
                added_members.push((NetMember::Wire(id), net));
            }
            ItemId::Label(id) => {
                assert!(!pre.labels.contains_key(&id.0));
                let label = doc.label(id).expect("added label exists in doc");
                let net = doc.net_at(label.at).expect("added label has net");
                added_members.push((NetMember::Label(id), net));
            }
        }
    }

    // `moved` must never name an added or removed member.
    let added_set: BTreeSet<NetMember> = added_members.iter().map(|&(m, _)| m).collect();
    for &MovedMember { member, .. } in &delta.moved {
        assert!(
            !removed_members.contains(&member),
            "moved must not contain removed member {member:?}"
        );
        assert!(
            !added_set.contains(&member),
            "moved must not contain added member {member:?}"
        );
    }

    // 5. CINV12 replay: apply `net_delta` (with `renumbered`) to `pre.partition`, and prove it
    // reproduces `post.partition` with exact `NetId`s.
    let mut sim = pre.partition.clone();

    // Step 1: remove removed members from their pre-command nets.
    for &m in &removed_members {
        let from = pre
            .net_of_member(m)
            .expect("removed member belonged to a pre net");
        assert!(
            sim.get_mut(&from).expect("pre net exists").remove(&m),
            "removed member {m:?} missing from pre net {from:?}"
        );
    }

    // Step 2: lift `moved` members out of their `from` pre-command nets.
    let mut in_transit = Vec::with_capacity(delta.moved.len());
    for &MovedMember { member, from, to } in &delta.moved {
        assert!(
            sim.get_mut(&from)
                .unwrap_or_else(|| panic!("moved from net {from:?} missing"))
                .remove(&member),
            "moved member {member:?} not in pre net {from:?}"
        );
        in_transit.push((member, to));
    }

    // Step 3: retire empty pre-command nets.
    for &net in &delta.retired {
        let members = sim
            .remove(&net)
            .unwrap_or_else(|| panic!("retired net {net:?} missing from pre partition"));
        assert!(
            members.is_empty(),
            "retired net {net:?} still holds members {members:?}"
        );
    }

    // Step 4: simultaneously remap `renumbered` nets.
    let mut renumbered_entries = Vec::with_capacity(delta.renumbered.len());
    for &NetRenumber { from, to } in &delta.renumbered {
        let members = sim
            .remove(&from)
            .unwrap_or_else(|| panic!("renumbered from net {from:?} missing"));
        assert!(
            !members.is_empty(),
            "renumbered net {from:?} -> {to:?} must be non-empty"
        );
        renumbered_entries.push((to, members));
    }
    for (to, members) in renumbered_entries {
        assert!(
            sim.insert(to, members).is_none(),
            "renumbered target {to:?} collided with live net"
        );
    }

    // Step 5: create newly allocated nets.
    for &net in &delta.created {
        assert!(
            sim.insert(net, BTreeSet::new()).is_none(),
            "created net {net:?} collided with live net"
        );
    }

    // Step 6: place `moved` and `added` members into their post-command nets.
    for (member, to) in in_transit {
        assert!(
            sim.get_mut(&to)
                .unwrap_or_else(|| panic!("moved target net {to:?} missing"))
                .insert(member),
            "duplicate moved member {member:?} in net {to:?}"
        );
    }
    for (member, to) in added_members {
        assert!(
            sim.get_mut(&to)
                .unwrap_or_else(|| panic!("added target net {to:?} missing"))
                .insert(member),
            "duplicate added member {member:?} in net {to:?}"
        );
    }

    assert_eq!(
        sim, post.partition,
        "CINV12: replaying net_delta must reproduce exact post partition and NetIds\ndelta={delta:?}"
    );

    // 6. Independently verify `net_delta.mapping` and `renumbered` minimality.
    let mut expected_renumbered = Vec::new();
    let mut unchanged_post = BTreeSet::new();
    for (&pre_id, pre_members) in &pre.partition {
        for (&post_id, post_members) in &post.partition {
            if pre_members == post_members {
                unchanged_post.insert(post_id);
                if pre_id != post_id {
                    expected_renumbered.push(NetRenumber {
                        from: pre_id,
                        to: post_id,
                    });
                }
                break;
            }
        }
    }
    expected_renumbered.sort_unstable_by_key(|r| r.from);
    assert_eq!(
        delta.renumbered, expected_renumbered,
        "net_delta.renumbered must match exact unchanged-membership bijection"
    );

    let mut expected_mapping = Vec::new();
    for (&post_id, post_members) in &post.partition {
        if unchanged_post.contains(&post_id) {
            continue;
        }
        let mut from: SmallVec<[NetId; 2]> = SmallVec::new();
        for &m in post_members {
            if let Some(pre_net) = pre.net_of_member(m) {
                from.push(pre_net);
            }
        }
        if !from.is_empty() {
            from.sort_unstable();
            from.dedup();
            expected_mapping.push(NetMapping { net: post_id, from });
        }
    }
    expected_mapping.sort_unstable_by_key(|m| m.net);
    assert_eq!(
        delta.mapping, expected_mapping,
        "net_delta.mapping must match every changed post net with surviving members"
    );
}

// ---- Fixture helpers ------------------------------------------------------------------------

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect::from_points(Pt { x: x0, y: y0 }, Pt { x: x1, y: y1 }).unwrap()
}

fn pt(x: i32, y: i32) -> Pt {
    Pt { x, y }
}

fn lpt(x: i32, y: i32) -> Pt {
    Pt {
        x: x * PIN_LATTICE_NM,
        y: y * PIN_LATTICE_NM,
    }
}

fn follow_policy(on: bool) -> FollowPolicy {
    FollowPolicy::new(on, 10, false).unwrap()
}

fn real(raw: &str, unit: Option<&str>) -> ParamValue {
    ParamValue::Real {
        raw: Arc::from(raw),
        value: parse_value(raw, unit).expect("valid test real"),
    }
}

fn resistor_def(
    source_id: &str,
    default_r: &str,
    local_pins: Vec<Pt>,
    local_bounds: Rect,
) -> EmbeddedPartDef {
    EmbeddedPartDef {
        source_id: source_id.into(),
        content_hash: None,
        name: "Resistor".into(),
        category: "Passives".into(),
        description: "Test resistor".into(),
        designator_prefix: "R".into(),
        symbol: SymbolId(0),
        local_pins,
        local_bounds,
        pins: vec![
            EmbeddedPin {
                number: "1".into(),
                name: "a".into(),
                role: PinRole::Passive,
            },
            EmbeddedPin {
                number: "2".into(),
                name: "b".into(),
                role: PinRole::Passive,
            },
        ],
        params: vec![
            EmbeddedParamSpec {
                name: "resistance".into(),
                label: "Resistance".into(),
                kind: ParamKind::Real {
                    unit: Some("ohm".into()),
                    min: Some(FiniteF64::new(1e-6).unwrap()),
                    max: None,
                },
                default: real(default_r, Some("ohm")),
                optional: false,
            },
            EmbeddedParamSpec {
                name: "tc1".into(),
                label: "Tempco".into(),
                kind: ParamKind::Real {
                    unit: Some("1/K".into()),
                    min: None,
                    max: None,
                },
                default: real("0", Some("1/K")),
                optional: true,
            },
        ],
        primary_param: Some("resistance".into()),
        sim: EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::Resistor,
            terminals: vec![0, 1],
        },
    }
}

fn make_part(at: Pt, orient: Orient, designator: &str, value: &str) -> Part {
    Part {
        symbol: SymbolId(0),
        at,
        orient,
        designator: designator.into(),
        value: value.into(),
    }
}

fn checked_apply(doc: &mut Doc, cmd: Command) -> Change {
    let pre = DocOracleState::capture(doc);
    let change = doc.apply(cmd).expect("command must succeed");
    let post = DocOracleState::capture(doc);
    assert_cinv12(&pre, &post, doc, &change);
    change
}

fn checked_undo(doc: &mut Doc) -> Change {
    let pre = DocOracleState::capture(doc);
    let change = doc.undo().expect("undo must exist");
    let post = DocOracleState::capture(doc);
    assert_cinv12(&pre, &post, doc, &change);
    change
}

fn checked_redo(doc: &mut Doc) -> Change {
    let pre = DocOracleState::capture(doc);
    let change = doc.redo().expect("redo must exist");
    let post = DocOracleState::capture(doc);
    assert_cinv12(&pre, &post, doc, &change);
    change
}

// ---- Targeted unit tests --------------------------------------------------------------------

#[test]
fn part_edit_lists_keep_pd8_modified_separate_from_edited_parts() {
    let mut doc = Doc::new();
    let local_pins = vec![pt(0, 0), pt(10, 0)];
    let local_bounds = rect(-5, -5, 15, 5);
    let def_10k = Arc::new(resistor_def(
        "omnia:r10k",
        "10k",
        local_pins.clone(),
        local_bounds,
    ));
    let def_22k = Arc::new(resistor_def(
        "omnia:r22k",
        "22k",
        local_pins.clone(),
        local_bounds,
    ));

    // Place modelled resistor R1 (default 10k), modelled resistor R2 (override 4.7k),
    // modelled resistor R3 (override 22k), and unmodelled part U1.
    let ItemId::Part(r1) = checked_apply(
        &mut doc,
        Command::PlacePart {
            part: make_part(pt(0, 0), Orient::IDENTITY, "R1", "10k"),
            local_pins: local_pins.clone(),
            local_bounds,
            def: PlaceDef::Embed(Arc::clone(&def_10k)),
            params: Params::new(),
        },
    )
    .added[0] else {
        unreachable!()
    };
    let mut p_r2 = Params::new();
    p_r2.insert("resistance".into(), real("4.7k", Some("ohm")));
    let ItemId::Part(r2) = checked_apply(
        &mut doc,
        Command::PlacePart {
            part: make_part(pt(100, 0), Orient::IDENTITY, "R2", "4.7k"),
            local_pins: local_pins.clone(),
            local_bounds,
            def: PlaceDef::Embed(Arc::clone(&def_10k)),
            params: p_r2,
        },
    )
    .added[0] else {
        unreachable!()
    };
    let mut p_r3 = Params::new();
    p_r3.insert("resistance".into(), real("22k", Some("ohm")));
    let ItemId::Part(r3) = checked_apply(
        &mut doc,
        Command::PlacePart {
            part: make_part(pt(200, 0), Orient::IDENTITY, "R3", "22k"),
            local_pins: local_pins.clone(),
            local_bounds,
            def: PlaceDef::Embed(Arc::clone(&def_10k)),
            params: p_r3,
        },
    )
    .added[0] else {
        unreachable!()
    };
    let ItemId::Part(u1) = checked_apply(
        &mut doc,
        Command::PlacePart {
            part: make_part(pt(300, 0), Orient::IDENTITY, "U1", "legacy"),
            local_pins: local_pins.clone(),
            local_bounds,
            def: PlaceDef::Unmodelled,
            params: Params::new(),
        },
    )
    .added[0] else {
        unreachable!()
    };

    // 1. Position-only move: ONLY in `edited_parts`, NEVER in `modified` (CINV12).
    let mv = checked_apply(
        &mut doc,
        Command::Move {
            items: vec![ItemId::Part(r1)],
            delta: pt(0, 20),
            follow: follow_policy(false),
        },
    );
    assert!(mv.modified.is_empty());
    assert_eq!(mv.edited_parts, vec![r1]);
    let mv_undo = checked_undo(&mut doc);
    assert!(mv_undo.modified.is_empty());
    assert_eq!(mv_undo.edited_parts, vec![r1]);
    let mv_redo = checked_redo(&mut doc);
    assert!(mv_redo.modified.is_empty());
    assert_eq!(mv_redo.edited_parts, vec![r1]);

    // 2. Orientation-only reorient: ONLY in `edited_parts`.
    let rot = checked_apply(
        &mut doc,
        Command::Reorient {
            items: vec![ItemId::Part(r1)],
            pivot: pt(0, 20),
            by: Orient::ALL[1],
            follow: follow_policy(false),
        },
    );
    assert!(rot.modified.is_empty());
    assert_eq!(rot.edited_parts, vec![r1]);

    // 3. Designator-only edit: ONLY in `edited_parts`.
    let des = checked_apply(
        &mut doc,
        Command::SetText {
            item: ItemId::Part(r1),
            field: TextField::Designator,
            text: "R10".into(),
        },
    );
    assert!(des.modified.is_empty());
    assert_eq!(des.edited_parts, vec![r1]);
    assert!(des.net_delta.is_empty());
    assert!(!des.nets_changed);

    // 4. Value-only edit on unmodelled part: ONLY in `edited_parts`.
    let uval = checked_apply(
        &mut doc,
        Command::SetText {
            item: ItemId::Part(u1),
            field: TextField::Value,
            text: "legacy2".into(),
        },
    );
    assert!(uval.modified.is_empty());
    assert_eq!(uval.edited_parts, vec![u1]);

    // 5. Non-primary `SetParam` (`tc1`): ONLY in `modified`, NOT in `edited_parts`.
    let tc1 = checked_apply(
        &mut doc,
        Command::SetParam {
            part: r1,
            name: "tc1".into(),
            value: Some(real("1e-3", Some("1/K"))),
        },
    );
    assert_eq!(tc1.modified, vec![r1]);
    assert!(tc1.edited_parts.is_empty());
    let tc1_undo = checked_undo(&mut doc);
    assert_eq!(tc1_undo.modified, vec![r1]);
    assert!(tc1_undo.edited_parts.is_empty());

    // 6. Primary `SetParam` (`resistance`): in BOTH `modified` and `edited_parts` (CD2).
    let prim = checked_apply(
        &mut doc,
        Command::SetParam {
            part: r1,
            name: "resistance".into(),
            value: Some(real("3.3k", Some("ohm"))),
        },
    );
    assert_eq!(prim.modified, vec![r1]);
    assert_eq!(prim.edited_parts, vec![r1]);
    // Reset to default via SetText(Value) -> primary sync -> BOTH `modified` and `edited_parts`.
    let sync = checked_apply(
        &mut doc,
        Command::SetText {
            item: ItemId::Part(r1),
            field: TextField::Value,
            text: "10k".into(),
        },
    );
    assert_eq!(sync.modified, vec![r1]);
    assert_eq!(sync.edited_parts, vec![r1]);

    // 7. `UpdatePartDef` (10k -> 22k):
    //    - r1 has no override -> def changed AND value changed ("10k" -> "22k"): BOTH lists
    //    - r2 has 4.7k override -> def changed, value stays "4.7k": ONLY `modified`
    //    - r3 has 22k override -> def changed, override pruned, value stays "22k": ONLY `modified`
    let d_from = doc.part_def_id(r1).unwrap();
    let upd = checked_apply(
        &mut doc,
        Command::UpdatePartDef {
            from: d_from,
            to: def_22k,
        },
    );
    assert_eq!(upd.modified, vec![r1, r2, r3]);
    assert_eq!(upd.edited_parts, vec![r1]);
    let upd_undo = checked_undo(&mut doc);
    assert_eq!(upd_undo.modified, vec![r1, r2, r3]);
    assert_eq!(upd_undo.edited_parts, vec![r1]);
    let upd_redo = checked_redo(&mut doc);
    assert_eq!(upd_redo.modified, vec![r1, r2, r3]);
    assert_eq!(upd_redo.edited_parts, vec![r1]);
}

#[test]
fn label_rename_without_moves_and_self_cancelling_batch_cd2() {
    let mut doc = Doc::new();
    checked_apply(
        &mut doc,
        Command::AddWires(vec![Wire {
            a: lpt(0, 0),
            b: lpt(4, 0),
        }]),
    );
    let ItemId::Label(l0) = checked_apply(
        &mut doc,
        Command::AddLabel(Label {
            at: lpt(0, 0),
            text: "A".into(),
        }),
    )
    .added[0] else {
        unreachable!()
    };

    // Rename A -> B: no member changes net, but `net_delta.labels` and `modified_labels` name `l0`.
    let ren = checked_apply(
        &mut doc,
        Command::SetText {
            item: ItemId::Label(l0),
            field: TextField::Label,
            text: "B".into(),
        },
    );
    assert_eq!(ren.modified_labels, vec![l0]);
    assert_eq!(ren.net_delta.labels, vec![l0]);
    assert!(ren.net_delta.retired.is_empty());
    assert!(ren.net_delta.created.is_empty());
    assert!(ren.net_delta.mapping.is_empty());
    assert!(ren.net_delta.moved.is_empty());
    assert!(ren.net_delta.renumbered.is_empty());
    assert!(!ren.net_delta.is_empty());
    assert!(ren.nets_changed);

    // Undo and redo report the same label text change.
    let u = checked_undo(&mut doc);
    assert_eq!(u.net_delta.labels, vec![l0]);
    assert_eq!(u.modified_labels, vec![l0]);
    let r = checked_redo(&mut doc);
    assert_eq!(r.net_delta.labels, vec![l0]);
    assert_eq!(r.modified_labels, vec![l0]);

    // CD2 explicit example: a batch that changes a label from B -> C -> B sets `nets_changed`
    // with an empty `net_delta` (and empty `modified_labels`).
    let roundtrip = checked_apply(
        &mut doc,
        Command::Batch(vec![
            Command::SetText {
                item: ItemId::Label(l0),
                field: TextField::Label,
                text: "C".into(),
            },
            Command::SetText {
                item: ItemId::Label(l0),
                field: TextField::Label,
                text: "B".into(),
            },
        ]),
    );
    assert!(roundtrip.nets_changed);
    assert!(roundtrip.net_delta.is_empty());
    assert!(roundtrip.modified_labels.is_empty());
    checked_undo(&mut doc);
    checked_redo(&mut doc);
}

#[test]
fn isolated_part_move_reports_freelist_net_renumbering() {
    let mut doc = Doc::new();
    let ItemId::Part(p0) = checked_apply(
        &mut doc,
        Command::PlacePart {
            part: make_part(lpt(0, 0), Orient::IDENTITY, "R1", "10k"),
            local_pins: vec![lpt(0, 0), lpt(2, 0)],
            local_bounds: rect(-100, -100, 100, 100),
            def: PlaceDef::Unmodelled,
            params: Params::new(),
        },
    )
    .added[0] else {
        unreachable!()
    };

    let n0_before = doc.net_at(doc.pins(p0).unwrap()[0]).unwrap();
    let n1_before = doc.net_at(doc.pins(p0).unwrap()[1]).unwrap();
    assert_ne!(n0_before, n1_before);

    // Moving an isolated 2-pin part detaches both nets (pushing n0, then n1 onto free_nets) and
    // reattaches them (popping n1 for pin 0, then n0 for pin 1) -> pure NetId swap!
    let mv = checked_apply(
        &mut doc,
        Command::Move {
            items: vec![ItemId::Part(p0)],
            delta: lpt(0, 4),
            follow: follow_policy(false),
        },
    );
    assert_eq!(mv.edited_parts, vec![p0]);
    assert!(mv.modified.is_empty());
    assert!(mv.net_delta.retired.is_empty());
    assert!(mv.net_delta.created.is_empty());
    assert!(mv.net_delta.mapping.is_empty());
    assert!(mv.net_delta.moved.is_empty());
    assert_eq!(
        mv.net_delta.renumbered,
        vec![
            NetRenumber {
                from: n0_before,
                to: n1_before,
            },
            NetRenumber {
                from: n1_before,
                to: n0_before,
            },
        ]
    );
    assert!(mv.nets_changed);

    checked_undo(&mut doc);
    checked_redo(&mut doc);
}

#[test]
fn wire_split_merge_transform_and_label_bridge_deltas() {
    let mut doc = Doc::new();
    let ItemId::Wire(w0) = checked_apply(
        &mut doc,
        Command::AddWires(vec![Wire {
            a: lpt(0, 0),
            b: lpt(4, 0),
        }]),
    )
    .added[0] else {
        unreachable!()
    };

    // Split w0 by placing a label on its interior -> w0 keeps its id with shorter geometry.
    let split_by_label = checked_apply(
        &mut doc,
        Command::AddLabel(Label {
            at: lpt(2, 0),
            text: "VCC".into(),
        }),
    );
    assert_eq!(split_by_label.modified_wires, vec![w0]);
    let split_undo = checked_undo(&mut doc);
    assert_eq!(split_undo.modified_wires, vec![w0]);
    let split_redo = checked_redo(&mut doc);
    assert_eq!(split_redo.modified_wires, vec![w0]);

    // Add a second wire labelled GND and bridge VCC <-> GND, then delete the bridge.
    checked_apply(
        &mut doc,
        Command::AddWires(vec![Wire {
            a: lpt(0, 4),
            b: lpt(4, 4),
        }]),
    );
    checked_apply(
        &mut doc,
        Command::AddLabel(Label {
            at: lpt(2, 4),
            text: "GND".into(),
        }),
    );
    let bridge = checked_apply(
        &mut doc,
        Command::AddWires(vec![Wire {
            a: lpt(0, 0),
            b: lpt(0, 4),
        }]),
    );
    assert_eq!(bridge.net_delta.retired.len(), 1);
    assert_eq!(bridge.net_delta.mapping.len(), 1);
    assert_eq!(bridge.net_delta.mapping[0].from.len(), 2);
    let ItemId::Wire(bridge_id) = bridge.added[0] else {
        unreachable!()
    };

    // Delete bridge -> re-flood splits VCC and GND back apart.
    let del_bridge = checked_apply(
        &mut doc,
        Command::Delete {
            items: vec![ItemId::Wire(bridge_id)],
            with_wires: false,
        },
    );
    assert_eq!(del_bridge.net_delta.created.len(), 1);
    assert!(!del_bridge.net_delta.moved.is_empty());
    checked_undo(&mut doc);
    checked_redo(&mut doc);

    // Combined Transform (translate + rotate) and its DeleteRemove/DeleteRestore undo path.
    let all_items: Vec<ItemId> = doc
        .wires()
        .map(|(id, _)| ItemId::Wire(id))
        .chain(doc.labels().map(|(id, _)| ItemId::Label(id)))
        .collect();
    let xf = checked_apply(
        &mut doc,
        Command::Transform {
            items: all_items,
            delta: lpt(2, 2),
            pivot: lpt(0, 0),
            by: Orient::ALL[1],
            follow: follow_policy(false),
        },
    );
    assert!(!xf.modified_wires.is_empty());
    assert!(!xf.modified_labels.is_empty());
    let xf_undo = checked_undo(&mut doc);
    assert_eq!(xf_undo.modified_wires, xf.modified_wires);
    assert_eq!(xf_undo.modified_labels, xf.modified_labels);
    let xf_redo = checked_redo(&mut doc);
    assert_eq!(xf_redo.modified_wires, xf.modified_wires);
    assert_eq!(xf_redo.modified_labels, xf.modified_labels);
}

#[test]
fn cd18_changes_report_lineage_even_for_equal_revision_forks() {
    let mut doc = Doc::new();
    let applied = checked_apply(
        &mut doc,
        Command::AddLabel(Label {
            at: Pt::ZERO,
            text: "SIG".into(),
        }),
    );
    let undone = checked_undo(&mut doc);
    let redone = checked_redo(&mut doc);
    let noop = checked_apply(&mut doc, Command::Batch(vec![]));
    for change in [&applied, &undone, &redone, &noop] {
        assert_eq!(change.lineage, doc.lineage());
    }
    let mut fork = doc.fork();
    let fork_noop = checked_apply(&mut fork, Command::Batch(vec![]));
    assert_eq!(noop.revision, redone.revision);
    assert_eq!(noop.revision, fork_noop.revision);
    assert_eq!(fork_noop.lineage, fork.lineage());
    assert_ne!(noop.lineage, fork_noop.lineage);
}

#[test]
fn refused_batch_and_fork_preserve_clean_delta_recorder() {
    let mut doc = Doc::new();
    checked_apply(
        &mut doc,
        Command::AddWires(vec![Wire {
            a: lpt(0, 0),
            b: lpt(2, 0),
        }]),
    );

    let before = doc.fork();
    let pre = DocOracleState::capture(&doc);
    // CINV12: replacing the original wire and then refusing must preserve its handle.
    let err = doc.apply(Command::Batch(vec![
        Command::AddWires(vec![Wire {
            a: lpt(2, 0),
            b: lpt(4, 0),
        }]),
        Command::AddLabel(Label {
            at: lpt(0, 0),
            text: "VCC".into(),
        }),
        Command::AddWires(vec![Wire {
            a: Pt::ZERO,
            b: Pt::ZERO,
        }]),
    ]));
    assert!(err.is_err());
    assert_eq!(doc, before);
    assert_eq!(doc.revision(), before.revision());
    assert_eq!(DocOracleState::capture(&doc).partition, pre.partition);

    // Subsequent edit on original and on fork must produce exact CINV12 deltas.
    let mut forked = doc.fork();
    checked_apply(
        &mut doc,
        Command::AddLabel(Label {
            at: lpt(0, 0),
            text: "SIG".into(),
        }),
    );
    checked_apply(
        &mut forked,
        Command::AddWires(vec![Wire {
            a: lpt(0, 2),
            b: lpt(2, 2),
        }]),
    );
}

fn assert_refused_nested_batch_preserves_net_ids(x: i32, reverse: bool) {
    let wire_at = |y| Wire {
        a: lpt(x, y),
        b: lpt(x + 2, y),
    };
    let place = |y| Command::PlacePart {
        part: make_part(lpt(x, y), Orient::IDENTITY, "P", ""),
        local_pins: vec![Pt::ZERO],
        local_bounds: rect(
            -PIN_LATTICE_NM,
            -PIN_LATTICE_NM,
            PIN_LATTICE_NM,
            PIN_LATTICE_NM,
        ),
        def: PlaceDef::Unmodelled,
        params: Params::new(),
    };
    let mut doc = Doc::new();
    let mut wires = vec![wire_at(0), wire_at(4), wire_at(8), wire_at(12), wire_at(16)];
    if reverse {
        wires.reverse();
    }
    let added: Vec<_> = wires
        .into_iter()
        .flat_map(|wire| checked_apply(&mut doc, Command::AddWires(vec![wire])).added)
        .collect();
    checked_apply(
        &mut doc,
        Command::Delete {
            items: added[3..].to_vec(),
            with_wires: false,
        },
    );
    let part = checked_apply(&mut doc, place(20)).added[0];
    checked_apply(
        &mut doc,
        Command::AddLabel(Label {
            at: lpt(x, 20),
            text: "SIG".into(),
        }),
    );
    // Leave two free net slots so the refused batch must restore their allocation order.
    let temporary = checked_apply(&mut doc, Command::AddWires(vec![wire_at(24), wire_at(28)]));
    checked_apply(
        &mut doc,
        Command::Delete {
            items: temporary.added,
            with_wires: false,
        },
    );
    let mut before = doc.fork();
    let pre = DocOracleState::capture(&doc);
    let result = doc.apply(Command::Batch(vec![
        Command::AddWires(vec![wire_at(32)]),
        Command::Batch(vec![
            place(36),
            Command::Delete {
                items: added[..3].to_vec(),
                with_wires: false,
            },
            Command::Move {
                items: vec![part],
                delta: lpt(2, 0),
                follow: follow_policy(false),
            },
            Command::AddWires(vec![Wire {
                a: Pt::ZERO,
                b: Pt::ZERO,
            }]),
        ]),
    ]));
    assert_eq!(result, Err(omnia_doc::CommandError::InvalidWire));
    assert_eq!(doc, before);
    assert_eq!(doc.revision(), before.revision());
    assert_eq!(DocOracleState::capture(&doc).partition, pre.partition);

    let next = Command::AddWires(vec![wire_at(40), wire_at(44), wire_at(48)]);
    let expected = checked_apply(&mut before, next.clone());
    let actual = checked_apply(&mut doc, next);
    assert_eq!(actual.net_delta, expected.net_delta);
    assert_eq!(
        DocOracleState::capture(&doc).partition,
        DocOracleState::capture(&before).partition
    );
    checked_undo(&mut doc);
    checked_redo(&mut doc);
}

#[test]
fn cinv12_refused_nested_batch_preserves_net_ids() {
    assert_refused_nested_batch_preserves_net_ids(0, false);
}

#[test]
fn large_batches_spill_indexes_and_batch_add_plus_edit_stays_in_added() {
    let mut doc = Doc::new();
    let local_pins = vec![pt(0, 0), pt(10, 0)];
    let local_bounds = rect(-5, -5, 15, 5);
    let def_10k = Arc::new(resistor_def(
        "omnia:r10k-batch",
        "10k",
        local_pins.clone(),
        local_bounds,
    ));

    // Place 24 parts, 24 wires and 24 labels in one batch (> 16 threshold for lazy spill maps).
    let mut setup = Vec::new();
    for i in 0..24i32 {
        setup.push(Command::PlacePart {
            part: make_part(lpt(i * 4, 0), Orient::IDENTITY, &format!("R{i}"), "10k"),
            local_pins: local_pins.clone(),
            local_bounds,
            def: PlaceDef::Embed(Arc::clone(&def_10k)),
            params: Params::new(),
        });
        setup.push(Command::AddWires(vec![Wire {
            a: lpt(i * 4, 4),
            b: lpt(i * 4 + 2, 4),
        }]));
        setup.push(Command::AddLabel(Label {
            at: lpt(i * 4, 4),
            text: format!("N{i}").into(),
        }));
    }
    let c_setup = checked_apply(&mut doc, Command::Batch(setup));
    assert_eq!(c_setup.added.len(), 72);
    assert!(c_setup.modified.is_empty());
    assert!(c_setup.edited_parts.is_empty());
    assert!(c_setup.modified_wires.is_empty());
    assert!(c_setup.modified_labels.is_empty());

    // Move all 72 items in one command (> 16 parts/wires/labels -> exercises all spill maps and
    // > 8 net-pair transitions in `finish_tx`).
    let all = all_live_ids(&doc);
    let c_move = checked_apply(
        &mut doc,
        Command::Move {
            items: all,
            delta: lpt(0, 2),
            follow: follow_policy(false),
        },
    );
    assert_eq!(c_move.edited_parts.len(), 24);
    assert_eq!(c_move.modified_wires.len(), 24);
    assert_eq!(c_move.modified_labels.len(), 24);
    assert!(c_move.modified.is_empty());
    checked_undo(&mut doc);
    checked_redo(&mut doc);

    // Batch that adds a part AND immediately modifies it via `SetParam` + `Move`:
    // the new part did not exist before the transaction, so it stays in `added` only.
    let next_part_id = PartId(doc.parts().count() as u32);
    let c_add_edit = checked_apply(
        &mut doc,
        Command::Batch(vec![
            Command::PlacePart {
                part: make_part(lpt(200, 0), Orient::IDENTITY, "RNEW", "10k"),
                local_pins: local_pins.clone(),
                local_bounds,
                def: PlaceDef::Embed(Arc::clone(&def_10k)),
                params: Params::new(),
            },
            Command::SetParam {
                part: next_part_id,
                name: "resistance".into(),
                value: Some(real("4.7k", Some("ohm"))),
            },
            Command::Move {
                items: vec![ItemId::Part(next_part_id)],
                delta: lpt(0, 2),
                follow: follow_policy(false),
            },
        ]),
    );
    assert_eq!(c_add_edit.added, vec![ItemId::Part(next_part_id)]);
    assert!(c_add_edit.modified.is_empty());
    assert!(c_add_edit.edited_parts.is_empty());
    checked_undo(&mut doc);
    checked_redo(&mut doc);

    // Slot reuse + renumber + retire + create in one batch:
    // delete wire 0..2 and label 0..2, move remaining wires to join adjacent nets, add new wire.
    let mut churn = vec![
        Command::Delete {
            items: vec![
                ItemId::Wire(WireId(0)),
                ItemId::Label(LabelId(0)),
                ItemId::Wire(WireId(1)),
                ItemId::Label(LabelId(1)),
            ],
            with_wires: false,
        },
        Command::AddWires(vec![Wire {
            a: lpt(500, 0),
            b: lpt(502, 0),
        }]),
    ];
    // Rename 10 labels onto the same net "BUS" to force > 8 distinct pre->post net transitions.
    for i in 2..12u32 {
        churn.push(Command::SetText {
            item: ItemId::Label(LabelId(i)),
            field: TextField::Label,
            text: "BUS".into(),
        });
    }
    let c_churn = checked_apply(&mut doc, Command::Batch(churn));
    assert_eq!(c_churn.net_delta.labels.len(), 10);
    assert!(!c_churn.net_delta.mapping.is_empty());
    checked_undo(&mut doc);
    checked_redo(&mut doc);
}

// ---- T5.1-style random generator property test for CINV12 -----------------------------------

#[derive(Debug, Clone)]
enum GenStep {
    PlacePart {
        x: i32,
        y: i32,
        orient: u8,
        zero_pins: bool,
        invalid_oob: bool,
    },
    PlaceModelled {
        x: i32,
        y: i32,
        orient: u8,
        kind: u8,
        override_val: u8,
    },
    AddWires {
        x: i32,
        y: i32,
        len: i32,
        horiz: bool,
        bad_diag: bool,
    },
    AddLabel {
        x: i32,
        y: i32,
        net: u8,
    },
    Move {
        pick: usize,
        count: usize,
        dx: i32,
        dy: i32,
        follow: bool,
    },
    Reorient {
        pick: usize,
        px: i32,
        py: i32,
        orient: u8,
        follow: bool,
    },
    Transform {
        pick: usize,
        dx: i32,
        dy: i32,
        px: i32,
        py: i32,
        orient: u8,
        follow: bool,
    },
    DragSegment {
        pick: usize,
        offset: i32,
    },
    Delete {
        pick: usize,
        count: usize,
        with_wires: bool,
    },
    SetText {
        pick: usize,
        field: u8,
        net: u8,
    },
    SetParam {
        pick: usize,
        param_kind: u8,
        val_kind: u8,
    },
    UpdatePartDef {
        pick: usize,
        variant: u8,
    },
    PasteLive {
        pick: usize,
        tx: i32,
        ty: i32,
    },
    Batch {
        pick: usize,
        dx: i32,
        mode: u8,
    },
    Undo,
    Redo,
}

fn gen_step() -> impl Strategy<Value = GenStep> {
    prop_oneof![
        3 => (-3i32..=3, -3i32..=3, 0u8..8, prop::bool::weighted(0.15), prop::bool::weighted(0.08))
            .prop_map(|(x, y, orient, zero_pins, invalid_oob)| GenStep::PlacePart {
                x, y, orient, zero_pins, invalid_oob
            }),
        3 => (-3i32..=3, -3i32..=3, 0u8..8, 0u8..3, 0u8..3)
            .prop_map(|(x, y, orient, kind, override_val)| GenStep::PlaceModelled {
                x, y, orient, kind, override_val
            }),
        4 => (-3i32..=3, -3i32..=3, 1i32..=3, any::<bool>(), prop::bool::weighted(0.08))
            .prop_map(|(x, y, len, horiz, bad_diag)| GenStep::AddWires {
                x, y, len, horiz, bad_diag
            }),
        3 => (-3i32..=3, -3i32..=3, 0u8..4)
            .prop_map(|(x, y, net)| GenStep::AddLabel { x, y, net }),
        3 => (0usize..24, 1usize..=3, -2i32..=2, -2i32..=2, any::<bool>())
            .prop_map(|(pick, count, dx, dy, follow)| GenStep::Move {
                pick, count, dx, dy, follow
            }),
        2 => (0usize..24, -2i32..=2, -2i32..=2, 0u8..8, any::<bool>())
            .prop_map(|(pick, px, py, orient, follow)| GenStep::Reorient {
                pick, px, py, orient, follow
            }),
        2 => (0usize..24, -2i32..=2, -2i32..=2, -2i32..=2, -2i32..=2, 0u8..8, any::<bool>())
            .prop_map(|(pick, dx, dy, px, py, orient, follow)| GenStep::Transform {
                pick, dx, dy, px, py, orient, follow
            }),
        2 => (0usize..24, -2i32..=2)
            .prop_map(|(pick, offset)| GenStep::DragSegment { pick, offset }),
        3 => (0usize..24, 1usize..=3, any::<bool>())
            .prop_map(|(pick, count, with_wires)| GenStep::Delete { pick, count, with_wires }),
        3 => (0usize..24, 0u8..3, 0u8..6)
            .prop_map(|(pick, field, net)| GenStep::SetText { pick, field, net }),
        3 => (0usize..24, 0u8..3, 0u8..4)
            .prop_map(|(pick, param_kind, val_kind)| GenStep::SetParam {
                pick, param_kind, val_kind
            }),
        2 => (0usize..16, 0u8..4)
            .prop_map(|(pick, variant)| GenStep::UpdatePartDef { pick, variant }),
        2 => (0usize..24, -2i32..=2, -2i32..=2)
            .prop_map(|(pick, tx, ty)| GenStep::PasteLive { pick, tx, ty }),
        3 => (0usize..24, -2i32..=2, 0u8..5)
            .prop_map(|(pick, dx, mode)| GenStep::Batch { pick, dx, mode }),
        3 => Just(GenStep::Undo),
        2 => Just(GenStep::Redo),
    ]
}

fn all_live_ids(doc: &Doc) -> Vec<ItemId> {
    doc.parts()
        .map(|(id, _)| ItemId::Part(id))
        .chain(doc.wires().map(|(id, _)| ItemId::Wire(id)))
        .chain(doc.labels().map(|(id, _)| ItemId::Label(id)))
        .collect()
}

fn pick_subset(live: &[ItemId], pick: usize, count: usize) -> Vec<ItemId> {
    let mut items = Vec::new();
    for i in 0..count {
        if !live.is_empty() {
            let id = live[(pick + i) % live.len()];
            if !items.contains(&id) {
                items.push(id);
            }
        }
    }
    items
}

fn proptest_cfg(default_cases: u32) -> ProptestConfig {
    let mut cfg = ProptestConfig::default();
    if std::env::var_os("PROPTEST_CASES").is_none() {
        cfg.cases = default_cases;
    } else {
        cfg.cases = cfg.cases.max(default_cases);
    }
    cfg
}

proptest! {
    #![proptest_config(proptest_cfg(128))]

    #[test]
    fn cinv12_refused_nested_batch_preserves_net_ids_across_placements(
        x in -200..200_i32,
        reverse in any::<bool>(),
    ) {
        assert_refused_nested_batch_preserves_net_ids(x, reverse);
    }

    /// CINV12: after every `apply`, `undo` and `redo` over a T5.1-style random command stream
    /// (including batches, `SetParam`, `UpdatePartDef`, `Transform`, `DragSegment`, `Paste`,
    /// `Delete { with_wires }`, follow-on/off moves and refused commands), `net_delta` and all
    /// four surviving-item edit lists satisfy the independent oracle.
    #[test]
    fn cinv12_over_random_t5_1_command_sequences(
        steps in prop::collection::vec(gen_step(), 1..70),
    ) {
        let mut doc = Doc::new();
        let local_bounds = rect(-PIN_LATTICE_NM, -PIN_LATTICE_NM, PIN_LATTICE_NM, PIN_LATTICE_NM);
        let local_pins = vec![Pt::ZERO, lpt(1, 0)];
        let names = ["GND", "VCC", "SIG", "CLK", "4.7k", "10k"];
        let r_def_10k = Arc::new(resistor_def(
            "omnia:resistor-10k",
            "10k",
            local_pins.clone(),
            local_bounds,
        ));
        let r_def_22k = Arc::new(resistor_def(
            "omnia:resistor-22k",
            "22k",
            local_pins.clone(),
            local_bounds,
        ));
        let mut no_primary_def = resistor_def(
            "omnia:resistor-no-primary",
            "10k",
            local_pins.clone(),
            local_bounds,
        );
        no_primary_def.primary_param = None;
        let r_def_no_primary = Arc::new(no_primary_def);

        for step in steps {
            match step {
                GenStep::Undo => {
                    let pre = DocOracleState::capture(&doc);
                    if let Some(change) = doc.undo() {
                        let post = DocOracleState::capture(&doc);
                        assert_cinv12(&pre, &post, &doc, &change);

                        // Undo -> Redo -> Undo round-trip must also satisfy CINV12.
                        let pre_redo = post;
                        let redo_change = doc.redo().expect("redo after undo");
                        let post_redo = DocOracleState::capture(&doc);
                        assert_cinv12(&pre_redo, &post_redo, &doc, &redo_change);

                        let pre_undo2 = post_redo;
                        let undo2 = doc.undo().expect("undo back");
                        let post_undo2 = DocOracleState::capture(&doc);
                        assert_cinv12(&pre_undo2, &post_undo2, &doc, &undo2);
                    }
                }
                GenStep::Redo => {
                    let pre = DocOracleState::capture(&doc);
                    if let Some(change) = doc.redo() {
                        let post = DocOracleState::capture(&doc);
                        assert_cinv12(&pre, &post, &doc, &change);
                    }
                }
                other => {
                    let live = all_live_ids(&doc);
                    let cmd = match other {
                        GenStep::PlacePart { x, y, orient, zero_pins, invalid_oob } => {
                            let at = if invalid_oob {
                                Pt { x: SHEET_LIMIT_NM + 1, y: 0 }
                            } else {
                                lpt(x, y)
                            };
                            Command::PlacePart {
                                part: make_part(at, Orient::ALL[orient as usize], "U1", "1k"),
                                local_pins: if zero_pins { Vec::new() } else { local_pins.clone() },
                                local_bounds,
                                def: PlaceDef::Unmodelled,
                                params: Params::new(),
                            }
                        }
                        GenStep::PlaceModelled { x, y, orient, kind, override_val } => {
                            let (def, base_val) = match kind {
                                0 => (PlaceDef::Embed(Arc::clone(&r_def_10k)), "10k"),
                                1 => (PlaceDef::Embed(Arc::clone(&r_def_22k)), "22k"),
                                _ => {
                                    let defs: Vec<PartDefId> =
                                        doc.part_defs().map(|(id, _)| id).collect();
                                    if let Some(&id) = defs.get(x.unsigned_abs() as usize % defs.len().max(1)) {
                                        let base = doc
                                            .part_def(id)
                                            .and_then(|d| {
                                                d.primary_param
                                                    .as_deref()
                                                    .and_then(|p| d.param(p))
                                            })
                                            .map(|s| s.default.display_text().into_owned())
                                            .unwrap_or_else(|| "10k".into());
                                        (PlaceDef::Existing(id), if base == "22k" { "22k" } else { "10k" })
                                    } else {
                                        (PlaceDef::Embed(Arc::clone(&r_def_10k)), "10k")
                                    }
                                }
                            };
                            let mut params = Params::new();
                            let mut value = base_val.to_owned();
                            match override_val {
                                0 => {}
                                1 => {
                                    params.insert("resistance".into(), real("4.7k", Some("ohm")));
                                    value = "4.7k".into();
                                }
                                _ => {
                                    params.insert("tc1".into(), real("1e-3", Some("1/K")));
                                }
                            }
                            Command::PlacePart {
                                part: make_part(lpt(x, y), Orient::ALL[orient as usize], "R", &value),
                                local_pins: local_pins.clone(),
                                local_bounds,
                                def,
                                params,
                            }
                        }
                        GenStep::AddWires { x, y, len, horiz, bad_diag } => {
                            let a = lpt(x, y);
                            let b = if bad_diag {
                                lpt(x + 1, y + 1)
                            } else if horiz {
                                lpt(x + len, y)
                            } else {
                                lpt(x, y + len)
                            };
                            Command::AddWires(vec![Wire { a, b }])
                        }
                        GenStep::AddLabel { x, y, net } => Command::AddLabel(Label {
                            at: lpt(x, y),
                            text: names[net as usize].into(),
                        }),
                        GenStep::Move { pick, count, dx, dy, follow } => Command::Move {
                            items: pick_subset(&live, pick, count),
                            delta: lpt(dx, dy),
                            follow: follow_policy(follow),
                        },
                        GenStep::Reorient { pick, px, py, orient, follow } => Command::Reorient {
                            items: pick_subset(&live, pick, 1),
                            pivot: lpt(px, py),
                            by: Orient::ALL[orient as usize],
                            follow: follow_policy(follow),
                        },
                        GenStep::Transform { pick, dx, dy, px, py, orient, follow } => Command::Transform {
                            items: pick_subset(&live, pick, 1),
                            delta: lpt(dx, dy),
                            pivot: lpt(px, py),
                            by: Orient::ALL[orient as usize],
                            follow: follow_policy(follow),
                        },
                        GenStep::DragSegment { pick, offset } => {
                            let wires: Vec<WireId> = doc.wires().map(|(id, _)| id).collect();
                            let wire = if wires.is_empty() {
                                WireId(99_999)
                            } else {
                                wires[pick % wires.len()]
                            };
                            Command::DragSegment {
                                wire,
                                offset: offset * PIN_LATTICE_NM,
                            }
                        }
                        GenStep::Delete { pick, count, with_wires } => Command::Delete {
                            items: pick_subset(&live, pick, count),
                            with_wires,
                        },
                        GenStep::SetText { pick, field, net } => {
                            let item = if live.is_empty() {
                                ItemId::Wire(WireId(99_999))
                            } else {
                                live[pick % live.len()]
                            };
                            let field = match field {
                                0 => TextField::Designator,
                                1 => TextField::Value,
                                _ => TextField::Label,
                            };
                            Command::SetText {
                                item,
                                field,
                                text: names[net as usize].into(),
                            }
                        }
                        GenStep::SetParam { pick, param_kind, val_kind } => {
                            let parts: Vec<PartId> = doc.parts().map(|(id, _)| id).collect();
                            let part = if parts.is_empty() {
                                PartId(99_999)
                            } else {
                                parts[pick % parts.len()]
                            };
                            let name: Arc<str> = match param_kind {
                                0 | 1 => "resistance".into(),
                                _ => "tc1".into(),
                            };
                            let value = match (param_kind, val_kind) {
                                (_, 0) => None,
                                (0 | 1, 1) => Some(real("4.7k", Some("ohm"))),
                                (0 | 1, 2) => Some(real("10k", Some("ohm"))),
                                (0 | 1, _) => Some(real("22k", Some("ohm"))),
                                (_, 1 | 2) => Some(real("1e-3", Some("1/K"))),
                                (_, _) => Some(real("0", Some("1/K"))),
                            };
                            Command::SetParam { part, name, value }
                        }
                        GenStep::UpdatePartDef { pick, variant } => {
                            let defs: Vec<PartDefId> = doc.part_defs().map(|(id, _)| id).collect();
                            let from = if defs.is_empty() {
                                PartDefId(99)
                            } else {
                                defs[pick % defs.len()]
                            };
                            let to = match variant {
                                0 => Arc::clone(&r_def_10k),
                                1 => Arc::clone(&r_def_22k),
                                2 => Arc::clone(&r_def_no_primary),
                                _ => Arc::new(resistor_def(
                                    "omnia:resistor-33k",
                                    "33k",
                                    local_pins.clone(),
                                    local_bounds,
                                )),
                            };
                            Command::UpdatePartDef { from, to }
                        }
                        GenStep::PasteLive { pick, tx, ty } => {
                            let selected = pick_subset(&live, pick, 2);
                            let clip = doc.copy(&selected);
                            Command::Paste {
                                clip,
                                at: lpt(tx, ty),
                            }
                        }
                        GenStep::Batch { pick, dx, mode } => match mode {
                            0 => {
                                // Place part + move existing item (+ possibly fail on bad wire).
                                let mut cmds = vec![Command::PlacePart {
                                    part: make_part(Pt::ZERO, Orient::IDENTITY, "B", "10"),
                                    local_pins: local_pins.clone(),
                                    local_bounds,
                                    def: PlaceDef::Unmodelled,
                                    params: Params::new(),
                                }];
                                if !live.is_empty() {
                                    cmds.push(Command::Move {
                                        items: vec![live[pick % live.len()]],
                                        delta: lpt(dx, 0),
                                        follow: follow_policy(false),
                                    });
                                }
                                Command::Batch(cmds)
                            }
                            1 => {
                                // Self-cancelling move (+dx then -dx) on a live item.
                                if let Some(&item) = live.get(pick % live.len().max(1)) {
                                    Command::Batch(vec![
                                        Command::Move {
                                            items: vec![item],
                                            delta: lpt(dx, 0),
                                            follow: follow_policy(false),
                                        },
                                        Command::Move {
                                            items: vec![item],
                                            delta: lpt(-dx, 0),
                                            follow: follow_policy(false),
                                        },
                                    ])
                                } else {
                                    Command::Batch(Vec::new())
                                }
                            }
                            2 => {
                                // Edit a live item then delete it in the same batch.
                                if let Some(&item) = live.get(pick % live.len().max(1)) {
                                    Command::Batch(vec![
                                        Command::Move {
                                            items: vec![item],
                                            delta: lpt(1, 0),
                                            follow: follow_policy(false),
                                        },
                                        Command::Delete {
                                            items: vec![item],
                                            with_wires: false,
                                        },
                                    ])
                                } else {
                                    Command::Batch(Vec::new())
                                }
                            }
                            3 => {
                                // Label text round-trip (X -> Y -> X) when a label exists.
                                let labels: Vec<LabelId> = doc.labels().map(|(id, _)| id).collect();
                                if let Some(&lid) = labels.get(pick % labels.len().max(1)) {
                                    let orig = Arc::clone(&doc.label(lid).unwrap().text);
                                    Command::Batch(vec![
                                        Command::SetText {
                                            item: ItemId::Label(lid),
                                            field: TextField::Label,
                                            text: "TEMP_NET".into(),
                                        },
                                        Command::SetText {
                                            item: ItemId::Label(lid),
                                            field: TextField::Label,
                                            text: orig,
                                        },
                                    ])
                                } else {
                                    Command::Batch(Vec::new())
                                }
                            }
                            _ => {
                                // Failing batch that rolls back cleanly.
                                Command::Batch(vec![
                                    Command::AddLabel(Label {
                                        at: lpt(0, 0),
                                        text: "ROLLBACK".into(),
                                    }),
                                    Command::AddWires(vec![Wire {
                                        a: Pt::ZERO,
                                        b: Pt::ZERO,
                                    }]),
                                ])
                            }
                        },
                        GenStep::Undo | GenStep::Redo => unreachable!(),
                    };

                    let before = doc.fork();
                    let pre = DocOracleState::capture(&doc);
                    match doc.apply(cmd) {
                        Ok(change) => {
                            let post = DocOracleState::capture(&doc);
                            assert_cinv12(&pre, &post, &doc, &change);

                            if change.dirty.is_some() {
                                // Also check undo and redo of every effective command!
                                let pre_u = post;
                                let u = doc.undo().expect("undo after effective apply");
                                let post_u = DocOracleState::capture(&doc);
                                assert_cinv12(&pre_u, &post_u, &doc, &u);

                                let pre_r = post_u;
                                let r = doc.redo().expect("redo after undo");
                                let post_r = DocOracleState::capture(&doc);
                                assert_cinv12(&pre_r, &post_r, &doc, &r);
                            }
                        }
                        Err(_) => {
                            let post = DocOracleState::capture(&doc);
                            prop_assert_eq!(&pre.parts, &post.parts);
                            prop_assert_eq!(&pre.wires, &post.wires);
                            prop_assert_eq!(&pre.labels, &post.labels);
                            prop_assert_eq!(&doc, &before);
                            prop_assert_eq!(doc.revision(), before.revision());
                            prop_assert_eq!(pre.partition, post.partition);
                        }
                    }
                }
            }
        }
    }
}
