//! Rails and the multi-source power graph (`C4.3`, `CD13`). This is a derived snapshot,
//! separate from solver bindings. Rebuild after edits; rows belong to the supplied circuit.

use omnia_doc::{Doc, EmbeddedPartDef, EmbeddedSimBinding, PartId, PrimitiveKind};

use crate::{Circuit, EvidenceTier, NetKind, NetRow, PinRole, SymbolClass};

/// Evidence retained for a rail, strongest first (`CD13`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailEvidence {
    PowerSymbol(PartId),
    PowerPin { part: PartId, pin: u32 },
    Name(String),
    RegulatorOutput(PartId),
    DecouplingBank(Vec<PartId>),
}

impl RailEvidence {
    pub const fn tier(&self) -> EvidenceTier {
        match self {
            Self::PowerSymbol(_) | Self::PowerPin { .. } => EvidenceTier::Declared,
            Self::Name(_) | Self::RegulatorOutput(_) | Self::DecouplingBank(_) => {
                EvidenceTier::Heuristic
            }
        }
    }

    const fn rank(&self) -> u8 {
        match self {
            Self::PowerSymbol(_) | Self::PowerPin { .. } => 0,
            Self::Name(_) => 1,
            Self::RegulatorOutput(_) | Self::DecouplingBank(_) => 2,
        }
    }
}

/// A rail with its strongest available evidence and all known sources. Power-role consumers
/// alone do not imply a source. A symbol may declare a rail even without a simulation model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rail {
    pub net: NetRow,
    pub evidence: RailEvidence,
    pub sources: Vec<PartId>,
}

/// Directed regulator input-to-output edge. Cycles, parallel edges and multiple sources are
/// retained; the graph is not forced into a tree. Regulator recognition is heuristic (`CD13`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegulatorEdge {
    pub part: PartId,
    pub input: NetRow,
    pub output: NetRow,
    pub evidence: EvidenceTier,
}

/// Revision-local power graph. Rails sort by declared, name, structure evidence, then CD18
/// net order. Parts sort by position, then lowest id (`CINV3`, `CINV10`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerGraph {
    pub revision: u64,
    pub rails: Vec<Rail>,
    pub regulators: Vec<RegulatorEdge>,
}

