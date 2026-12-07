//! C1.6 Tier 0 findings tests: `CINV8` independent oracle property test, `CTC-key-04`,
//! `CTC-key-05`, `CTC-name-01`, `CTC-find-01`, `CTC-find-03`, `CTC-find-04`, `CTC-gnd-01`,
//! section 9.4 edge cases (ASCII case folding, blank designators, unmodelled numeric values,
//! dangling labels, missing ground), and `lines/1` + JSON view parity.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use omnia_circuit::{
    Circuit, EvidenceTier, FindingItem, FindingSeverity, Format, OutlineCache, ParsedField,
    ParsedLine, RenderBudget, SymbolClass, Tier, ViewContext, ViewRequest, ViewRowJson, ViewSpec,
    parse_lines,
};
use omnia_doc::{
    Command, Doc, EmbeddedParamSpec, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding, FiniteF64,
    ItemId, Label, LabelId, NetId, Orient, ParamKind, ParamValue, Params, Part, PartId, PinRole,
    PlaceDef, PrimitiveKind, Pt, Rect, TextField, Wire, parse_value, prefs::FollowPolicy,
};
use omnia_symbols::SymbolLibrary;
use proptest::prelude::*;

const STEP: i32 = 2_540_000;

const fn pt(gx: i32, gy: i32) -> Pt {
    Pt {
        x: gx * STEP,
        y: gy * STEP,
    }
}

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
        ref other => panic!("expected single placed part, got {other:?}"),
    }
}

fn add_wire(doc: &mut Doc, a: Pt, b: Pt) {
    doc.apply(Command::AddWires(vec![Wire { a, b }]))
        .expect("add wire succeeds");
}

fn add_label(doc: &mut Doc, at: Pt, text: &str) -> LabelId {
    let change = doc
        .apply(Command::AddLabel(Label {
            at,
            text: Arc::from(text),
        }))
        .expect("add label succeeds");
    change
        .added
        .iter()
        .find_map(|item| match *item {
            ItemId::Label(id) => Some(id),
            _ => None,
        })
        .expect("expected added label")
}

fn field_text(f: &ParsedField) -> &str {
    match f {
        ParsedField::Text(s) => s.as_str(),
        other => panic!("expected plain ParsedField::Text, got {other:?}"),
    }
}

fn evidence_rank(e: EvidenceTier) -> u8 {
    match e {
        EvidenceTier::Declared => 0,
        EvidenceTier::Exact => 1,
        EvidenceTier::Derived => 2,
        EvidenceTier::Heuristic => 3,
        EvidenceTier::Suggested => 4,
    }
}

fn real_param(raw: &str, unit: Option<&str>) -> ParamValue {
    ParamValue::Real {
        raw: Arc::from(raw),
        value: parse_value(raw, unit).expect("valid real value"),
    }
}

fn modelled_resistor_def(symbols: &SymbolLibrary, default_raw: &str) -> Arc<EmbeddedPartDef> {
    let sym_id = symbols.by_name("Resistor-IEEE-Standard").unwrap();
    let sym = symbols.get(sym_id);
    Arc::new(EmbeddedPartDef {
        source_id: Arc::from("omnia:resistor"),
        content_hash: Some([0x22; 32]),
        name: Arc::from("Resistor"),
        category: Arc::from("Passives"),
        description: Arc::from("Linear resistor"),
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
        params: vec![EmbeddedParamSpec {
            name: Arc::from("resistance"),
            label: Arc::from("Resistance"),
            kind: ParamKind::Real {
                unit: Some(Arc::from("ohm")),
                min: Some(FiniteF64::new(1e-6).unwrap()),
                max: Some(FiniteF64::new(1e12).unwrap()),
            },
            default: real_param(default_raw, Some("ohm")),
            optional: false,
        }],
        primary_param: Some(Arc::from("resistance")),
        sim: EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::Resistor,
            terminals: vec![0, 1],
        },
    })
}

fn oracle_fold_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        out.push(b.to_ascii_lowercase() as char);
    }
    out
}

fn oracle_is_blank_des(s: &str) -> bool {
    s.bytes().all(|b| b == b' ' || b == b'\t')
}

fn oracle_legacy_units(sym_name: &str) -> Option<&'static [Option<&'static str>]> {
    match sym_name {
        "Resistor-IEEE-Standard" => Some(&[Some("ohm")]),
        "Resistor-IEEE-Potentiometer" => Some(&[Some("ohm"), Some("ratio")]),
        "Capacitor-IEEE-NonPolarized" => Some(&[Some("F")]),
        "Inductor-COM-Air" => Some(&[Some("H")]),
        "Source-COM-DC" | "Source-COM-AC" | "Source-COM-Square" => Some(&[Some("V")]),
        "Source-COM-Current" => Some(&[Some("A")]),
        "Source-Omnia-VCVS" => Some(&[None]),
        "Source-Omnia-VCCS" => Some(&[Some("S"), None]),
        _ => None,
    }
}

fn oracle_is_ground_hint(text: &str) -> bool {
    matches!(
        oracle_fold_ascii(text).as_str(),
        "gnd" | "agnd" | "dgnd" | "pgnd" | "vss"
    )
}

type OracleFindingKey = (String, u8, FindingSeverity, u8, BTreeSet<String>);

