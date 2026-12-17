//! Repeated-channel grouping (`CD12`, `C4.2`).
//!
//! A channel is one recognised structure instance (`C4.1`). Channels are grouped by a fixed,
//! versioned Weisfeiler-Lehman hash of each structure's part-and-net graph: part kinds, pin
//! role classes and net rules (internal, power, ground, non-ground) are the labels, values are
//! ignored. A hash is only a candidate grouping: it can collide, so every hash group is
//! confirmed by an exact labelled-graph isomorphism check before its channels are called
//! `same topology` (`CD12`).
//!
//! Within a same-topology group, a value-aware hash proposes the partitions, confirmed the same
//! way with values compared: channels with equal part values are `identical`. Within each
//! topology group the largest value class is the reference; every channel outside it is
//! reported as an outlier with each differing part and value.
//!
//! Only repeated topology classes (two or more channels) are reported. Output order is
//! deterministic (`CINV3`): groups by their first member's recognition order, members by that
//! order, and differences in slot order. The hash uses no random seed and its constant is part
//! of the hash input, so a change to the algorithm bumps [`CHANNEL_HASH_VERSION`].

use std::cmp::Reverse;
use std::hash::{Hash, Hasher};

use omnia_doc::PartId;
use rustc_hash::FxHasher;

use crate::graph::{Circuit, NetRow};
use crate::patterns::{Edge, NetRule, PATTERNS, PartKind, Pattern, PinClass, StructureKind};
use crate::recognise::{Recognition, Structure};

/// Version of the Weisfeiler-Lehman channel hash (`CD12`). It is mixed into every hash step, so
/// two versions of the algorithm do not share hashes.
pub const CHANNEL_HASH_VERSION: u32 = 1;

const PART_NODE_TAG: u8 = 0;
const NET_NODE_TAG: u8 = 1;

/// Repeated channels of one topology (`CD12`). Only groups of two or more channels are reported.
#[derive(Debug, Clone, PartialEq)]
pub struct Channels {
    groups: Vec<ChannelGroup>,
}

impl Channels {
    /// Groups `recognition`'s structures into repeated channels. Precondition: `recognition`
    /// describes `circuit` (same lineage and revision; checked in debug builds).
    pub fn build(circuit: &Circuit, recognition: &Recognition) -> Self {
        debug_assert!(
            circuit.lineage() == recognition.lineage()
                && circuit.revision() == recognition.revision(),
            "Channels::build needs a recognition that describes the circuit"
        );
        let channels = recognition
            .structures()
            .iter()
            .map(|structure| Channel::from_structure(structure, circuit))
            .collect();
        Self::group(channels)
    }

    /// The repeated same-topology groups, in recognition order of their first member.
    pub fn groups(&self) -> &[ChannelGroup] {
        &self.groups
    }

    /// Groups channels whose hashes are already filled in, confirming every hash group by
    /// isomorphism. Tests use this with deliberately colliding hashes.
    fn group(channels: Vec<Channel>) -> Self {
        let mut order: Vec<usize> = (0..channels.len()).collect();
        order.sort_by_key(|&index| (channels[index].topology_hash, index));
        let mut built: Vec<(usize, ChannelGroup)> = Vec::new();
        let mut start = 0;
        while start < order.len() {
            let hash = channels[order[start]].topology_hash;
            let mut end = start + 1;
            while end < order.len() && channels[order[end]].topology_hash == hash {
                end += 1;
            }
            let mut classes: Vec<Vec<usize>> = Vec::new();
            for &index in &order[start..end] {
                let mut placed = false;
                for class in &mut classes {
                    if part_isomorphism(&channels[class[0]], &channels[index], false).is_some() {
                        class.push(index);
                        placed = true;
                        break;
                    }
                }
                if !placed {
                    classes.push(vec![index]);
                }
            }
            for class in classes {
                if class.len() >= 2 {
                    built.push((class[0], build_group(&channels, &class)));
                }
            }
            start = end;
        }
        built.sort_by_key(|(first, _)| *first);
        Self {
            groups: built.into_iter().map(|(_, group)| group).collect(),
        }
    }
}

/// One channel: a recognised structure instance.
#[derive(Debug, Clone, PartialEq)]
pub struct Channel {
    kind: StructureKind,
    anchor: PartId,
    /// Parts in the pattern's slot order.
    parts: Vec<PartId>,
    /// Nets in the pattern's net-variable order.
    nets: Vec<NetRow>,
    /// Effective display value per slot, aligned with `parts`.
    values: Vec<String>,
    topology_hash: u64,
    value_hash: u64,
}