impl PowerGraph {
    /// Build from a circuit and its matching document snapshot (`CD1`). Does not mutate either.
    pub fn build(circuit: &Circuit, doc: &Doc) -> Self {
        assert_eq!(
            circuit.lineage(),
            doc.lineage(),
            "matching document lineage"
        );
        assert_eq!(circuit.revision(), doc.revision(), "matching revision");
        let mut parts: Vec<_> = circuit.part_rows().collect();
        parts.sort_by_key(|&row| {
            let id = circuit.part_id(row);
            let part = doc.part(id).expect("matching live part");
            (part.at.x, part.at.y, id)
        });
        // Incremental updates leave holes in the net columns; live count is not a row bound.
        let row_bound = circuit
            .net_rows()
            .map(|row| row.index() + 1)
            .max()
            .unwrap_or(0);
        let mut evidence = vec![None; row_bound];
        let mut sources = vec![Vec::new(); row_bound];
        let mut capacitors = vec![Vec::new(); row_bound];
        let mut regulators = Vec::new();
        let mut offer = |net: NetRow, item: RailEvidence| {
            if circuit.net_kind(net) != NetKind::Ground
                && evidence[net.index()]
                    .as_ref()
                    .is_none_or(|old: &RailEvidence| item.rank() < old.rank())
            {
                evidence[net.index()] = Some(item);
            }
        };
        // Equal-rank declared witnesses use geometry then lowest part id, as CD13 states;
        // within a part, stored pin order breaks the final tie. Neither declaration is stronger.
        for &row in &parts {
            let part = circuit.part_id(row);
            for pin in circuit.part_pin_rows(row) {
                let net = circuit.pin_net_row(pin);
                if circuit.part_symbol_class(row) == SymbolClass::PowerRail {
                    offer(net, RailEvidence::PowerSymbol(part));
                    sources[net.index()].push(part);
                } else if circuit.pin_role(pin) == PinRole::Power {
                    offer(
                        net,
                        RailEvidence::PowerPin {
                            part,
                            pin: circuit.pin_index(pin),
                        },
                    );
                }
            }
        }
        for net in circuit.net_rows() {
            if let Some(name) = std::iter::once(circuit.net_display_name(net))
                .chain(circuit.net_candidate_names(net))
                .find(|name| power_name(name))
            {
                offer(net, RailEvidence::Name(name.to_owned()));
            }
        }
        for row in parts {
            let part = circuit.part_id(row);
            let Some(def) = doc.part_def_id(part).and_then(|id| doc.part_def(id)) else {
                continue;
            };
            let net_at = |index: u32| circuit.net_of_pin(part, index).map(|n| n.row());
            if let Some((input, output)) = regulator_pins(def)
                .and_then(|(i, o)| Some((net_at(i)?, net_at(o)?)))
                .filter(|(i, o)| {
                    i != o
                        && circuit.net_kind(*i) != NetKind::Ground
                        && circuit.net_kind(*o) != NetKind::Ground
                })
            {
                offer(output, RailEvidence::RegulatorOutput(part));
                sources[output.index()].push(part);
                regulators.push(RegulatorEdge {
                    part,
                    input,
                    output,
                    evidence: EvidenceTier::Heuristic,
                });
            }
            if let EmbeddedSimBinding::Primitive { kind, terminals } = &def.sim {
                match kind {
                    PrimitiveKind::Rail
                    | PrimitiveKind::VSource
                    | PrimitiveKind::ISource
                    | PrimitiveKind::Vcvs
                    | PrimitiveKind::Ccvs => {
                        // PD5: the first pair is the source output (a rail has one).
                        // Retain negative supplies too; ground nets are excluded below.
                        for &pin in terminals.iter().take(2) {
                            if let Some(net) = net_at(u32::from(pin)) {
                                sources[net.index()].push(part);
                            }
                        }
                    }
                    PrimitiveKind::Capacitor => {
                        if let [a, b] = terminals.as_slice()
                            && let (Some(a), Some(b)) =
                                (net_at(u32::from(*a)), net_at(u32::from(*b)))
                        {
                            if circuit.net_kind(a) == NetKind::Ground
                                && circuit.net_kind(b) != NetKind::Ground
                            {
                                capacitors[b.index()].push(part);
                            } else if circuit.net_kind(b) == NetKind::Ground
                                && circuit.net_kind(a) != NetKind::Ground
                            {
                                capacitors[a.index()].push(part);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        for net in circuit.net_rows() {
            if capacitors[net.index()].len() >= 2 {
                offer(
                    net,
                    RailEvidence::DecouplingBank(std::mem::take(&mut capacitors[net.index()])),
                );
            }
        }
        let mut rails = Vec::new();
        for net in circuit.net_rows() {
            if let Some(item) = evidence[net.index()].take() {
                let mut rail_sources = std::mem::take(&mut sources[net.index()]);
                rail_sources.sort_by_key(|&id| {
                    let part = doc.part(id).expect("live source");
                    (part.at.x, part.at.y, id)
                });
                rail_sources.dedup();
                rails.push(Rail {
                    net,
                    evidence: item,
                    sources: rail_sources,
                });
            }
        }
        // The loop above walks CD18 order. A stable rank-only sort preserves it even when
        // incremental row allocation differs from a rebuild's dense row numbering.
        rails.sort_by_key(|rail| rail.evidence.rank());
        Self {
            revision: circuit.revision(),
            rails,
            regulators,
        }
    }
}

fn power_name(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    matches!(
        name.as_str(),
        "VCC" | "VDD" | "VSS" | "VEE" | "VIN" | "VBAT"
    ) || ["VCC_", "VDD_", "VSS_", "VEE_"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
        || name.strip_prefix(['+', '-']).is_some_and(|voltage| {
            voltage.contains('V')
                && voltage.bytes().any(|b| b.is_ascii_digit())
                && voltage
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b == b'V' || b == b'.')
        })
}

/// PD4 has no regulator class. Require an explicit regulator name/category and unambiguous
/// named input/output pins. Ordinary op-amps and digital outputs never imply regulator edges.
fn regulator_pins(def: &EmbeddedPartDef) -> Option<(u32, u32)> {
    if !def
        .name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|s| s.eq_ignore_ascii_case("regulator"))
        && !def.category.eq_ignore_ascii_case("regulators")
    {
        return None;
    }
    let mut input = None;
    let mut output = None;
    for (index, pin) in def.pins.iter().enumerate() {
        let name = pin.name.to_ascii_lowercase();
        let index = u32::try_from(index).ok()?;
        if matches!(name.as_str(), "in" | "vin")
            && matches!(
                pin.role,
                omnia_doc::PinRole::Input | omnia_doc::PinRole::Power
            )
            && input.replace(index).is_some()
        {
            return None;
        }
        if matches!(name.as_str(), "out" | "vout")
            && matches!(
                pin.role,
                omnia_doc::PinRole::Output | omnia_doc::PinRole::Power
            )
            && output.replace(index).is_some()
        {
            return None;
        }
    }
    Some((input?, output?))
}

#[cfg(test)]
mod tests {
    use super::{PowerGraph, RailEvidence};
    use crate::{Circuit, EvidenceTier};
    use omnia_doc::{
        Command, Doc, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding, ItemId, Label, Orient,
        Params, Part, PartId, PinRole, PlaceDef, PrimitiveKind, Pt,
    };
    use omnia_symbols::SymbolLibrary;
    use proptest::prelude::*;
    use std::sync::Arc;

    fn definition(symbols: &SymbolLibrary, name: &str) -> EmbeddedPartDef {
        let symbol = symbols.by_name(name).unwrap();
        let sym = symbols.get(symbol);
        EmbeddedPartDef {
            source_id: Arc::from("rails-test:fixture"),
            content_hash: None,
            name: Arc::from("fixture"),
            category: Arc::from("Tests"),
            description: Arc::from("C4.3 fixture"),
            designator_prefix: Arc::from("U"),
            symbol,
            local_pins: sym.pins.iter().map(|p| p.at).collect(),
            local_bounds: sym.bounds,
            pins: sym
                .pins
                .iter()
                .map(|p| EmbeddedPin {
                    number: Arc::from(p.number),
                    name: Arc::from(p.number),
                    role: PinRole::Passive,
                })
                .collect(),
            params: vec![],
            primary_param: None,
            sim: EmbeddedSimBinding::None,
        }
    }
    include!("../tests/fixtures/regulator.rs");

    fn placement(def: Arc<EmbeddedPartDef>, x: i32, name: &str) -> Command {
        Command::PlacePart {
            part: Part {
                symbol: def.symbol,
                at: Pt {
                    x: x * 50_800_000,
                    y: 0,
                },
                orient: Orient::IDENTITY,
                designator: Arc::from(name),
                value: Arc::from(""),
            },
            local_pins: def.local_pins.clone(),
            local_bounds: def.local_bounds,
            def: PlaceDef::Embed(def),
            params: Params::new(),
        }
    }

    fn place(doc: &mut Doc, def: Arc<EmbeddedPartDef>, x: i32, name: &str) -> PartId {
        let change = doc.apply(placement(def, x, name)).unwrap();
        let [ItemId::Part(id)] = change.added[..] else {
            panic!("one part")
        };
        id
    }
    fn label(doc: &mut Doc, id: PartId, pin: usize, text: &str) {
        doc.apply(Command::AddLabel(Label {
            at: doc.pins(id).unwrap()[pin],
            text: Arc::from(text),
        }))
        .unwrap();
    }
    fn named_pin(def: &EmbeddedPartDef, name: &str) -> usize {
        def.pins
            .iter()
            .position(|p| p.name.as_ref() == name)
            .unwrap()
    }
    fn graph(doc: &Doc) -> (Circuit, PowerGraph) {
        let c = Circuit::build(doc, &SymbolLibrary::builtin());
        let g = PowerGraph::build(&c, doc);
        (c, g)
    }
    fn source(symbols: &SymbolLibrary) -> Arc<EmbeddedPartDef> {
        let mut def = definition(symbols, "Resistor-IEEE-Standard");
        def.pins[0].role = PinRole::Power;
        def.pins[1].role = PinRole::Ground;
        def.sim = EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::VSource,
            terminals: vec![0, 1],
        };
        Arc::new(def)
    }

    /// CD13: a declared rail wins over its name, and a power consumer is not a source.
    #[test]
    fn cd13_single_rail() {
        let s = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let mut def = definition(&s, "Resistor-IEEE-Standard");
        def.pins[0].role = PinRole::Power;
        let p = place(&mut doc, Arc::new(def), 0, "U1");
        label(&mut doc, p, 0, "VCC");
        label(&mut doc, p, 1, "0");
        let (_, g) = graph(&doc);
        assert_eq!(g.rails.len(), 1);
        assert_eq!(g.rails[0].evidence.tier(), EvidenceTier::Declared);
        assert!(g.rails[0].sources.is_empty());
        assert!(g.regulators.is_empty());
    }

    fn series(order: &[usize]) -> Doc {
        let s = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let def = regulator(&s);
        for &i in order {
            if i < 2 {
                let p = place(&mut doc, source(&s), i as i32, &format!("V{i}"));
                label(&mut doc, p, 0, "VCC");
                label(&mut doc, p, 1, "0");
            } else {
                let p = place(&mut doc, def.clone(), i as i32, &format!("U{i}"));
                label(
                    &mut doc,
                    p,
                    named_pin(&def, "vin"),
                    if i == 2 { "VCC" } else { "MID" },
                );
                label(
                    &mut doc,
                    p,
                    named_pin(&def, "vout"),
                    if i == 2 { "MID" } else { "OUT" },
                );
                label(&mut doc, p, named_pin(&def, "gnd"), "0");
            }
        }
        doc
    }
    #[test]
    fn cd13_two_regulators_in_series_and_two_sources_on_one_rail() {
        let doc = series(&[0, 1, 2, 3]);
        let (c, g) = graph(&doc);
        assert_eq!(g.rails.len(), 3);
        assert_eq!(g.regulators.len(), 2);
        assert_eq!(c.net_display_name(g.rails[0].net), "VCC");
        assert_eq!(g.rails[0].sources.len(), 2);
        assert_eq!(g.regulators[0].output, g.regulators[1].input);
        for edge in &g.regulators {
            assert_eq!(edge.evidence, EvidenceTier::Heuristic);
            assert!(
                g.rails
                    .iter()
                    .any(|r| r.net == edge.output && r.sources == [edge.part])
            );
        }
    }
    /// CD13: graph semantics retain a regulator cycle instead of silently choosing a root.
    #[test]
    fn cd13_regulator_cycle_and_self_edge_refusal() {
        let symbols = SymbolLibrary::builtin();
        let def = regulator(&symbols);
        let mut doc = Doc::new();
        for i in 0..3 {
            let p = place(&mut doc, def.clone(), i, &format!("U{i}"));
            let (input, output) = match i {
                0 => ("A", "B"),
                1 => ("B", "A"),
                _ => ("SELF", "SELF"),
            };
            label(&mut doc, p, named_pin(&def, "vin"), input);
            label(&mut doc, p, named_pin(&def, "vout"), output);
            label(&mut doc, p, named_pin(&def, "gnd"), "0");
        }
        let (_, g) = graph(&doc);
        assert_eq!(g.rails.len(), 2);
        assert_eq!(g.regulators.len(), 2);
        assert_eq!(g.regulators[0].input, g.regulators[1].output);
        assert_eq!(g.regulators[0].output, g.regulators[1].input);
    }

    fn summary(doc: &Doc) -> String {
        let (c, g) = graph(doc);
        graph_summary(doc, &c, &g)
    }

    fn graph_summary(doc: &Doc, c: &Circuit, g: &PowerGraph) -> String {
        let rails: Vec<_> = g
            .rails
            .iter()
            .map(|r| {
                (
                    c.net_display_name(r.net),
                    match &r.evidence {
                        RailEvidence::PowerSymbol(p) => {
                            format!("symbol:{}", doc.part(*p).unwrap().designator)
                        }
                        RailEvidence::PowerPin { part, pin } => {
                            format!("pin:{}:{pin}", doc.part(*part).unwrap().designator)
                        }
                        RailEvidence::Name(name) => format!("name:{name}"),
                        RailEvidence::RegulatorOutput(p) => {
                            format!("regulator:{}", doc.part(*p).unwrap().designator)
                        }
                        RailEvidence::DecouplingBank(parts) => format!(
                            "bank:{:?}",
                            parts
                                .iter()
                                .map(|&p| doc.part(p).unwrap().designator.as_ref())
                                .collect::<Vec<_>>()
                        ),
                    },
                    r.sources
                        .iter()
                        .map(|&p| doc.part(p).unwrap().designator.as_ref())
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        let edges: Vec<_> = g
            .regulators
            .iter()
            .map(|e| {
                (
                    doc.part(e.part).unwrap().designator.as_ref(),
                    c.net_display_name(e.input),
                    c.net_display_name(e.output),
                    e.evidence,
                )
            })
            .collect();
        format!("{rails:?}{edges:?}")
    }
    // Each command goes through Doc::apply and Circuit::update, including individual labels.
    fn incremental_series(order: &[usize]) -> (Doc, Circuit) {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let mut circuit = Circuit::build(&doc, &symbols);
        for &i in order {
            let def = if i < 2 {
                source(&symbols)
            } else {
                regulator(&symbols)
            };
            let change = doc
                .apply(placement(
                    def.clone(),
                    i as i32,
                    &format!("{}{i}", if i < 2 { "V" } else { "U" }),
                ))
                .unwrap();
            let [ItemId::Part(id)] = change.added[..] else {
                panic!("one part")
            };
            circuit.update(&doc, &symbols, &change);
            assert_snapshot(&doc, &circuit);
            let labels = if i < 2 {
                vec![(0, "VCC"), (1, "0")]
            } else {
                vec![
                    (named_pin(&def, "vin"), if i == 2 { "VCC" } else { "MID" }),
                    (named_pin(&def, "vout"), if i == 2 { "MID" } else { "OUT" }),
                    (named_pin(&def, "gnd"), "0"),
                ]
            };
            for (pin, text) in labels {
                let change = doc
                    .apply(Command::AddLabel(Label {
                        at: doc.pins(id).unwrap()[pin],
                        text: Arc::from(text),
                    }))
                    .unwrap();
                circuit.update(&doc, &symbols, &change);
                assert_snapshot(&doc, &circuit);
            }
        }
        (doc, circuit)
    }

    fn assert_snapshot(doc: &Doc, circuit: &Circuit) {
        let power = PowerGraph::build(circuit, doc);
        assert_eq!(graph_summary(doc, circuit, &power), summary(doc));
    }

    /// CINV3/CD13 regression: placement followed by vin, vout and ground label updates used
    /// to index sparse live NetRows with arrays sized only by the live count and panic.
    #[test]
    fn cd13_cinv3_regulator_labels_after_each_incremental_update() {
        // Two regulators: the second one's labels push net rows past `net_count()`, the
        // case that panicked when the working arrays were sized by the live net count.
        let (doc, circuit) = incremental_series(&[2, 3]);
        let power = PowerGraph::build(&circuit, &doc);
        assert_eq!(power.regulators.len(), 2);
        let rebuilt = Circuit::build(&doc, &SymbolLibrary::builtin());
        let rebuilt_power = PowerGraph::build(&rebuilt, &doc);
        assert_eq!(
            graph_summary(&doc, &circuit, &power),
            graph_summary(&doc, &rebuilt, &rebuilt_power)
        );
    }

    proptest! {
        /// CINV3/CD13: rebuild identical geometry with arbitrary placement order (ids change).
        #[test]
        fn cd13_cinv3_rebuild_in_another_order(keys in prop::array::uniform4(any::<u64>())) {
            let mut order = [0,1,2,3]; order.sort_by_key(|&i| (keys[i], i));
            prop_assert_eq!(summary(&series(&[0,1,2,3])), summary(&series(&order)));
        }
    }

    proptest! {
        /// CINV3/CD13: random edit order, incremental updates and full rebuilds must agree
        /// on rail order, evidence witnesses, all sources and regulator edges, after every edit.
        #[test]
        fn cd13_cinv3_incremental_edits_match_full_rebuild(keys in prop::array::uniform4(any::<u64>())) {
            let mut order = [0, 1, 2, 3];
            order.sort_by_key(|&i| (keys[i], i));
            let (doc, circuit) = incremental_series(&order);
            let power = PowerGraph::build(&circuit, &doc);
            prop_assert_eq!(graph_summary(&doc, &circuit, &power), summary(&series(&[0, 1, 2, 3])));
        }
    }

    /// CD13: name evidence precedes structure; two grounded capacitors imply a heuristic rail.
    #[test]
    fn cd13_name_then_structure_and_ground_is_never_a_rail() {
        let s = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let mut def = definition(&s, "Capacitor-IEEE-NonPolarized");
        def.sim = EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::Capacitor,
            terminals: vec![0, 1],
        };
        let def = Arc::new(def);
        for i in 0..5 {
            let p = place(&mut doc, def.clone(), i, &format!("C{i}"));
            label(
                &mut doc,
                p,
                0,
                if i < 2 {
                    "VDD"
                } else if i < 4 {
                    "BANK"
                } else {
                    "LONE"
                },
            );
            label(&mut doc, p, 1, "0");
        }
        let (c, g) = graph(&doc);
        assert_eq!(g.rails.len(), 2);
        assert!(matches!(g.rails[0].evidence, RailEvidence::Name(_)));
        assert!(matches!(&g.rails[1].evidence, RailEvidence::DecouplingBank(p) if p.len() == 2));
        assert_eq!(c.net_display_name(g.rails[1].net), "BANK");
        assert!(g.rails.iter().all(|r| !c.net_is_ground_reference(r.net)));
    }
    #[test]
    fn cd13_ordinary_opamp_is_not_a_regulator() {
        let s = SymbolLibrary::builtin();
        let mut def = (*regulator(&s)).clone();
        def.name = Arc::from("Op-amp");
        def.category = Arc::from("Op-Amps");
        assert_eq!(super::regulator_pins(&def), None);
        def.name = Arc::from("Regulator");
        def.pins[1].name = Arc::from("vin");
        def.pins[1].role = PinRole::Input;
        assert_eq!(super::regulator_pins(&def), None);
    }
}