/// Independent brute-force `CINV8` oracle computing the multiset of expected Tier 0 findings
/// directly from `&Doc`, `&SymbolLibrary`, and net keys in `circuit`.
fn oracle_tier0_findings(
    doc: &Doc,
    symbols: &SymbolLibrary,
    circuit: &Circuit,
) -> BTreeSet<OracleFindingKey> {
    let mut out = BTreeSet::new();

    let mut net_pins: BTreeMap<NetId, Vec<(PartId, u32)>> = BTreeMap::new();
    let mut net_labels: BTreeMap<NetId, Vec<(LabelId, String)>> = BTreeMap::new();
    let mut net_declared_gnd: BTreeSet<NetId> = BTreeSet::new();
    let mut net_gnd_hint: BTreeSet<NetId> = BTreeSet::new();

    for (wid, _) in doc.wires() {
        if let Some(nid) = doc.net_of(wid) {
            net_pins.entry(nid).or_default();
        }
    }

    let mut non_ground_parts: Vec<PartId> = Vec::new();
    let mut dup_groups: BTreeMap<String, Vec<PartId>> = BTreeMap::new();

    for (pid, part) in doc.parts() {
        let sym_class = symbols
            .try_get(part.symbol)
            .map_or(SymbolClass::Component, |def| def.class);
        if sym_class != SymbolClass::Ground {
            non_ground_parts.push(pid);
        }

        if oracle_is_blank_des(&part.designator) {
            if !matches!(sym_class, SymbolClass::Ground | SymbolClass::PowerRail) {
                let mut hs = BTreeSet::new();
                hs.insert(format!("part:{}", pid.0));
                out.insert((
                    "designator.blank".to_owned(),
                    0,
                    FindingSeverity::Warning,
                    evidence_rank(EvidenceTier::Declared),
                    hs,
                ));
            }
        } else {
            dup_groups
                .entry(oracle_fold_ascii(&part.designator))
                .or_default()
                .push(pid);
        }

        let is_unmodelled = doc
            .part_def_id(pid)
            .and_then(|id| doc.part_def(id))
            .is_some_and(|def| def.is_unmodelled());
        if sym_class == SymbolClass::Component
            && is_unmodelled
            && let Some(sym) = symbols.try_get(part.symbol)
            && let Some(units) = oracle_legacy_units(sym.name)
            && !units.iter().any(|&u| parse_value(&part.value, u).is_ok())
        {
            let mut hs = BTreeSet::new();
            hs.insert(format!("part:{}", pid.0));
            out.insert((
                "value.unparsed".to_owned(),
                0,
                FindingSeverity::Info,
                evidence_rank(EvidenceTier::Declared),
                hs,
            ));
        }

        for (pin_idx, &pin_pt) in doc.pins(pid).unwrap_or(&[]).iter().enumerate() {
            if let Some(nid) = doc.net_at(pin_pt) {
                net_pins
                    .entry(nid)
                    .or_default()
                    .push((pid, u32::try_from(pin_idx).unwrap()));
                if sym_class == SymbolClass::Ground {
                    net_declared_gnd.insert(nid);
                }
            }
        }
    }

    for (_folded, pids) in dup_groups {
        if pids.len() >= 2 {
            let hs: BTreeSet<String> = pids.into_iter().map(|p| format!("part:{}", p.0)).collect();
            out.insert((
                "designator.duplicate".to_owned(),
                0,
                FindingSeverity::Error,
                evidence_rank(EvidenceTier::Declared),
                hs,
            ));
        }
    }

    let mut case_groups: BTreeMap<String, Vec<(LabelId, String)>> = BTreeMap::new();
    for (lid, label) in doc.labels() {
        if let Some(nid) = doc.net_at(label.at) {
            net_pins.entry(nid).or_default();
            net_labels
                .entry(nid)
                .or_default()
                .push((lid, label.text.as_ref().to_owned()));
            if label.text.as_ref() == "0" {
                net_declared_gnd.insert(nid);
            }
            if oracle_is_ground_hint(&label.text) {
                net_gnd_hint.insert(nid);
            }
        }

        let mut hits = Vec::new();
        doc.query(
            Rect {
                min: label.at,
                max: label.at,
            },
            &mut hits,
        );
        let touches_item = hits.into_iter().any(|item| match item {
            ItemId::Wire(wid) => doc
                .wire(wid)
                .is_some_and(|w| w.a == label.at || w.b == label.at),
            ItemId::Part(pid) => doc.pins(pid).is_some_and(|ps| ps.contains(&label.at)),
            ItemId::Label(_) => false,
        });
        if !touches_item {
            let mut hs = BTreeSet::new();
            hs.insert(format!("label:{}", lid.0));
            out.insert((
                "label.dangling".to_owned(),
                0,
                FindingSeverity::Warning,
                evidence_rank(EvidenceTier::Declared),
                hs,
            ));
        }

        case_groups
            .entry(oracle_fold_ascii(&label.text))
            .or_default()
            .push((lid, label.text.as_ref().to_owned()));
    }

    for (_folded, members) in case_groups {
        let distinct: BTreeSet<&str> = members.iter().map(|(_, t)| t.as_str()).collect();
        if distinct.len() >= 2 {
            let hs: BTreeSet<String> = members
                .into_iter()
                .map(|(lid, _)| format!("label:{}", lid.0))
                .collect();
            out.insert((
                "names.case".to_owned(),
                0,
                FindingSeverity::Warning,
                evidence_rank(EvidenceTier::Declared),
                hs,
            ));
        }
    }

    for (nid, pins) in &net_pins {
        let net_row = circuit
            .net_row_by_doc_id(*nid)
            .expect("oracle net exists in circuit");
        let net_key = circuit.net_key(net_row).to_string();

        match pins.len() {
            0 => {
                let mut hs = BTreeSet::new();
                hs.insert(net_key.clone());
                out.insert((
                    "net.no_pins".to_owned(),
                    0,
                    FindingSeverity::Info,
                    evidence_rank(EvidenceTier::Declared),
                    hs,
                ));
            }
            1 => {
                let (pid, pin_idx) = pins[0];
                let mut nhs = BTreeSet::new();
                nhs.insert(net_key.clone());
                out.insert((
                    "net.single_pin".to_owned(),
                    0,
                    FindingSeverity::Warning,
                    evidence_rank(EvidenceTier::Declared),
                    nhs,
                ));

                let mut phs = BTreeSet::new();
                phs.insert(format!("part:{}#{pin_idx}", pid.0));
                out.insert((
                    "pin.unconnected".to_owned(),
                    0,
                    FindingSeverity::Warning,
                    evidence_rank(EvidenceTier::Declared),
                    phs,
                ));
            }
            _ => {}
        }

        if let Some(labels) = net_labels.get(nid) {
            let distinct: BTreeSet<&str> = labels.iter().map(|(_, t)| t.as_str()).collect();
            if distinct.len() >= 2 {
                let hs: BTreeSet<String> = labels
                    .iter()
                    .map(|(lid, _)| format!("label:{}", lid.0))
                    .collect();
                out.insert((
                    "names.multiple".to_owned(),
                    0,
                    FindingSeverity::Warning,
                    evidence_rank(EvidenceTier::Declared),
                    hs,
                ));
            }
        }

        if !net_declared_gnd.contains(nid) && net_gnd_hint.contains(nid) {
            let mut hs = BTreeSet::new();
            hs.insert(net_key);
            out.insert((
                "ground.name_only".to_owned(),
                0,
                FindingSeverity::Info,
                evidence_rank(EvidenceTier::Heuristic),
                hs,
            ));
        }
    }

    if !non_ground_parts.is_empty() && net_declared_gnd.is_empty() {
        let mut min_handle: Option<(String, String, String, u16, Pt, u8, PartId)> = None;
        for pid in non_ground_parts {
            let pr = circuit.part_row(pid).expect("live part in circuit");
            let sym_raw = circuit.part_symbol(pr).raw();
            let sym_name = symbols
                .try_get(circuit.part_symbol(pr))
                .map_or("unknown", |d| d.name)
                .to_owned();
            let des = circuit.part_designator(pr).to_owned();
            let val = circuit.part_value(pr).to_owned();
            let part = doc.part(pid).unwrap();
            let orient = part.orient.to_raw();
            let at = part.at;
            let take = match &min_handle {
                None => true,
                Some((c_des, c_val, c_sym, c_sym_raw, c_at, c_orient, _)) => {
                    let ord = omnia_circuit::cmp_natural(&des, c_des)
                        .then_with(|| val.as_bytes().cmp(c_val.as_bytes()))
                        .then_with(|| sym_name.as_bytes().cmp(c_sym.as_bytes()))
                        .then_with(|| sym_raw.cmp(c_sym_raw))
                        .then_with(|| (at.x, at.y).cmp(&(c_at.x, c_at.y)))
                        .then_with(|| orient.cmp(c_orient));
                    ord == std::cmp::Ordering::Less
                }
            };
            if take {
                min_handle = Some((des, val, sym_name, sym_raw, at, orient, pid));
            }
        }
        let min_pid = min_handle.expect("at least one non-ground part").6;
        let mut hs = BTreeSet::new();
        hs.insert(format!("part:{}", min_pid.0));
        out.insert((
            "ground.missing".to_owned(),
            0,
            FindingSeverity::Warning,
            evidence_rank(EvidenceTier::Declared),
            hs,
        ));
    }

    out
}

fn items_to_oracle_set(items: &[FindingItem]) -> BTreeSet<OracleFindingKey> {
    let mut out = BTreeSet::new();
    for item in items {
        let hs: BTreeSet<String> = item.handles.iter().cloned().collect();
        assert_eq!(
            hs.len(),
            item.handles.len(),
            "duplicate handles in finding {item:?}"
        );
        let inserted = out.insert((
            item.id.clone(),
            item.tier,
            item.severity,
            evidence_rank(item.evidence),
            hs,
        ));
        assert!(inserted, "duplicate finding entry {item:?}");
    }
    out
}

#[test]
fn ctc_find_01_r4_both_pins_unconnected_reported_once_and_views_agree() {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    let r4 = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(0, 0),
        Orient::IDENTITY,
        "R4",
        "10k",
    );
    let _gnd = place_symbol(
        &mut doc,
        &symbols,
        "Ground-COM-General",
        pt(4, 0),
        Orient::IDENTITY,
        "GND",
        "",
    );
    let circuit = Circuit::build(&doc, &symbols);

    let r4_unconnected: Vec<_> = circuit
        .tier0_findings()
        .iter()
        .filter(|f| {
            f.id == "pin.unconnected"
                && f.handles
                    .iter()
                    .any(|h| h.starts_with(&format!("part:{}#", r4.0)))
        })
        .collect();
    assert_eq!(r4_unconnected.len(), 2);
    assert_eq!(r4_unconnected[0].severity, FindingSeverity::Warning);
    assert_eq!(r4_unconnected[0].evidence, EvidenceTier::Declared);
    assert_eq!(r4_unconnected[0].handles, vec![format!("part:{}#0", r4.0)]);
    assert_eq!(r4_unconnected[1].handles, vec![format!("part:{}#1", r4.0)]);

    let all_unconnected: Vec<_> = circuit
        .tier0_findings()
        .iter()
        .filter(|f| f.id == "pin.unconnected")
        .collect();
    assert_eq!(all_unconnected.len(), 3);

    let net_single: Vec<_> = circuit
        .tier0_findings()
        .iter()
        .filter(|f| f.id == "net.single_pin")
        .collect();
    assert_eq!(net_single.len(), 3);

    let counts = circuit.finding_tier_counts();
    assert_eq!(counts.tier0, circuit.tier0_findings().len());
    assert_eq!(counts.tier1, 0);
    assert_eq!(counts.tier2, 0);
    assert_eq!(counts.tier3, 0);
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .all(|f| f.id != "ground.missing")
    );

    for fmt in [Format::Lines, Format::Json] {
        let mut ctx = ViewContext::new(&circuit, &doc, &symbols);
        let sum_req = ViewRequest {
            views: vec![],
            budget: RenderBudget::Unlimited,
            format: fmt,
        };
        let mut sum_bytes = Vec::new();
        Circuit::render_with_context(&mut ctx, &sum_req, &mut sum_bytes).unwrap();
        let find_req = ViewRequest {
            views: vec![ViewSpec::Findings {
                tier: Some(0),
                handle: None,
            }],
            budget: RenderBudget::Unlimited,
            format: fmt,
        };
        let mut find_bytes = Vec::new();
        Circuit::render_with_context(&mut ctx, &find_req, &mut find_bytes).unwrap();
        let find_struct = Circuit::render_structured(&mut ctx, &find_req).unwrap();

        if fmt == Format::Lines {
            let sum_text = String::from_utf8(sum_bytes).unwrap();
            assert!(sum_text.contains(&format!("F tier0 info declared {}", counts.tier0)));
            let find_text = String::from_utf8(find_bytes).unwrap();
            let parsed = parse_lines(&find_text).unwrap();
            let finding_rows: Vec<_> = parsed
                .iter()
                .filter_map(|l| match l {
                    ParsedLine::Finding { id, handles, .. } => Some((
                        field_text(id).to_owned(),
                        handles
                            .iter()
                            .map(|h| field_text(h).to_owned())
                            .collect::<Vec<_>>(),
                    )),
                    _ => None,
                })
                .collect();
            assert_eq!(
                finding_rows
                    .iter()
                    .filter(|(id, _)| id == "pin.unconnected")
                    .count(),
                3
            );
            assert_eq!(
                finding_rows
                    .iter()
                    .filter(|(id, hs)| id == "pin.unconnected"
                        && hs[0].starts_with(&format!("part:{}#", r4.0)))
                    .count(),
                2
            );
        } else {
            let rows = find_struct.views[0].rows.as_ref().unwrap();
            let json_unconnected: Vec<_> = rows
                .iter()
                .filter_map(|r| match r {
                    ViewRowJson::Finding(f) if f.id == "pin.unconnected" => Some(f),
                    _ => None,
                })
                .collect();
            assert_eq!(json_unconnected.len(), 3);
            assert_eq!(
                json_unconnected
                    .iter()
                    .filter(|f| f.handles[0].starts_with(&format!("part:{}#", r4.0)))
                    .count(),
                2
            );
        }
    }
}