impl Channel {
    fn from_structure(structure: &Structure, circuit: &Circuit) -> Self {
        let parts = structure.parts().to_vec();
        let nets = structure.nets().to_vec();
        let values = parts
            .iter()
            .map(|part| {
                circuit
                    .part_row(*part)
                    .map(|row| circuit.part_value(row).to_owned())
                    .unwrap_or_default()
            })
            .collect();
        Self::new(structure.kind(), parts, nets, values)
    }

    fn new(
        kind: StructureKind,
        parts: Vec<PartId>,
        nets: Vec<NetRow>,
        values: Vec<String>,
    ) -> Self {
        let pattern = pattern_of(kind);
        debug_assert_eq!(parts.len(), pattern.slots.len());
        debug_assert_eq!(nets.len(), pattern.nets.len());
        debug_assert_eq!(values.len(), pattern.slots.len());
        let anchor = parts[0];
        let topology_hash = graph_hash(pattern, None);
        let value_hash = graph_hash(pattern, Some(&values));
        Self {
            kind,
            anchor,
            parts,
            nets,
            values,
            topology_hash,
            value_hash,
        }
    }

    /// The pattern kind that matched this channel.
    pub const fn kind(&self) -> StructureKind {
        self.kind
    }

    /// The channel's anchor part (the pattern's rarest part, slot 0).
    pub const fn anchor(&self) -> PartId {
        self.anchor
    }

    /// Parts in the pattern's slot order.
    pub fn parts(&self) -> &[PartId] {
        &self.parts
    }

    /// Nets in the pattern's net-variable order.
    pub fn nets(&self) -> &[NetRow] {
        &self.nets
    }

    /// Effective display values aligned with [`Channel::parts`] (slot order).
    pub fn values(&self) -> &[String] {
        &self.values
    }

    /// The Weisfeiler-Lehman hash of the channel's topology, values ignored.
    pub const fn topology_hash(&self) -> u64 {
        self.topology_hash
    }

    /// The Weisfeiler-Lehman hash of the channel's topology and values.
    pub const fn value_hash(&self) -> u64 {
        self.value_hash
    }
}

/// One confirmed `same topology` group (`CD12`).
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelGroup {
    topology_hash: u64,
    channels: Vec<Channel>,
    identical: Vec<IdenticalGroup>,
    outliers: Vec<Outlier>,
}

impl ChannelGroup {
    /// The hash that proposed this group; confirmation established it is not a collision.
    pub const fn topology_hash(&self) -> u64 {
        self.topology_hash
    }

    /// Every channel with this topology, in recognition order.
    pub fn channels(&self) -> &[Channel] {
        &self.channels
    }

    /// Confirmed `identical` groups of two or more channels: equal topology and equal values.
    pub fn identical(&self) -> &[IdenticalGroup] {
        &self.identical
    }

    /// Channels outside the largest identical group, each with its differing part values.
    pub fn outliers(&self) -> &[Outlier] {
        &self.outliers
    }
}

/// Channels confirmed `identical` (`CD12`): the same topology with every value equal.
#[derive(Debug, Clone, PartialEq)]
pub struct IdenticalGroup {
    value_hash: u64,
    channels: Vec<Channel>,
}

impl IdenticalGroup {
    /// The value-aware hash that proposed this group; confirmation established it is not a
    /// collision.
    pub const fn value_hash(&self) -> u64 {
        self.value_hash
    }

    /// The identical channels, in recognition order.
    pub fn channels(&self) -> &[Channel] {
        &self.channels
    }
}

/// A channel that differs from its topology group's reference (the largest identical group).
#[derive(Debug, Clone, PartialEq)]
pub struct Outlier {
    channel: Channel,
    reference: PartId,
    differences: Vec<ValueDifference>,
}

impl Outlier {
    /// The differing channel.
    pub fn channel(&self) -> &Channel {
        &self.channel
    }

    /// The anchor of the reference channel its values were compared with.
    pub const fn reference(&self) -> PartId {
        self.reference
    }

    /// One entry per part whose value differs from the reference channel.
    pub fn differences(&self) -> &[ValueDifference] {
        &self.differences
    }
}

/// A part value that differs between an outlier channel and its reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueDifference {
    part: PartId,
    value: String,
    reference_part: PartId,
    reference_value: String,
}

impl ValueDifference {
    /// The outlier channel's part.
    pub const fn part(&self) -> PartId {
        self.part
    }

    /// The outlier channel's effective display value.
    pub fn value(&self) -> &str {
        &self.value
    }

    /// The reference channel's corresponding part.
    pub const fn reference_part(&self) -> PartId {
        self.reference_part
    }

    /// The reference channel's effective display value.
    pub fn reference_value(&self) -> &str {
        &self.reference_value
    }
}

fn pattern_of(kind: StructureKind) -> &'static Pattern {
    PATTERNS
        .iter()
        .find(|pattern| pattern.kind == kind)
        .expect("every recognised structure kind has a pattern")
}

fn part_tag(kind: PartKind) -> u8 {
    match kind {
        PartKind::Resistor => 0,
        PartKind::Capacitor => 1,
        PartKind::Inductor => 2,
        PartKind::OpAmp => 3,
    }
}

fn net_tag(rule: NetRule) -> u8 {
    match rule {
        NetRule::Internal => 0,
        NetRule::Ground => 1,
        NetRule::Power => 2,
        NetRule::NonGround => 3,
    }
}

fn pin_class_tag(class: PinClass) -> u8 {
    match class {
        PinClass::P => 0,
        PinClass::InP => 1,
        PinClass::InN => 2,
        PinClass::Out => 3,
    }
}

/// The versioned Weisfeiler-Lehman hash of a pattern's graph, with each slot's value appended to
/// the part label when `values` is given (`CD12`).
fn graph_hash(pattern: &Pattern, values: Option<&[String]>) -> u64 {
    let part_count = pattern.slots.len();
    let net_count = pattern.nets.len();
    let node_count = part_count + net_count;
    if let Some(values) = values {
        assert_eq!(values.len(), part_count);
    }

    let mut labels: Vec<u64> = Vec::with_capacity(node_count);
    for (slot, kind) in pattern.slots.iter().enumerate() {
        let mut hasher = FxHasher::default();
        CHANNEL_HASH_VERSION.hash(&mut hasher);
        PART_NODE_TAG.hash(&mut hasher);
        part_tag(*kind).hash(&mut hasher);
        if let Some(values) = values {
            values[slot].hash(&mut hasher);
        }
        labels.push(hasher.finish());
    }
    for rule in pattern.nets {
        let mut hasher = FxHasher::default();
        CHANNEL_HASH_VERSION.hash(&mut hasher);
        NET_NODE_TAG.hash(&mut hasher);
        net_tag(*rule).hash(&mut hasher);
        labels.push(hasher.finish());
    }

    for _ in 0..node_count {
        let mut next = vec![0u64; node_count];
        for (node, slot) in next.iter_mut().enumerate() {
            let mut neighbours: Vec<(u8, u64)> = Vec::new();
            for edge in pattern.edges {
                let part_node = usize::from(edge.slot);
                let net_node = part_count + usize::from(edge.net);
                if node == part_node {
                    neighbours.push((pin_class_tag(edge.class), labels[net_node]));
                } else if node == net_node {
                    neighbours.push((pin_class_tag(edge.class), labels[part_node]));
                }
            }
            neighbours.sort_unstable();
            let mut hasher = FxHasher::default();
            CHANNEL_HASH_VERSION.hash(&mut hasher);
            labels[node].hash(&mut hasher);
            u32::try_from(neighbours.len())
                .unwrap_or(u32::MAX)
                .hash(&mut hasher);
            for (class, label) in neighbours {
                class.hash(&mut hasher);
                label.hash(&mut hasher);
            }
            *slot = hasher.finish();
        }
        if next == labels {
            break;
        }
        labels = next;
    }

    labels.sort_unstable();
    let mut hasher = FxHasher::default();
    CHANNEL_HASH_VERSION.hash(&mut hasher);
    u32::try_from(part_count)
        .unwrap_or(u32::MAX)
        .hash(&mut hasher);
    u32::try_from(net_count)
        .unwrap_or(u32::MAX)
        .hash(&mut hasher);
    for label in labels {
        label.hash(&mut hasher);
    }
    hasher.finish()
}