/// `CTC-find-03` (`context-plan.md` §10): Parts R1 and R2 -> rename R2 to R1 with `SetText`,
/// then undo -> place third part R1 and delete it. Asserts `designator.duplicate` names EVERY
/// part in the group (including unedited R1), is absent after undo and after delete, and
/// incremental matches fresh rebuild (`Circuit::build`) at every step.
#[test]
fn ctc_find_03_duplicate_designators_across_sheet_and_edits() {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    let p_r1 = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(0, 0),
        Orient::IDENTITY,
        "R1",
        "10k",
    );
    let p_r2 = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(0, 4),
        Orient::IDENTITY,
        "R2",
        "10k",
    );
    let _gnd = place_symbol(
        &mut doc,
        &symbols,
        "Ground-COM-General",
        pt(10, 0),
        Orient::IDENTITY,
        "GND",
        "",
    );
    let mut circuit = Circuit::build(&doc, &symbols);
    assert_eq!(
        circuit.tier0_findings(),
        Circuit::build(&doc, &symbols).tier0_findings()
    );
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .all(|f| f.id != "designator.duplicate")
    );

    // 1. Rename R2 -> R1 with SetText: `designator.duplicate` names BOTH parts (including unedited R1).
    let ch = doc
        .apply(Command::SetText {
            item: ItemId::Part(p_r2),
            field: TextField::Designator,
            text: Arc::from("R1"),
        })
        .unwrap();
    circuit.update(&doc, &symbols, &ch);
    assert_eq!(
        circuit.tier0_findings(),
        Circuit::build(&doc, &symbols).tier0_findings()
    );
    let dups: Vec<_> = circuit
        .tier0_findings()
        .iter()
        .filter(|f| f.id == "designator.duplicate")
        .collect();
    assert_eq!(dups.len(), 1);
    assert_eq!(dups[0].severity, FindingSeverity::Error);
    assert_eq!(dups[0].evidence, EvidenceTier::Declared);
    assert_eq!(
        dups[0].handles,
        vec![format!("part:{}", p_r1.0), format!("part:{}", p_r2.0)]
    );

    // 2. Undo rename: `designator.duplicate` is gone.
    let undo_ch = doc.undo().unwrap();
    circuit.update(&doc, &symbols, &undo_ch);
    assert_eq!(
        circuit.tier0_findings(),
        Circuit::build(&doc, &symbols).tier0_findings()
    );
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .all(|f| f.id != "designator.duplicate")
    );

    // 3. Place third part with designator "R1": `designator.duplicate` groups original unedited R1 + third R1.
    let sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
    let ch = doc
        .apply(symbols.place_command(
            sym,
            pt(0, -4),
            Orient::IDENTITY,
            Arc::from("R1"),
            Arc::from("1k"),
        ))
        .unwrap();
    let p_third = match ch.added[..] {
        [ItemId::Part(id)] => id,
        ref other => panic!("expected part: {other:?}"),
    };
    circuit.update(&doc, &symbols, &ch);
    assert_eq!(
        circuit.tier0_findings(),
        Circuit::build(&doc, &symbols).tier0_findings()
    );
    let dups: Vec<_> = circuit
        .tier0_findings()
        .iter()
        .filter(|f| f.id == "designator.duplicate")
        .collect();
    assert_eq!(dups.len(), 1);
    // Canonical outline order: "R1" ("10k") < "R1" ("1k") because '0' < 'k'.
    assert_eq!(
        dups[0].handles,
        vec![format!("part:{}", p_r1.0), format!("part:{}", p_third.0)]
    );

    let mut ctx = ViewContext::new(&circuit, &doc, &symbols);
    let structured = Circuit::render_structured(
        &mut ctx,
        &ViewRequest {
            views: vec![ViewSpec::Findings {
                tier: Some(0),
                handle: Some(format!("part:{}", p_r1.0)),
            }],
            budget: RenderBudget::Unlimited,
            format: Format::Json,
        },
    )
    .unwrap();
    let rows = structured.views[0].rows.as_ref().unwrap();
    assert!(
        rows.iter()
            .any(|r| matches!(r, ViewRowJson::Finding(f) if f.id == "designator.duplicate"))
    );

    // 4. Delete third R1: `designator.duplicate` is gone again and matches fresh rebuild.
    let ch = doc
        .apply(Command::Delete {
            items: vec![ItemId::Part(p_third)],
            with_wires: false,
        })
        .unwrap();
    circuit.update(&doc, &symbols, &ch);
    assert_eq!(
        circuit.tier0_findings(),
        Circuit::build(&doc, &symbols).tier0_findings()
    );
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .all(|f| f.id != "designator.duplicate")
    );
}

/// `CTC-find-04` (`context-plan.md` §10): Parts `r1` and `R1`, two `Ground` parts and one
/// `PowerRail` part with blank designators, and one resistor with designator `"  "`.
#[test]
fn ctc_find_04_case_folding_duplicate_and_blank_designator_exemptions() {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    let p_lower = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(0, 0),
        Orient::IDENTITY,
        "r1",
        "10k",
    );
    let p_upper = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(0, 4),
        Orient::IDENTITY,
        "R1",
        "10k",
    );
    let _g1 = place_symbol(
        &mut doc,
        &symbols,
        "Ground-COM-General",
        pt(6, 0),
        Orient::IDENTITY,
        "",
        "",
    );
    let _g2 = place_symbol(
        &mut doc,
        &symbols,
        "Ground-COM-General",
        pt(6, 4),
        Orient::IDENTITY,
        "  ",
        "",
    );
    let _pwr = place_symbol(
        &mut doc,
        &symbols,
        "Power-Omnia-RailPos",
        pt(10, 0),
        Orient::IDENTITY,
        "\t",
        "",
    );
    let blank_r = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(14, 0),
        Orient::IDENTITY,
        "  ",
        "4k7",
    );

    let circuit = Circuit::build(&doc, &symbols);
    assert_eq!(
        oracle_tier0_findings(&doc, &symbols, &circuit),
        items_to_oracle_set(circuit.tier0_findings())
    );

    let dups: Vec<_> = circuit
        .tier0_findings()
        .iter()
        .filter(|f| f.id == "designator.duplicate")
        .collect();
    assert_eq!(dups.len(), 1);
    // "R1" sorts before "r1" in canonical natural/byte order; neither blank part joins duplicates.
    assert_eq!(
        dups[0].handles,
        vec![format!("part:{}", p_upper.0), format!("part:{}", p_lower.0)]
    );

    let blanks: Vec<_> = circuit
        .tier0_findings()
        .iter()
        .filter(|f| f.id == "designator.blank")
        .collect();
    assert_eq!(blanks.len(), 1);
    assert_eq!(blanks[0].handles, vec![format!("part:{}", blank_r.0)]);
}