/// Every permutation of `0..n`, lexicographically.
fn permutations(n: usize) -> Vec<Vec<usize>> {
    fn fill(n: usize, used: &mut [bool], current: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        if current.len() == n {
            out.push(current.clone());
            return;
        }
        for index in 0..n {
            if !used[index] {
                used[index] = true;
                current.push(index);
                fill(n, used, current, out);
                current.pop();
                used[index] = false;
            }
        }
    }
    let mut out = Vec::new();
    fill(n, &mut vec![false; n], &mut Vec::new(), &mut out);
    out
}

fn edges_match(a: &Pattern, b: &Pattern, part_map: &[usize], net_map: &[usize]) -> bool {
    let mapped = |edge: &Edge| {
        (
            part_map[usize::from(edge.slot)],
            net_map[usize::from(edge.net)],
            pin_class_tag(edge.class),
        )
    };
    let mut mapped_edges: Vec<(usize, usize, u8)> = a.edges.iter().map(mapped).collect();
    let mut target_edges: Vec<(usize, usize, u8)> = b
        .edges
        .iter()
        .map(|edge| {
            (
                usize::from(edge.slot),
                usize::from(edge.net),
                pin_class_tag(edge.class),
            )
        })
        .collect();
    mapped_edges.sort_unstable();
    target_edges.sort_unstable();
    mapped_edges == target_edges
}

/// An exact labelled-graph isomorphism between two channels (or `None`). With
/// `require_equal_values`, the isomorphism must also pair equal part values. Otherwise the
/// returned part map minimizes the number of differing values, ties in lexicographic order.
fn part_isomorphism(a: &Channel, b: &Channel, require_equal_values: bool) -> Option<Vec<usize>> {
    let pattern_a = pattern_of(a.kind);
    let pattern_b = pattern_of(b.kind);
    if pattern_a.slots.len() != pattern_b.slots.len()
        || pattern_a.nets.len() != pattern_b.nets.len()
        || a.values.len() != b.values.len()
    {
        return None;
    }
    let part_permutations = permutations(pattern_a.slots.len());
    let net_permutations = permutations(pattern_a.nets.len());
    let mut best: Option<(usize, Vec<usize>)> = None;
    for part_map in &part_permutations {
        let mut kinds_ok = true;
        let mut differences = 0;
        for slot in 0..pattern_a.slots.len() {
            let mapped = part_map[slot];
            if pattern_a.slots[slot] != pattern_b.slots[mapped] {
                kinds_ok = false;
                break;
            }
            if a.values[slot] != b.values[mapped] {
                differences += 1;
            }
        }
        if !kinds_ok {
            continue;
        }
        if require_equal_values && differences != 0 {
            continue;
        }
        if !require_equal_values && best.as_ref().is_some_and(|(best, _)| differences >= *best) {
            continue;
        }
        let mut edges_ok = false;
        for net_map in &net_permutations {
            let mut nets_ok = true;
            for net in 0..pattern_a.nets.len() {
                if pattern_a.nets[net] != pattern_b.nets[net_map[net]] {
                    nets_ok = false;
                    break;
                }
            }
            if nets_ok && edges_match(pattern_a, pattern_b, part_map, net_map) {
                edges_ok = true;
                break;
            }
        }
        if !edges_ok {
            continue;
        }
        if require_equal_values {
            return Some(part_map.clone());
        }
        best = Some((differences, part_map.clone()));
    }
    best.map(|(_, map)| map)
}