/// `section 9.4` + `XD6`: `value.unparsed` matches `omnia-sim` `ERC003` identically (including
/// empty/whitespace legacy unmodelled values), clears when fixed, and never triggers on modelled
/// parts (`PlaceDef::Embed`, `SetParam`, `UpdatePartDef`) or non-numeric components.
#[test]
fn section_9_4_value_unparsed_erc003_parity_and_modelled_parts() {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    let r1 = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(0, 0),
        Orient::IDENTITY,
        "R1",
        "bogus_ohms",
    );
    let mut circuit = Circuit::build(&doc, &symbols);
    assert!(circuit.tier0_findings().iter().any(|f| {
        f.id == "value.unparsed"
            && f.severity == FindingSeverity::Info
            && f.evidence == EvidenceTier::Declared
            && f.handles == vec![format!("part:{}", r1.0)]
    }));
    assert!(circuit.tier0_findings().iter().any(|f| {
        f.id == "ground.missing"
            && f.severity == FindingSeverity::Warning
            && f.handles == vec![format!("part:{}", r1.0)]
    }));

    // Fix value -> value.unparsed clears incrementally.
    let ch = doc
        .apply(Command::SetText {
            item: ItemId::Part(r1),
            field: TextField::Value,
            text: Arc::from("10k"),
        })
        .unwrap();
    circuit.update(&doc, &symbols, &ch);
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .all(|f| f.id != "value.unparsed")
    );

    // Modelled part does not raise value.unparsed.
    let mod_def = modelled_resistor_def(&symbols, "22k");
    let ch = doc
        .apply(Command::PlacePart {
            part: Part {
                symbol: mod_def.symbol,
                at: pt(0, 5),
                orient: Orient::IDENTITY,
                designator: Arc::from("R2"),
                value: Arc::from("22k"),
            },
            local_pins: mod_def.local_pins.clone(),
            local_bounds: mod_def.local_bounds,
            def: PlaceDef::Embed(Arc::clone(&mod_def)),
            params: Params::default(),
        })
        .unwrap();
    let r2 = match ch.added[..] {
        [ItemId::Part(id)] => id,
        ref other => panic!("unexpected added: {other:?}"),
    };
    circuit.update(&doc, &symbols, &ch);
    let r2_def_id = doc.part_def_id(r2).unwrap();

    // UpdatePartDef updates value via XD7 without emitting value.unparsed.
    let updated_def = modelled_resistor_def(&symbols, "33k");
    let ch = doc
        .apply(Command::UpdatePartDef {
            from: r2_def_id,
            to: updated_def,
        })
        .unwrap();
    circuit.update(&doc, &symbols, &ch);
    assert_eq!(circuit.part_value(circuit.part_row(r2).unwrap()), "33k");
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .all(|f| f.id != "value.unparsed")
    );

    // SetParam also keeps value.unparsed clear on modelled parts.
    let ch = doc
        .apply(Command::SetParam {
            part: r2,
            name: Arc::from("resistance"),
            value: Some(real_param("47k", Some("ohm"))),
        })
        .unwrap();
    circuit.update(&doc, &symbols, &ch);
    assert_eq!(circuit.part_value(circuit.part_row(r2).unwrap()), "47k");
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .all(|f| f.id != "value.unparsed")
    );

    // Empty and whitespace legacy unmodelled resistor values MUST emit `value.unparsed` (`XD6` /
    // `omnia-sim` `ERC003` parity).
    let r_sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
    let ch1 = doc
        .apply(symbols.place_command(
            r_sym,
            pt(0, 10),
            Orient::IDENTITY,
            Arc::from("R3"),
            Arc::from("   "),
        ))
        .unwrap();
    let r3 = match ch1.added[..] {
        [ItemId::Part(id)] => id,
        ref other => panic!("expected part: {other:?}"),
    };
    circuit.update(&doc, &symbols, &ch1);
    let ch1b = doc
        .apply(symbols.place_command(
            r_sym,
            pt(0, 14),
            Orient::IDENTITY,
            Arc::from("R4"),
            Arc::from(""),
        ))
        .unwrap();
    let r4 = match ch1b.added[..] {
        [ItemId::Part(id)] => id,
        ref other => panic!("expected part: {other:?}"),
    };
    circuit.update(&doc, &symbols, &ch1b);

    // Non-numeric component ("IC-COM-OpAmp" with "LM358") never raises `value.unparsed`.
    let op_sym = symbols.by_name("IC-COM-OpAmp").unwrap();
    let ch2 = doc
        .apply(symbols.place_command(
            op_sym,
            pt(10, 0),
            Orient::IDENTITY,
            Arc::from("U1"),
            Arc::from("LM358"),
        ))
        .unwrap();
    let u1 = match ch2.added[..] {
        [ItemId::Part(id)] => id,
        ref other => panic!("expected part: {other:?}"),
    };
    circuit.update(&doc, &symbols, &ch2);

    let unparsed_handles: BTreeSet<&str> = circuit
        .tier0_findings()
        .iter()
        .filter(|f| f.id == "value.unparsed")
        .map(|f| f.handles[0].as_str())
        .collect();
    assert_eq!(
        unparsed_handles,
        [format!("part:{}", r3.0), format!("part:{}", r4.0)]
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>()
    );
    assert!(!unparsed_handles.contains(format!("part:{}", u1.0).as_str()));
}

/// `CTC-name-01` (`context-plan.md` §10): Labels `VCC` and `V3V3` shorted by a wire produce one
/// net with key `net:"V3V3"`, display name `V3V3`, candidate `VCC`, and finding `names.multiple`
/// naming both labels; rename and undo restore cleanly.
#[test]
fn ctc_name_01_shorted_vcc_v3v3_and_names_multiple() {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    add_wire(&mut doc, pt(0, 0), pt(6, 0));
    let l_vcc = add_label(&mut doc, pt(0, 0), "VCC");
    let l_v3v3 = add_label(&mut doc, pt(6, 0), "V3V3");

    let mut circuit = Circuit::build(&doc, &symbols);
    let net_row = circuit
        .net_row_by_doc_id(doc.net_at(pt(0, 0)).unwrap())
        .unwrap();
    assert_eq!(circuit.net_key(net_row).to_string(), "net:\"V3V3\"");
    assert_eq!(circuit.net_display_name(net_row), "V3V3");
    let cands: Vec<&str> = circuit.net_candidate_names(net_row).collect();
    assert_eq!(cands, vec!["VCC"]);

    let mult: Vec<_> = circuit
        .tier0_findings()
        .iter()
        .filter(|f| f.id == "names.multiple")
        .collect();
    assert_eq!(mult.len(), 1);
    assert_eq!(
        mult[0].handles,
        vec![format!("label:{}", l_v3v3.0), format!("label:{}", l_vcc.0)]
    );

    // Rename V3V3 -> VCC collapses distinct names so `names.multiple` clears; undo restores it.
    let ch = doc
        .apply(Command::SetText {
            item: ItemId::Label(l_v3v3),
            field: TextField::Label,
            text: Arc::from("VCC"),
        })
        .unwrap();
    circuit.update(&doc, &symbols, &ch);
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .all(|f| f.id != "names.multiple")
    );
    let undo_ch = doc.undo().unwrap();
    circuit.update(&doc, &symbols, &undo_ch);
    assert_eq!(
        circuit.tier0_findings(),
        Circuit::build(&doc, &symbols).tier0_findings()
    );
}

#[test]
fn ctc_key_04_05_ctc_name_01_and_ctc_gnd_01() {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    let r1 = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(0, 0),
        Orient::IDENTITY,
        "R1",
        "10k",
    );
    let r2 = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(6, 0),
        Orient::IDENTITY,
        "R2",
        "10k",
    );
    let p_r1_2 = doc.pins(r1).unwrap()[1];
    let p_r2_1 = doc.pins(r2).unwrap()[0];
    add_wire(&mut doc, p_r1_2, p_r2_1);

    let l_zout = add_label(&mut doc, pt(3, 0), "ZOUT");
    let l_ain = add_label(&mut doc, p_r2_1, "AIN");
    let l_solo = add_label(&mut doc, pt(0, 8), "SOLO");
    let p_r1_1 = doc.pins(r1).unwrap()[0];
    let _l_gnd = add_label(&mut doc, p_r1_1, "GND");

    let mut circuit = Circuit::build(&doc, &symbols);
    assert_eq!(
        oracle_tier0_findings(&doc, &symbols, &circuit),
        items_to_oracle_set(circuit.tier0_findings())
    );

    let gnd_net = circuit
        .net_row_by_doc_id(doc.net_at(p_r1_1).unwrap())
        .unwrap();
    assert!(!circuit.net_is_ground_reference(gnd_net));
    assert!(circuit.tier0_findings().iter().any(|f| {
        f.id == "ground.name_only"
            && f.severity == FindingSeverity::Info
            && f.evidence == EvidenceTier::Heuristic
            && f.handles == vec![circuit.net_key(gnd_net).to_string()]
    }));
    assert!(circuit.tier0_findings().iter().any(|f| {
        f.id == "names.multiple"
            && f.handles == vec![format!("label:{}", l_ain.0), format!("label:{}", l_zout.0)]
    }));
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .any(|f| f.id == "label.dangling" && f.handles == vec![format!("label:{}", l_solo.0)])
    );
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .any(|f| f.id == "net.no_pins" && f.handles == vec!["net:\"SOLO\""])
    );

    // CTC-key-04: deleting all bridging wires between r1.2 and r2.1 splits the net and updates findings.
    let wire_items: Vec<ItemId> = doc.wires().map(|(w, _)| ItemId::Wire(w)).collect();
    let ch = doc
        .apply(Command::Delete {
            items: wire_items,
            with_wires: false,
        })
        .unwrap();
    circuit.update(&doc, &symbols, &ch);
    assert_eq!(
        oracle_tier0_findings(&doc, &symbols, &circuit),
        items_to_oracle_set(circuit.tier0_findings())
    );
    assert!(
        circuit.tier0_findings().iter().any(|f| {
            f.id == "label.dangling" && f.handles == vec![format!("label:{}", l_zout.0)]
        })
    );

    // Connecting a wire to SOLO clears label.dangling while net.no_pins stays until a pin joins.
    let ch = doc
        .apply(Command::AddWires(vec![Wire {
            a: pt(0, 8),
            b: pt(2, 8),
        }]))
        .unwrap();
    circuit.update(&doc, &symbols, &ch);
    assert!(circuit.tier0_findings().iter().all(|f| {
        !(f.id == "label.dangling" && f.handles == vec![format!("label:{}", l_solo.0)])
    }));
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .any(|f| f.id == "net.no_pins" && f.handles == vec!["net:\"SOLO\""])
    );

    // Adding a Ground symbol connected to l_gnd clears BOTH ground.name_only and ground.missing.
    let g_sym = symbols.by_name("Ground-COM-General").unwrap();
    let ch = doc
        .apply(symbols.place_command(
            g_sym,
            p_r1_1,
            Orient::IDENTITY,
            Arc::from(""),
            Arc::from(""),
        ))
        .unwrap();
    circuit.update(&doc, &symbols, &ch);
    let gnd_net = circuit
        .net_row_by_doc_id(doc.net_at(p_r1_1).unwrap())
        .unwrap();
    assert!(circuit.net_is_ground_reference(gnd_net));
    assert!(!circuit.net_ground_evidence(gnd_net).is_empty());
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .all(|f| f.id != "ground.name_only" && f.id != "ground.missing")
    );
}

#[test]
fn section_9_4_ascii_folding_and_blank_designator_edges() {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();

    // Whitespace is NOT trimmed; non-ASCII is NOT folded ("É" != "é").
    let _l1 = add_label(&mut doc, pt(0, 0), "Énet");
    let _l2 = add_label(&mut doc, pt(0, 2), "énet");
    let _l3 = add_label(&mut doc, pt(0, 4), " gnd");
    let l4 = add_label(&mut doc, pt(0, 6), "GND");
    let l5 = add_label(&mut doc, pt(0, 8), "gNd");

    let c1 = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(5, 0),
        Orient::IDENTITY,
        "",
        "1k",
    );
    let c2 = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(5, 4),
        Orient::IDENTITY,
        "\t  ",
        "1k",
    );
    let pr = place_symbol(
        &mut doc,
        &symbols,
        "Power-Omnia-RailPos",
        pt(10, 0),
        Orient::IDENTITY,
        "  ",
        "",
    );
    let gnd = place_symbol(
        &mut doc,
        &symbols,
        "Ground-COM-General",
        pt(10, 4),
        Orient::IDENTITY,
        "",
        "",
    );
    let inst = place_symbol(
        &mut doc,
        &symbols,
        "Instrument-Omnia-XMM",
        pt(15, 0),
        Orient::IDENTITY,
        " ",
        "",
    );
    let nbsp_p = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(15, 6),
        Orient::IDENTITY,
        "\u{00A0}",
        "1k",
    );

    let circuit = Circuit::build(&doc, &symbols);
    assert_eq!(
        oracle_tier0_findings(&doc, &symbols, &circuit),
        items_to_oracle_set(circuit.tier0_findings())
    );

    let case_findings: Vec<_> = circuit
        .tier0_findings()
        .iter()
        .filter(|f| f.id == "names.case")
        .collect();
    assert_eq!(case_findings.len(), 1);
    assert_eq!(
        case_findings[0].handles,
        vec![format!("label:{}", l4.0), format!("label:{}", l5.0)]
    );

    let expected_blanks: BTreeSet<String> = [
        format!("part:{}", c1.0),
        format!("part:{}", c2.0),
        format!("part:{}", inst.0),
    ]
    .into_iter()
    .collect();
    let actual_blanks: BTreeSet<String> = circuit
        .tier0_findings()
        .iter()
        .filter(|f| f.id == "designator.blank")
        .map(|f| f.handles[0].clone())
        .collect();
    assert_eq!(actual_blanks, expected_blanks);
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .all(|f| f.id != "designator.duplicate")
    );
    assert!(
        !actual_blanks.contains(&format!("part:{}", pr.0))
            && !actual_blanks.contains(&format!("part:{}", gnd.0))
            && !actual_blanks.contains(&format!("part:{}", nbsp_p.0))
    );
}

#[test]
fn section_9_4_ground_missing_transitions_and_tier_selector() {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    let mut circuit = Circuit::build(&doc, &symbols);
    assert!(circuit.tier0_findings().is_empty());

    // Sheet with only Ground symbols has no ground.missing.
    let g_sym = symbols.by_name("Ground-COM-General").unwrap();
    let ch = doc
        .apply(symbols.place_command(
            g_sym,
            pt(0, 0),
            Orient::IDENTITY,
            Arc::from(""),
            Arc::from(""),
        ))
        .unwrap();
    let g1 = match ch.added[..] {
        [ItemId::Part(id)] => id,
        ref other => panic!("expected gnd: {other:?}"),
    };
    circuit.update(&doc, &symbols, &ch);
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .all(|f| f.id != "ground.missing")
    );

    // Delete Ground, add R2 and R1 -> ground.missing names lowest canonical non-ground part (R1).
    let r_sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
    let ch = doc
        .apply(Command::Batch(vec![
            Command::Delete {
                items: vec![ItemId::Part(g1)],
                with_wires: false,
            },
            symbols.place_command(
                r_sym,
                pt(0, 4),
                Orient::IDENTITY,
                Arc::from("R2"),
                Arc::from("10k"),
            ),
            symbols.place_command(
                r_sym,
                pt(0, 8),
                Orient::IDENTITY,
                Arc::from("R1"),
                Arc::from("10k"),
            ),
        ]))
        .unwrap();
    let r2 = match ch.added[0] {
        ItemId::Part(id) => id,
        other => panic!("expected part: {other:?}"),
    };
    let r1 = match ch.added[1] {
        ItemId::Part(id) => id,
        other => panic!("expected part: {other:?}"),
    };
    circuit.update(&doc, &symbols, &ch);
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .any(|f| f.id == "ground.missing" && f.handles == vec![format!("part:{}", r1.0)])
    );

    // Delete R1 -> ground.missing handle updates incrementally to R2.
    let ch = doc
        .apply(Command::Delete {
            items: vec![ItemId::Part(r1)],
            with_wires: false,
        })
        .unwrap();
    circuit.update(&doc, &symbols, &ch);
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .any(|f| f.id == "ground.missing" && f.handles == vec![format!("part:{}", r2.0)])
    );

    // Add label "0" on R2 pin 1 -> declared ground clears ground.missing.
    let ch = doc
        .apply(Command::AddLabel(Label {
            at: doc.pins(r2).unwrap()[0],
            text: Arc::from("0"),
        }))
        .unwrap();
    let l0 = match ch.added[..] {
        [ItemId::Label(id)] => id,
        ref other => panic!("expected label: {other:?}"),
    };
    circuit.update(&doc, &symbols, &ch);
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .all(|f| f.id != "ground.missing")
    );

    // Delete "0" label -> ground.missing reappears.
    let ch = doc
        .apply(Command::Delete {
            items: vec![ItemId::Label(l0)],
            with_wires: false,
        })
        .unwrap();
    circuit.update(&doc, &symbols, &ch);
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .any(|f| f.id == "ground.missing" && f.handles == vec![format!("part:{}", r2.0)])
    );

    // Verify `Circuit::findings(Tier)` API.
    let t0_len = circuit.tier0_findings().len();
    assert_eq!(circuit.findings(Tier::Tier0).len(), t0_len);
    assert_eq!(circuit.findings(Tier::All).len(), t0_len);
    assert!(circuit.findings(Tier::Tier1).is_empty());
    assert!(circuit.findings(Tier::Tier2).is_empty());
    assert!(circuit.findings(Tier::Tier3).is_empty());
}

#[test]
fn cinv2_multi_delete_names_case_and_designator_duplicate_reproducers() {
    let symbols = SymbolLibrary::builtin();

    // 1. `names.case` multi-delete reproducer: QA qa RA rA ra SA sA sa TA ta, then one
    // multi-item Delete of RA and SA (must match fresh rebuild in both findings and views).
    let mut doc = Doc::new();
    let mut label_ids = Vec::new();
    for (idx, txt) in ["QA", "qa", "RA", "rA", "ra", "SA", "sA", "sa", "TA", "ta"]
        .into_iter()
        .enumerate()
    {
        let gx = i32::try_from(idx).unwrap() * 2;
        label_ids.push(add_label(&mut doc, pt(gx, 0), txt));
    }
    let mut circuit = Circuit::build(&doc, &symbols);
    let ra_id = label_ids[2];
    let sa_id = label_ids[5];
    let ch = doc
        .apply(Command::Delete {
            items: vec![ItemId::Label(ra_id), ItemId::Label(sa_id)],
            with_wires: false,
        })
        .unwrap();
    circuit.update(&doc, &symbols, &ch);
    let fresh = Circuit::build(&doc, &symbols);
    assert_eq!(circuit.tier0_findings(), fresh.tier0_findings());
    assert_eq!(circuit.finding_tier_counts(), fresh.finding_tier_counts());
    assert_eq!(
        oracle_tier0_findings(&doc, &symbols, &fresh),
        items_to_oracle_set(circuit.tier0_findings())
    );

    // 2. `designator.duplicate` multi-part Delete across varied relative coordinates/layouts.
    for rev in [false, true] {
        let mut pdoc = Doc::new();
        let mut specs: Vec<(&str, i32, i32)> = vec![
            ("Q1", 0, 0),
            ("q1", 0, 4),
            ("R1", 4, 0),
            ("r1", 4, 4),
            ("R1", 4, 8),
            ("S1", 8, 0),
            ("s1", 8, 4),
            ("S1", 8, 8),
            ("T1", 12, 0),
            ("t1", 12, 4),
        ];
        if rev {
            specs.reverse();
        }
        let mut pids = Vec::new();
        for (des, gx, gy) in specs {
            pids.push(place_symbol(
                &mut pdoc,
                &symbols,
                "Resistor-IEEE-Standard",
                pt(gx, gy),
                Orient::IDENTITY,
                des,
                "10k",
            ));
        }
        let mut pcirc = Circuit::build(&pdoc, &symbols);
        let del_r = pids
            .iter()
            .copied()
            .find(|&p| pdoc.part(p).unwrap().designator.as_ref() == "R1")
            .unwrap();
        let del_s = pids
            .iter()
            .copied()
            .find(|&p| pdoc.part(p).unwrap().designator.as_ref() == "S1")
            .unwrap();
        let ch = pdoc
            .apply(Command::Delete {
                items: vec![ItemId::Part(del_r), ItemId::Part(del_s)],
                with_wires: false,
            })
            .unwrap();
        pcirc.update(&pdoc, &symbols, &ch);
        let pfresh = Circuit::build(&pdoc, &symbols);
        assert_eq!(pcirc.tier0_findings(), pfresh.tier0_findings());
        assert_eq!(pcirc.finding_tier_counts(), pfresh.finding_tier_counts());
        assert_eq!(
            oracle_tier0_findings(&pdoc, &symbols, &pfresh),
            items_to_oracle_set(pcirc.tier0_findings())
        );
    }
}