fn build_group(channels: &[Channel], indices: &[usize]) -> ChannelGroup {
    let mut value_order = indices.to_vec();
    value_order.sort_by_key(|&index| (channels[index].value_hash, index));
    let mut classes: Vec<Vec<usize>> = Vec::new();
    let mut start = 0;
    while start < value_order.len() {
        let hash = channels[value_order[start]].value_hash;
        let mut end = start + 1;
        while end < value_order.len() && channels[value_order[end]].value_hash == hash {
            end += 1;
        }
        for &index in &value_order[start..end] {
            let mut placed = false;
            for class in &mut classes {
                if part_isomorphism(&channels[class[0]], &channels[index], true).is_some() {
                    class.push(index);
                    placed = true;
                    break;
                }
            }
            if !placed {
                classes.push(vec![index]);
            }
        }
        start = end;
    }
    classes.sort_by_key(|class| class[0]);

    let reference_position = classes
        .iter()
        .enumerate()
        .max_by_key(|(_, class)| (class.len(), Reverse(class[0])))
        .map(|(position, _)| position)
        .expect("a topology group has at least one channel");
    let reference = &channels[classes[reference_position][0]];

    let identical = classes
        .iter()
        .filter(|class| class.len() >= 2)
        .map(|class| IdenticalGroup {
            value_hash: channels[class[0]].value_hash,
            channels: class.iter().map(|&index| channels[index].clone()).collect(),
        })
        .collect();

    let mut outliers: Vec<(usize, Outlier)> = Vec::new();
    for (position, class) in classes.iter().enumerate() {
        if position == reference_position {
            continue;
        }
        for &index in class {
            let channel = &channels[index];
            let part_map = part_isomorphism(channel, reference, false)
                .expect("confirmed same topology has an isomorphism");
            let differences = part_map
                .iter()
                .enumerate()
                .filter_map(|(slot, mapped)| {
                    let mapped = *mapped;
                    (channel.values[slot] != reference.values[mapped]).then(|| ValueDifference {
                        part: channel.parts[slot],
                        value: channel.values[slot].clone(),
                        reference_part: reference.parts[mapped],
                        reference_value: reference.values[mapped].clone(),
                    })
                })
                .collect();
            outliers.push((
                index,
                Outlier {
                    channel: channel.clone(),
                    reference: reference.anchor,
                    differences,
                },
            ));
        }
    }
    outliers.sort_by_key(|(index, _)| *index);

    ChannelGroup {
        topology_hash: channels[indices[0]].topology_hash,
        channels: indices
            .iter()
            .map(|&index| channels[index].clone())
            .collect(),
        identical,
        outliers: outliers.into_iter().map(|(_, outlier)| outlier).collect(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use omnia_doc::{
        Command, Doc, EmbeddedParamSpec, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding,
        FiniteF64, ItemId, Label, Orient, ParamKind, ParamValue, Params, Part, PartId, PinRole,
        PlaceDef, PrimitiveKind, Pt, parse_value,
    };
    use omnia_symbols::SymbolLibrary;

    use super::{
        CHANNEL_HASH_VERSION, Channel, Channels, NetRow, StructureKind, part_isomorphism,
        pattern_of,
    };
    use crate::graph::Circuit;
    use crate::recognise::Recognition;

    const STEP: i32 = 2_540_000;

    const fn pt(gx: i32, gy: i32) -> Pt {
        Pt {
            x: gx * STEP,
            y: gy * STEP,
        }
    }

    fn real(raw: &str, unit: &str) -> ParamValue {
        ParamValue::Real {
            raw: Arc::from(raw),
            value: parse_value(raw, Some(unit)).expect("valid real value"),
        }
    }

    fn passive_def(
        symbols: &SymbolLibrary,
        symbol: &str,
        kind: PrimitiveKind,
        param: &str,
        unit: &str,
        default: &str,
    ) -> Arc<EmbeddedPartDef> {
        let sym_id = symbols.by_name(symbol).unwrap();
        let sym = symbols.get(sym_id);
        Arc::new(EmbeddedPartDef {
            source_id: Arc::from(format!("channels-test:{param}")),
            content_hash: Some([0x43; 32]),
            name: Arc::from(param),
            category: Arc::from("Passives"),
            description: Arc::from("C4.2 test passive"),
            designator_prefix: Arc::from(if kind == PrimitiveKind::Resistor {
                "R"
            } else {
                "C"
            }),
            symbol: sym_id,
            local_pins: sym.pins.iter().map(|p| p.at).collect(),
            local_bounds: sym.bounds,
            pins: vec![
                EmbeddedPin {
                    number: Arc::from(sym.pins[0].number),
                    name: Arc::from("a"),
                    role: PinRole::Passive,
                },
                EmbeddedPin {
                    number: Arc::from(sym.pins[1].number),
                    name: Arc::from("b"),
                    role: PinRole::Passive,
                },
            ],
            params: vec![EmbeddedParamSpec {
                name: Arc::from(param),
                label: Arc::from(param),
                kind: ParamKind::Real {
                    unit: Some(Arc::from(unit)),
                    min: Some(FiniteF64::new(1e-15).unwrap()),
                    max: Some(FiniteF64::new(1e12).unwrap()),
                },
                default: real(default, unit),
                optional: false,
            }],
            primary_param: Some(Arc::from(param)),
            sim: EmbeddedSimBinding::Primitive {
                kind,
                terminals: vec![0, 1],
            },
        })
    }

    fn override_value(def: &EmbeddedPartDef, param: &str, unit: &str, raw: &str) -> Params {
        let value = real(raw, unit);
        let mut params = Params::new();
        if def.param(param).is_some_and(|p| p.default != value) {
            params.insert(Arc::from(param), value);
        }
        params
    }

    fn place(
        doc: &mut Doc,
        def: &Arc<EmbeddedPartDef>,
        at: Pt,
        designator: &str,
        value: &str,
        params: Params,
    ) -> PartId {
        let change = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: def.symbol,
                    at,
                    orient: Orient::IDENTITY,
                    designator: Arc::from(designator),
                    value: Arc::from(value),
                },
                local_pins: def.local_pins.clone(),
                local_bounds: def.local_bounds,
                def: PlaceDef::Embed(def.clone()),
                params,
            })
            .expect("place part");
        let [ItemId::Part(id)] = change.added[..] else {
            panic!("expected one part");
        };
        id
    }

    fn label_pin(doc: &mut Doc, part: PartId, pin: u32, text: &str) {
        let pins = doc.pins(part).expect("placed part pins").to_vec();
        doc.apply(Command::AddLabel(Label {
            at: pins[usize::try_from(pin).expect("pin index")],
            text: Arc::from(text),
        }))
        .expect("add label");
    }

    /// `CTC-rec-02`: eight RC channels, channel 5 with `R5 = 4.7k` instead of `10k`.
    fn channel_array_doc() -> (Doc, Vec<PartId>) {
        let symbols = SymbolLibrary::builtin();
        let r_def = passive_def(
            &symbols,
            "Resistor-IEEE-Standard",
            PrimitiveKind::Resistor,
            "resistance",
            "ohm",
            "10k",
        );
        let c_def = passive_def(
            &symbols,
            "Capacitor-IEEE-NonPolarized",
            PrimitiveKind::Capacitor,
            "capacitance",
            "F",
            "100n",
        );
        let mut doc = Doc::new();
        let mut resistors = Vec::new();
        for ch in 1..=8u32 {
            let row = i32::try_from(ch).expect("channel row") * 20;
            let raw = if ch == 5 { "4.7k" } else { "10k" };
            let r = place(
                &mut doc,
                &r_def,
                pt(0, row),
                &format!("R{ch}"),
                raw,
                override_value(&r_def, "resistance", "ohm", raw),
            );
            let c = place(
                &mut doc,
                &c_def,
                pt(20, row),
                &format!("C{ch}"),
                "100n",
                override_value(&c_def, "capacitance", "F", "100n"),
            );
            label_pin(&mut doc, r, 0, "VCC");
            label_pin(&mut doc, r, 1, &format!("TAP{ch}"));
            label_pin(&mut doc, c, 0, &format!("TAP{ch}"));
            label_pin(&mut doc, c, 1, "0");
            resistors.push(r);
        }
        (doc, resistors)
    }

    #[test]
    fn ctc_rec_02_eight_rc_channels_one_with_a_different_resistor() {
        let symbols = SymbolLibrary::builtin();
        let (doc, resistors) = channel_array_doc();
        let circuit = Circuit::build(&doc, &symbols);
        let recognition = Recognition::build(&circuit, &doc, &symbols);
        assert_eq!(
            recognition
                .structures()
                .iter()
                .filter(|structure| structure.kind() == StructureKind::RcLowPass)
                .count(),
            8
        );

        let channels = Channels::build(&circuit, &recognition);
        assert_eq!(channels.groups().len(), 1);
        let group = &channels.groups()[0];
        assert_eq!(group.channels().len(), 8);
        assert_eq!(group.identical().len(), 1);
        assert_eq!(group.identical()[0].channels().len(), 7);
        assert!(
            group.identical()[0]
                .channels()
                .iter()
                .all(|channel| channel.kind() == StructureKind::RcLowPass)
        );

        let outliers = group.outliers();
        assert_eq!(outliers.len(), 1);
        let odd = &outliers[0];
        assert_eq!(odd.channel().kind(), StructureKind::RcLowPass);
        assert!(
            odd.channel().parts().contains(&resistors[4]),
            "the odd channel is channel 5 (R5)"
        );
        assert_eq!(odd.differences().len(), 1);
        let difference = &odd.differences()[0];
        assert_eq!(difference.part(), resistors[4]);
        assert_eq!(difference.value(), "4.7k");
        assert_eq!(difference.reference_value(), "10k");
    }

    fn synthetic(kind: StructureKind, id: u32, values: &[&str]) -> Channel {
        let pattern = pattern_of(kind);
        let parts = (0..pattern.slots.len())
            .map(|slot| PartId(id + u32::try_from(slot).expect("slot fits u32")))
            .collect();
        let nets = (0..pattern.nets.len())
            .map(|net| NetRow(id + u32::try_from(net).expect("net fits u32")))
            .collect();
        let values = values.iter().map(|value| (*value).to_owned()).collect();
        Channel::new(kind, parts, nets, values)
    }

    /// A topology-hash collision between RC low-pass and RC high-pass channels is caught by the
    /// confirmation step: the forced hash bucket splits into two confirmed groups.
    #[test]
    fn topology_hash_collision_is_split_by_confirmation() {
        let mut low_1 = synthetic(StructureKind::RcLowPass, 0, &["100n", "10k"]);
        let mut low_2 = synthetic(StructureKind::RcLowPass, 10, &["100n", "10k"]);
        let mut high_1 = synthetic(StructureKind::RcHighPass, 20, &["100n", "10k"]);
        let mut high_2 = synthetic(StructureKind::RcHighPass, 30, &["100n", "10k"]);
        for channel in [&mut low_1, &mut low_2, &mut high_1, &mut high_2] {
            channel.topology_hash = 0xc0_f11de_u64;
            channel.value_hash = 0xc0_f11de_u64;
        }
        assert!(part_isomorphism(&low_1, &high_1, false).is_none());

        let channels = Channels::group(vec![low_1, low_2, high_1, high_2]);
        assert_eq!(channels.groups().len(), 2);
        let mut kinds: Vec<StructureKind> = channels
            .groups()
            .iter()
            .map(|group| group.channels()[0].kind())
            .collect();
        kinds.sort();
        assert_eq!(
            kinds,
            vec![StructureKind::RcLowPass, StructureKind::RcHighPass]
        );
        for group in channels.groups() {
            assert_eq!(group.channels().len(), 2);
            assert_eq!(group.channels()[0].kind(), group.channels()[1].kind());
        }
    }

    /// A value-hash collision between channels with different resistor values is caught by the
    /// confirmation step: they are not called `identical`, and the odd channel is reported with
    /// its differing value.
    #[test]
    fn value_hash_collision_is_split_by_confirmation() {
        let mut base = synthetic(StructureKind::RcLowPass, 0, &["100n", "10k"]);
        let mut odd = synthetic(StructureKind::RcLowPass, 10, &["100n", "4.7k"]);
        assert!(part_isomorphism(&base, &odd, false).is_some());
        assert!(part_isomorphism(&base, &odd, true).is_none());
        base.topology_hash = 7;
        odd.topology_hash = 7;
        base.value_hash = 0xc0_f11de_u64;
        odd.value_hash = 0xc0_f11de_u64;

        let channels = Channels::group(vec![base, odd]);
        assert_eq!(channels.groups().len(), 1);
        let group = &channels.groups()[0];
        assert_eq!(group.channels().len(), 2);
        assert!(group.identical().is_empty());
        assert_eq!(group.outliers().len(), 1);
        let outlier = &group.outliers()[0];
        assert_eq!(outlier.differences().len(), 1);
        assert_eq!(outlier.differences()[0].value(), "4.7k");
        assert_eq!(outlier.differences()[0].reference_value(), "10k");
    }

    #[test]
    fn hash_is_versioned_and_topology_ignores_values() {
        let a = synthetic(StructureKind::RcLowPass, 0, &["100n", "10k"]);
        let b = synthetic(StructureKind::RcLowPass, 10, &["100n", "4.7k"]);
        let c = synthetic(StructureKind::RcHighPass, 20, &["100n", "4.7k"]);
        assert_eq!(CHANNEL_HASH_VERSION, 1);
        assert_eq!(a.topology_hash(), b.topology_hash());
        assert_ne!(a.value_hash(), b.value_hash());
        assert_ne!(a.topology_hash(), c.topology_hash());
    }
}