#[derive(Debug, Clone)]
enum GenOp {
    PlacePart {
        sym_idx: usize,
        gx: i32,
        gy: i32,
        des_idx: usize,
        val_idx: usize,
    },
    PlaceModelled {
        gx: i32,
        gy: i32,
        des_idx: usize,
        param_idx: usize,
    },
    AddWire {
        x0: i32,
        y0: i32,
        horiz: bool,
        len: i32,
    },
    AddLabel {
        gx: i32,
        gy: i32,
        txt_idx: usize,
    },
    RenamePart {
        pick: usize,
        des_idx: usize,
    },
    ChangeValue {
        pick: usize,
        val_idx: usize,
    },
    SetParam {
        pick: usize,
        param_idx: Option<usize>,
    },
    UpdatePartDef {
        pick: usize,
        param_idx: usize,
    },
    RenameLabel {
        pick: usize,
        txt_idx: usize,
    },
    Move {
        p_pick: usize,
        l_pick: usize,
        dx: i32,
        dy: i32,
    },
    Reorient {
        pick: usize,
        orient_idx: usize,
    },
    DeleteMulti {
        p1: usize,
        p2: usize,
        l1: usize,
        l2: usize,
        w1: usize,
        with_wires: bool,
    },
    Undo,
    Redo,
}

fn gen_op_strategy() -> impl Strategy<Value = GenOp> {
    prop_oneof![
        3 => (0usize..6, -3i32..=3, -3i32..=3, 0usize..9, 0usize..6).prop_map(
            |(sym_idx, gx, gy, des_idx, val_idx)| GenOp::PlacePart {
                sym_idx,
                gx: gx * 4,
                gy: gy * 3,
                des_idx,
                val_idx,
            }
        ),
        2 => (-3i32..=3, -3i32..=3, 0usize..9, 0usize..4).prop_map(
            |(gx, gy, des_idx, param_idx)| GenOp::PlaceModelled {
                gx: gx * 4,
                gy: gy * 3,
                des_idx,
                param_idx,
            }
        ),
        2 => (-6i32..=6, -6i32..=6, any::<bool>(), 1i32..=6).prop_map(
            |(x0, y0, horiz, len)| GenOp::AddWire { x0, y0, horiz, len }
        ),
        3 => (-6i32..=6, -6i32..=6, 0usize..9).prop_map(|(gx, gy, txt_idx)| GenOp::AddLabel {
            gx,
            gy,
            txt_idx
        }),
        2 => (0usize..32, 0usize..9).prop_map(|(pick, des_idx)| GenOp::RenamePart { pick, des_idx }),
        2 => (0usize..32, 0usize..6).prop_map(|(pick, val_idx)| GenOp::ChangeValue { pick, val_idx }),
        2 => (0usize..32, prop::option::of(0usize..4)).prop_map(|(pick, param_idx)| GenOp::SetParam {
            pick,
            param_idx
        }),
        1 => (0usize..32, 0usize..4).prop_map(|(pick, param_idx)| GenOp::UpdatePartDef {
            pick,
            param_idx
        }),
        2 => (0usize..32, 0usize..9).prop_map(|(pick, txt_idx)| GenOp::RenameLabel { pick, txt_idx }),
        2 => (0usize..32, 0usize..32, -2i32..=2, -2i32..=2).prop_map(
            |(p_pick, l_pick, dx, dy)| GenOp::Move {
                p_pick,
                l_pick,
                dx,
                dy
            }
        ),
        2 => (0usize..32, 0usize..4).prop_map(|(pick, orient_idx)| GenOp::Reorient { pick, orient_idx }),
        3 => (0usize..32, 0usize..32, 0usize..32, 0usize..32, 0usize..32, any::<bool>()).prop_map(
            |(p1, p2, l1, l2, w1, with_wires)| GenOp::DeleteMulti {
                p1,
                p2,
                l1,
                l2,
                w1,
                with_wires,
            }
        ),
        1 => Just(GenOp::Undo),
        1 => Just(GenOp::Redo),
    ]
}

#[test]
fn cinv8_random_edit_sequences_match_independent_oracle_and_rebuild_proptest() {
    let symbols = SymbolLibrary::builtin();
    let sym_names = [
        "Resistor-IEEE-Standard",
        "Capacitor-IEEE-NonPolarized",
        "Ground-COM-General",
        "Power-Omnia-RailPos",
        "Instrument-Omnia-XMM",
        "IC-COM-OpAmp",
    ];
    let designators = ["R1", "r1", "R2", "", "  ", "\t", "U1", "GND", "\u{00A0}"];
    let values = ["10k", "4.7uF", "bogus_val", "", "  ", "LM358"];
    let param_values = ["1k", "10k", "47k", "100k"];
    let label_texts = ["GND", "gnd", "agnd", "VCC", "vcc", "0", "IN", " gnd", "É"];
    let orients = [
        Orient::ROT_90,
        Orient::ROT_180,
        Orient::ROT_270,
        Orient::FLIP_X,
    ];
    let follow = FollowPolicy::new(false, 2, false).unwrap();

    let mut runner = proptest::test_runner::TestRunner::new(ProptestConfig::with_cases(40));
    let strat = prop::collection::vec(gen_op_strategy(), 1..=30);
    runner
        .run(&strat, |ops| {
            let mut doc = Doc::new();
            let mut circuit = Circuit::build(&doc, &symbols);

            for op in ops {
                let change = match op {
                    GenOp::PlacePart {
                        sym_idx,
                        gx,
                        gy,
                        des_idx,
                        val_idx,
                    } => {
                        let sym_id = symbols.by_name(sym_names[sym_idx]).unwrap();
                        let cmd = symbols.place_command(
                            sym_id,
                            pt(gx, gy),
                            Orient::IDENTITY,
                            Arc::from(designators[des_idx]),
                            Arc::from(values[val_idx]),
                        );
                        doc.apply(cmd).ok()
                    }
                    GenOp::PlaceModelled {
                        gx,
                        gy,
                        des_idx,
                        param_idx,
                    } => {
                        let raw = param_values[param_idx];
                        let def = modelled_resistor_def(&symbols, raw);
                        doc.apply(Command::PlacePart {
                            part: Part {
                                symbol: def.symbol,
                                at: pt(gx, gy),
                                orient: Orient::IDENTITY,
                                designator: Arc::from(designators[des_idx]),
                                value: Arc::from(raw),
                            },
                            local_pins: def.local_pins.clone(),
                            local_bounds: def.local_bounds,
                            def: PlaceDef::Embed(Arc::clone(&def)),
                            params: Params::default(),
                        })
                        .ok()
                    }
                    GenOp::AddWire { x0, y0, horiz, len } => {
                        let a = pt(x0, y0);
                        let b = if horiz {
                            pt(x0 + len, y0)
                        } else {
                            pt(x0, y0 + len)
                        };
                        doc.apply(Command::AddWires(vec![Wire { a, b }])).ok()
                    }
                    GenOp::AddLabel { gx, gy, txt_idx } => doc
                        .apply(Command::AddLabel(Label {
                            at: pt(gx, gy),
                            text: Arc::from(label_texts[txt_idx]),
                        }))
                        .ok(),
                    GenOp::RenamePart { pick, des_idx } => {
                        let pids: Vec<PartId> = doc.parts().map(|(id, _)| id).collect();
                        if pids.is_empty() {
                            None
                        } else {
                            let pid = pids[pick % pids.len()];
                            doc.apply(Command::SetText {
                                item: ItemId::Part(pid),
                                field: TextField::Designator,
                                text: Arc::from(designators[des_idx]),
                            })
                            .ok()
                        }
                    }
                    GenOp::ChangeValue { pick, val_idx } => {
                        let pids: Vec<PartId> = doc.parts().map(|(id, _)| id).collect();
                        if pids.is_empty() {
                            None
                        } else {
                            let pid = pids[pick % pids.len()];
                            doc.apply(Command::SetText {
                                item: ItemId::Part(pid),
                                field: TextField::Value,
                                text: Arc::from(values[val_idx]),
                            })
                            .ok()
                        }
                    }
                    GenOp::SetParam { pick, param_idx } => {
                        let modelled: Vec<PartId> = doc
                            .parts()
                            .filter(|&(pid, _)| {
                                doc.part_def_id(pid)
                                    .and_then(|d| doc.part_def(d))
                                    .is_some_and(|d| !d.is_unmodelled())
                            })
                            .map(|(pid, _)| pid)
                            .collect();
                        if modelled.is_empty() {
                            None
                        } else {
                            let pid = modelled[pick % modelled.len()];
                            let val = param_idx.map(|pi| real_param(param_values[pi], Some("ohm")));
                            doc.apply(Command::SetParam {
                                part: pid,
                                name: Arc::from("resistance"),
                                value: val,
                            })
                            .ok()
                        }
                    }
                    GenOp::UpdatePartDef { pick, param_idx } => {
                        let def_ids: Vec<_> = doc
                            .parts()
                            .filter_map(|(pid, _)| {
                                doc.part_def_id(pid).filter(|&d| {
                                    doc.part_def(d).is_some_and(|def| !def.is_unmodelled())
                                })
                            })
                            .collect();
                        if def_ids.is_empty() {
                            None
                        } else {
                            let from = def_ids[pick % def_ids.len()];
                            let to = modelled_resistor_def(&symbols, param_values[param_idx]);
                            doc.apply(Command::UpdatePartDef { from, to }).ok()
                        }
                    }
                    GenOp::RenameLabel { pick, txt_idx } => {
                        let lids: Vec<LabelId> = doc.labels().map(|(id, _)| id).collect();
                        if lids.is_empty() {
                            None
                        } else {
                            let lid = lids[pick % lids.len()];
                            doc.apply(Command::SetText {
                                item: ItemId::Label(lid),
                                field: TextField::Label,
                                text: Arc::from(label_texts[txt_idx]),
                            })
                            .ok()
                        }
                    }
                    GenOp::Move {
                        p_pick,
                        l_pick,
                        dx,
                        dy,
                    } => {
                        let pids: Vec<PartId> = doc.parts().map(|(id, _)| id).collect();
                        let lids: Vec<LabelId> = doc.labels().map(|(id, _)| id).collect();
                        let mut items = Vec::new();
                        if !pids.is_empty() {
                            items.push(ItemId::Part(pids[p_pick % pids.len()]));
                        }
                        if !lids.is_empty() {
                            items.push(ItemId::Label(lids[l_pick % lids.len()]));
                        }
                        if items.is_empty() || (dx == 0 && dy == 0) {
                            None
                        } else {
                            doc.apply(Command::Move {
                                items,
                                delta: pt(dx, dy),
                                follow,
                            })
                            .ok()
                        }
                    }
                    GenOp::Reorient { pick, orient_idx } => {
                        let pids: Vec<PartId> = doc.parts().map(|(id, _)| id).collect();
                        if pids.is_empty() {
                            None
                        } else {
                            let pid = pids[pick % pids.len()];
                            let pivot = doc.part(pid).unwrap().at;
                            doc.apply(Command::Reorient {
                                items: vec![ItemId::Part(pid)],
                                pivot,
                                by: orients[orient_idx],
                                follow,
                            })
                            .ok()
                        }
                    }
                    GenOp::DeleteMulti {
                        p1,
                        p2,
                        l1,
                        l2,
                        w1,
                        with_wires,
                    } => {
                        let pids: Vec<PartId> = doc.parts().map(|(id, _)| id).collect();
                        let lids: Vec<LabelId> = doc.labels().map(|(id, _)| id).collect();
                        let wids: Vec<_> = doc.wires().map(|(id, _)| id).collect();
                        let mut items = Vec::new();
                        if !pids.is_empty() {
                            let a = pids[p1 % pids.len()];
                            items.push(ItemId::Part(a));
                            let b = pids[p2 % pids.len()];
                            if b != a {
                                items.push(ItemId::Part(b));
                            }
                        }
                        if !lids.is_empty() {
                            let a = lids[l1 % lids.len()];
                            items.push(ItemId::Label(a));
                            let b = lids[l2 % lids.len()];
                            if b != a {
                                items.push(ItemId::Label(b));
                            }
                        }
                        if !wids.is_empty() {
                            items.push(ItemId::Wire(wids[w1 % wids.len()]));
                        }
                        if items.is_empty() {
                            None
                        } else {
                            doc.apply(Command::Delete { items, with_wires }).ok()
                        }
                    }
                    GenOp::Undo => doc.undo(),
                    GenOp::Redo => doc.redo(),
                };

                let Some(ch) = change else {
                    continue;
                };
                circuit.update(&doc, &symbols, &ch);

                let fresh = Circuit::build(&doc, &symbols);
                prop_assert_eq!(circuit.tier0_findings(), fresh.tier0_findings());
                prop_assert_eq!(circuit.finding_tier_counts(), fresh.finding_tier_counts());

                let expected = oracle_tier0_findings(&doc, &symbols, &fresh);
                let actual = items_to_oracle_set(circuit.tier0_findings());
                prop_assert_eq!(actual, expected);

                for fmt in [Format::Lines, Format::Json] {
                    for views in [
                        vec![],
                        vec![ViewSpec::Findings {
                            tier: Some(0),
                            handle: None,
                        }],
                    ] {
                        let req = ViewRequest {
                            views,
                            budget: RenderBudget::default(),
                            format: fmt,
                        };
                        let mut inc_out = Vec::new();
                        let mut fresh_out = Vec::new();
                        let mut inc_ctx = ViewContext::new(&circuit, &doc, &symbols);
                        let mut fresh_ctx = ViewContext::new(&fresh, &doc, &symbols);
                        Circuit::render_with_context(&mut inc_ctx, &req, &mut inc_out).unwrap();
                        Circuit::render_with_context(&mut fresh_ctx, &req, &mut fresh_out).unwrap();
                        prop_assert_eq!(inc_out, fresh_out);
                    }
                }
            }
            Ok(())
        })
        .expect("CINV8 random edit proptest failed");
}

#[test]
fn slot_reuse_deletion_preserves_tier0_findings_exact_match() {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    let r1 = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(0, 0),
        Orient::IDENTITY,
        "R1",
        "bad_val",
    );
    let _r2 = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(0, 6),
        Orient::IDENTITY,
        "R1",
        "10k",
    );
    let mut circuit = Circuit::build(&doc, &symbols);

    // Same-batch deletion of r1 and addition of c3 reuses slot 0.
    let sym = symbols.by_name("Capacitor-IEEE-NonPolarized").unwrap();
    let ch = doc
        .apply(Command::Batch(vec![
            Command::Delete {
                items: vec![ItemId::Part(r1)],
                with_wires: false,
            },
            symbols.place_command(
                sym,
                pt(6, 0),
                Orient::IDENTITY,
                Arc::from("  "),
                Arc::from("bad_cap"),
            ),
        ]))
        .unwrap();
    circuit.update(&doc, &symbols, &ch);
    let fresh = Circuit::build(&doc, &symbols);
    assert_eq!(circuit.tier0_findings(), fresh.tier0_findings());
    assert_eq!(circuit.finding_tier_counts(), fresh.finding_tier_counts());
    assert_eq!(
        oracle_tier0_findings(&doc, &symbols, &fresh),
        items_to_oracle_set(circuit.tier0_findings())
    );
}

#[test]
fn cinv2_outline_cache_and_views_slot_reuse_plus_cinv3_tier0_both_formats() {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    let r1 = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(0, 0),
        Orient::IDENTITY,
        "R1",
        "bad_val",
    );
    let _r1_dup = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(0, 6),
        Orient::IDENTITY,
        "r1",
        "10k",
    );
    let _blank = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(6, 0),
        Orient::IDENTITY,
        "  ",
        "4k7",
    );
    let l_gnd = add_label(&mut doc, pt(12, 0), "GND");
    let _l_gnd_case = add_label(&mut doc, pt(12, 4), "gnd");

    let mut inc_circuit = Circuit::build(&doc, &symbols);
    let mut inc_cache = OutlineCache::build(&inc_circuit, &doc, &symbols);

    // Same-batch deletion of r1 and l_gnd with immediate additions reusing their arena slots.
    let c_sym = symbols.by_name("Capacitor-IEEE-NonPolarized").unwrap();
    let ch = doc
        .apply(Command::Batch(vec![
            Command::Delete {
                items: vec![ItemId::Part(r1), ItemId::Label(l_gnd)],
                with_wires: false,
            },
            symbols.place_command(
                c_sym,
                pt(0, -4),
                Orient::IDENTITY,
                Arc::from("C1"),
                Arc::from("bad_cap"),
            ),
            Command::AddLabel(Label {
                at: pt(12, 4),
                text: Arc::from("AGND"),
            }),
        ]))
        .unwrap();
    inc_circuit.update(&doc, &symbols, &ch);
    inc_cache.update(&inc_circuit, &doc, &symbols, &ch);

    let fresh_circuit = Circuit::build(&doc, &symbols);
    let mut fresh_cache = OutlineCache::build(&fresh_circuit, &doc, &symbols);

    // OutlineCache matches fresh rebuild after slot-reuse deletion + addition.
    assert_eq!(
        inc_cache.ordered_parts().len(),
        fresh_cache.ordered_parts().len()
    );
    for (&ip, &fp) in inc_cache
        .ordered_parts()
        .iter()
        .zip(fresh_cache.ordered_parts().iter())
    {
        assert_eq!(inc_circuit.part_id(ip), fresh_circuit.part_id(fp));
        assert_eq!(inc_cache.cached_line(ip), fresh_cache.cached_line(fp));
    }

    // Both Summary (tier0 counts) and Findings (tier 0) + Outline match rebuild in both formats.
    for fmt in [Format::Lines, Format::Json] {
        for views in [
            vec![],
            vec![ViewSpec::Outline { limit: None }],
            vec![ViewSpec::Findings {
                tier: Some(0),
                handle: None,
            }],
        ] {
            let req = ViewRequest {
                views,
                budget: RenderBudget::default(),
                format: fmt,
            };
            let mut inc_out = Vec::new();
            let mut fresh_out = Vec::new();
            {
                let mut ctx = ViewContext::new(&inc_circuit, &doc, &symbols)
                    .with_outline_cache(&mut inc_cache);
                Circuit::render_with_context(&mut ctx, &req, &mut inc_out).unwrap();
            }
            {
                let mut ctx = ViewContext::new(&fresh_circuit, &doc, &symbols)
                    .with_outline_cache(&mut fresh_cache);
                Circuit::render_with_context(&mut ctx, &req, &mut fresh_out).unwrap();
            }
            assert_eq!(inc_out, fresh_out);
        }
    }

    // CINV3: Reversed insertion order with id remapping produces identical findings & summary
    // across all 11 Tier 0 rules in both `lines/1` and JSON.
    let build_perm = |reverse: bool| -> (Doc, Circuit, BTreeMap<u32, usize>, BTreeMap<u32, usize>) {
        let mut d = Doc::new();
        let mut p_spec: Vec<(usize, &str, Pt, &str, &str)> = vec![
            (0, "Resistor-IEEE-Standard", pt(0, 0), "R1", "bad_r"),
            (1, "Resistor-IEEE-Standard", pt(0, 6), "r1", "10k"),
            (2, "Resistor-IEEE-Standard", pt(6, 0), "  ", "4k7"),
        ];
        let mut l_spec: Vec<(usize, Pt, &str)> = vec![
            (0, pt(20, 0), "GND"),
            (1, pt(20, 0), "gnd"),
            (2, pt(24, 0), "SOLO"),
        ];
        if reverse {
            p_spec.reverse();
            l_spec.reverse();
        }
        let mut p_map = BTreeMap::new();
        for (idx, sym_name, at, des, val) in p_spec {
            let id = place_symbol(&mut d, &symbols, sym_name, at, Orient::IDENTITY, des, val);
            p_map.insert(id.0, idx);
        }
        let mut l_map = BTreeMap::new();
        for (idx, at, txt) in l_spec {
            let id = add_label(&mut d, at, txt);
            l_map.insert(id.0, idx);
        }
        let c = Circuit::build(&d, &symbols);
        (d, c, p_map, l_map)
    };

    let norm = |raw: &str, p_map: &BTreeMap<u32, usize>, l_map: &BTreeMap<u32, usize>| -> String {
        let mut out = raw.to_owned();
        for (&id, &spec) in p_map {
            out = out.replace(&format!("net:pin:{id}."), &format!("net:pin:P{spec}."));
            out = out.replace(&format!("part:{id}#"), &format!("part:P{spec}#"));
            out = out.replace(&format!("part:{id}"), &format!("part:P{spec}"));
        }
        for (&id, &spec) in l_map {
            out = out.replace(&format!("label:{id}"), &format!("label:L{spec}"));
        }
        out
    };

    let (df, cf, p_f, l_f) = build_perm(false);
    let (dr, cr, p_r, l_r) = build_perm(true);
    for fmt in [Format::Lines, Format::Json] {
        for views in [
            vec![],
            vec![ViewSpec::Findings {
                tier: Some(0),
                handle: None,
            }],
        ] {
            let req = ViewRequest {
                views,
                budget: RenderBudget::Unlimited,
                format: fmt,
            };
            let mut out_f = Vec::new();
            let mut out_r = Vec::new();
            Circuit::render_with_context(
                &mut ViewContext::new(&cf, &df, &symbols),
                &req,
                &mut out_f,
            )
            .unwrap();
            Circuit::render_with_context(
                &mut ViewContext::new(&cr, &dr, &symbols),
                &req,
                &mut out_r,
            )
            .unwrap();
            assert_eq!(
                norm(&String::from_utf8(out_f).unwrap(), &p_f, &l_f),
                norm(&String::from_utf8(out_r).unwrap(), &p_r, &l_r)
            );
        }
    }
}

#[test]
fn lazy_tier0_findings_match_eager_across_updates_and_ground_missing_handle_change() {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    let r2 = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(0, 0),
        Orient::IDENTITY,
        "R2",
        "10k",
    );
    let r3 = place_symbol(
        &mut doc,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(0, 6),
        Orient::IDENTITY,
        "R3",
        "10k",
    );

    // `lazy` never calls `tier0_findings()` before updating; `eager` materializes immediately.
    let mut lazy = Circuit::build(&doc, &symbols);
    let mut eager = Circuit::build(&doc, &symbols);
    assert_eq!(lazy.finding_tier_counts(), eager.finding_tier_counts());
    let _ = eager.tier0_findings();

    // Step 1: rename R3 -> R1 without changing finding count, changing only `ground.missing`'s
    // anchor handle (`part:<r2>` -> `part:<r3>`) while `lazy` is still unmaterialized.
    let ch1 = doc
        .apply(Command::SetText {
            item: ItemId::Part(r3),
            field: TextField::Designator,
            text: Arc::from("R1"),
        })
        .unwrap();
    lazy.update(&doc, &symbols, &ch1);
    eager.update(&doc, &symbols, &ch1);
    assert_eq!(lazy.finding_tier_counts(), eager.finding_tier_counts());
    let fresh1 = Circuit::build(&doc, &symbols);
    assert_eq!(lazy.tier0_findings(), fresh1.tier0_findings());
    assert_eq!(eager.tier0_findings(), fresh1.tier0_findings());

    // Step 2: fresh unmaterialized circuit undergoes a finding-mutating edit (duplicate designator)
    // before its first `tier0_findings()` read.
    let mut lazy2 = Circuit::build(&doc, &symbols);
    let ch2 = doc
        .apply(Command::SetText {
            item: ItemId::Part(r2),
            field: TextField::Designator,
            text: Arc::from("r1"),
        })
        .unwrap();
    lazy2.update(&doc, &symbols, &ch2);
    let fresh2 = Circuit::build(&doc, &symbols);
    assert_eq!(lazy2.finding_tier_counts(), fresh2.finding_tier_counts());
    assert_eq!(lazy2.tier0_findings(), fresh2.tier0_findings());

    // Step 3a: value-only edit on a uniquely designated resistor in a grounded circuit touching a
    // net with two distinct labels (`names.multiple` only) before any `tier0_findings()` read.
    // Giving R2 value "22k" ensures both "10k" and "22k" are already cached valid during build,
    // exercising the touched-net `names.multiple` guard independently.
    let mut doc3a = Doc::new();
    let r1a = place_symbol(
        &mut doc3a,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(0, 0),
        Orient::IDENTITY,
        "R1",
        "10k",
    );
    let r2a = place_symbol(
        &mut doc3a,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(0, 6),
        Orient::IDENTITY,
        "R2",
        "22k",
    );
    let gnda = place_symbol(
        &mut doc3a,
        &symbols,
        "Ground-COM-General",
        pt(10, 0),
        Orient::IDENTITY,
        "GND1",
        "",
    );
    let r1a_p0 = doc3a.pins(r1a).unwrap()[0];
    let r1a_p1 = doc3a.pins(r1a).unwrap()[1];
    let r2a_p0 = doc3a.pins(r2a).unwrap()[0];
    let r2a_p1 = doc3a.pins(r2a).unwrap()[1];
    let gnda_p = doc3a.pins(gnda).unwrap()[0];
    doc3a
        .apply(Command::AddWires(vec![
            Wire {
                a: r1a_p0,
                b: r2a_p0,
            },
            Wire {
                a: r1a_p1,
                b: r2a_p1,
            },
            Wire {
                a: r1a_p1,
                b: gnda_p,
            },
        ]))
        .unwrap();
    doc3a
        .apply(Command::AddLabel(Label {
            at: r1a_p0,
            text: Arc::from("SIG"),
        }))
        .unwrap();
    doc3a
        .apply(Command::AddLabel(Label {
            at: r2a_p0,
            text: Arc::from("ALT"),
        }))
        .unwrap();

    let mut lazy3a = Circuit::build(&doc3a, &symbols);
    let ch3a = doc3a
        .apply(Command::SetText {
            item: ItemId::Part(r1a),
            field: TextField::Value,
            text: Arc::from("22k"),
        })
        .unwrap();
    lazy3a.update(&doc3a, &symbols, &ch3a);
    let fresh3a = Circuit::build(&doc3a, &symbols);
    assert_eq!(lazy3a.finding_tier_counts(), fresh3a.finding_tier_counts());
    assert_eq!(lazy3a.tier0_findings(), fresh3a.tier0_findings());

    // Step 3b: separate grounded circuit with ONLY same-name labels (no `names.multiple`): an
    // attached "SIG" label on R1.0-R2.0 plus a dangling "SIG" label inside R1's dirty region.
    // Both "10k" and "22k" are pre-cached valid via R2, exercising the dirty-label guard alone.
    let mut doc3b = Doc::new();
    let r1b = place_symbol(
        &mut doc3b,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(0, 0),
        Orient::IDENTITY,
        "R1",
        "10k",
    );
    let r2b = place_symbol(
        &mut doc3b,
        &symbols,
        "Resistor-IEEE-Standard",
        pt(0, 6),
        Orient::IDENTITY,
        "R2",
        "22k",
    );
    let gndb = place_symbol(
        &mut doc3b,
        &symbols,
        "Ground-COM-General",
        pt(10, 0),
        Orient::IDENTITY,
        "GND1",
        "",
    );
    let r1b_p0 = doc3b.pins(r1b).unwrap()[0];
    let r1b_p1 = doc3b.pins(r1b).unwrap()[1];
    let r2b_p0 = doc3b.pins(r2b).unwrap()[0];
    let r2b_p1 = doc3b.pins(r2b).unwrap()[1];
    let gndb_p = doc3b.pins(gndb).unwrap()[0];
    doc3b
        .apply(Command::AddWires(vec![
            Wire {
                a: r1b_p0,
                b: r2b_p0,
            },
            Wire {
                a: r1b_p1,
                b: r2b_p1,
            },
            Wire {
                a: r1b_p1,
                b: gndb_p,
            },
        ]))
        .unwrap();
    doc3b
        .apply(Command::AddLabel(Label {
            at: r1b_p0,
            text: Arc::from("SIG"),
        }))
        .unwrap();
    doc3b
        .apply(Command::AddLabel(Label {
            at: pt(0, 0),
            text: Arc::from("SIG"),
        }))
        .unwrap();

    let mut lazy3b = Circuit::build(&doc3b, &symbols);
    let ch3b = doc3b
        .apply(Command::SetText {
            item: ItemId::Part(r1b),
            field: TextField::Value,
            text: Arc::from("22k"),
        })
        .unwrap();
    lazy3b.update(&doc3b, &symbols, &ch3b);
    let fresh3b = Circuit::build(&doc3b, &symbols);
    assert_eq!(lazy3b.finding_tier_counts(), fresh3b.finding_tier_counts());
    assert_eq!(lazy3b.tier0_findings(), fresh3b.tier0_findings());
}
