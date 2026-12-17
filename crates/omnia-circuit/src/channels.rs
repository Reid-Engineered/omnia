//! Repeated-channel grouping (`CD12`, `C4.2`).
//!
//! A channel is one recognised structure instance (`C4.1`). Channels are grouped by a fixed,
//! versioned Weisfeiler-Lehman hash of each instance's part-and-net graph. Part nodes are
//! labelled by part kind, edges by pin role class, and net nodes by the pattern's net rule, the
//! net's actual kind, and — for a hub or rail — its CK1 key (a shared ground or supply rail is
//! one net; two different rails are not the same channel). Values are ignored for `same
//! topology`. A hash is only a candidate grouping: it can collide, so every hash group is
//! confirmed by an exact labelled-graph isomorphism check before its channels are called
//! `same topology` (`CD12`).
//!
//! Within a same-topology group, a value-aware hash proposes the partitions, confirmed the same
//! way with values compared: channels with equal resolved PD6 values are `identical`. Values are
//! compared by their parsed parameter value (`ParamValue::Real.value` and the other
//! `ParamValue` variants), not by display text, so `10000` and `10k` are the same value and only
//! the display text is reported for a real difference. Within each topology group the largest
//! value class is the reference; every channel outside it is reported as an outlier with each
//! differing part and value.
//!
//! Only repeated topology classes (two or more channels) are reported. Output order is
//! deterministic (`CINV3`): groups by their first member's recognition order, members by that
//! order, and differences in slot order. The mixing function is written in this module (fixed
//! FNV-1a bytes with explicit little-endian integers and length-prefixed strings); it uses no
//! dependency, random seed or toolchain `Hash` impl. [`CHANNEL_HASH_VERSION`] is part of every
//! hash step, so a change to the algorithm bumps it.

use std::cmp::Reverse;
use std::sync::OnceLock;

use omnia_doc::{Doc, ParamValue, PartId};

use crate::graph::{Circuit, NetKind, NetRow};
use crate::keys::CircuitKey;
use crate::patterns::{Edge, NetRule, PATTERNS, PartKind, Pattern, PinClass, StructureKind};
use crate::recognise::{MAX_STRUCTURE_NETS, MAX_STRUCTURE_PARTS, Recognition, Structure};

/// Version of the Weisfeiler-Lehman channel hash (`CD12`). It is mixed into every hash step, so
/// two versions of the algorithm do not share hashes.
pub const CHANNEL_HASH_VERSION: u32 = 1;

const PART_NODE_TAG: u8 = 0;
const NET_NODE_TAG: u8 = 1;

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Fixed in-crate mixing (`CD12`): FNV-1a over explicit little-endian bytes with a length
/// prefix for every string. No dependency or toolchain `Hash` implementation participates.
struct StableHasher {
    state: u64,
}

impl StableHasher {
    fn new() -> Self {
        Self {
            state: FNV_OFFSET_BASIS,
        }
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.state ^= u64::from(byte);
            self.state = self.state.wrapping_mul(FNV_PRIME);
        }
    }

    fn write_u8(&mut self, value: u8) {
        self.write_bytes(&[value]);
    }

    fn write_u32(&mut self, value: u32) {
        self.write_bytes(&value.to_le_bytes());
    }

    fn write_u64(&mut self, value: u64) {
        self.write_bytes(&value.to_le_bytes());
    }

    fn write_str(&mut self, value: &str) {
        self.write_u64(u64::try_from(value.len()).unwrap_or(u64::MAX));
        self.write_bytes(value.as_bytes());
    }

    fn finish(&self) -> u64 {
        self.state
    }
}

/// Canonical comparison key for a channel slot's value: the resolved PD6 parameter, never the
/// display text (`CD12`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum ValueKey {
    Real(u64),
    Int(i64),
    Bool(bool),
    Text(String),
    Display(String),
}

impl ValueKey {
    fn write_to(&self, hasher: &mut StableHasher) {
        match self {
            Self::Real(bits) => {
                hasher.write_u8(0);
                hasher.write_u64(*bits);
            }
            Self::Int(value) => {
                hasher.write_u8(1);
                hasher.write_u64(*value as u64);
            }
            Self::Bool(value) => {
                hasher.write_u8(2);
                hasher.write_u8(u8::from(*value));
            }
            Self::Text(value) => {
                hasher.write_u8(3);
                hasher.write_str(value);
            }
            Self::Display(value) => {
                hasher.write_u8(4);
                hasher.write_str(value);
            }
        }
    }
}

/// A net node of one channel instance.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NetNode {
    rule: NetRule,
    kind: NetKind,
    /// The CK1 key of a hub or rail net; `None` for internal and ordinary signal nets.
    hub: Option<CircuitKey>,
}

impl NetNode {
    fn write_to(&self, hasher: &mut StableHasher) {
        hasher.write_u8(net_tag(self.rule));
        hasher.write_u8(net_kind_tag(self.kind));
        match &self.hub {
            None => hasher.write_u8(0),
            Some(key) => {
                hasher.write_u8(1);
                write_circuit_key(hasher, key);
            }
        }
    }
}

fn net_kind_tag(kind: NetKind) -> u8 {
    match kind {
        NetKind::Signal => 0,
        NetKind::Power => 1,
        NetKind::Ground => 2,
    }
}

fn write_circuit_key(hasher: &mut StableHasher, key: &CircuitKey) {
    match key {
        CircuitKey::Label(text) => {
            hasher.write_u8(0);
            hasher.write_str(text);
        }
        CircuitKey::Pin { part, pin } => {
            hasher.write_u8(1);
            hasher.write_u32(part.0);
            hasher.write_u32(*pin);
        }
        CircuitKey::Wire(wire) => {
            hasher.write_u8(2);
            hasher.write_u32(wire.0);
        }
    }
}

/// Resolves a part's primary parameter into its canonical [`ValueKey`] (`PD6`), falling back to
/// the display text only for a part with no primary parameter.
fn resolved_value_key(doc: &Doc, part: PartId, display: &str) -> ValueKey {
    if let Some(def) = doc.part_def_id(part).and_then(|id| doc.part_def(id))
        && let Some(name) = def.primary_param.as_deref()
        && let Some(value) = doc.resolved_param(part, name)
    {
        return match value {
            ParamValue::Real { value, .. } => {
                let number = value.get();
                let canonical = if number == 0.0 { 0.0 } else { number };
                ValueKey::Real(canonical.to_bits())
            }
            ParamValue::Int(value) => ValueKey::Int(*value),
            ParamValue::Bool(value) => ValueKey::Bool(*value),
            ParamValue::Enum(value) | ParamValue::Text(value) => {
                ValueKey::Text(value.as_ref().to_owned())
            }
        };
    }
    ValueKey::Display(display.to_owned())
}

/// Repeated channels of one topology (`CD12`). Only groups of two or more channels are reported.
#[derive(Debug, Clone, PartialEq)]
pub struct Channels {
    groups: Vec<ChannelGroup>,
    skipped: Vec<PartId>,
}

impl Channels {
    /// Groups `recognition`'s structures into repeated channels. Precondition: `circuit` and
    /// `recognition` describe `doc` at the same lineage and revision (checked in debug builds).
    pub fn build(circuit: &Circuit, doc: &Doc, recognition: &Recognition) -> Self {
        debug_assert!(
            doc.lineage() == circuit.lineage()
                && doc.revision() == circuit.revision()
                && circuit.lineage() == recognition.lineage()
                && circuit.revision() == recognition.revision(),
            "Channels::build needs a circuit and recognition that describe the document"
        );
        let mut channels = Vec::new();
        let mut skipped = Vec::new();
        for structure in recognition.structures() {
            match Channel::from_structure(structure, circuit, doc) {
                Some(channel) => channels.push(channel),
                None => skipped.push(structure.anchor()),
            }
        }
        let mut grouped = Self::group(channels);
        grouped.skipped = skipped;
        grouped
    }

    /// The repeated same-topology groups, in recognition order of their first member.
    pub fn groups(&self) -> &[ChannelGroup] {
        &self.groups
    }

    /// Channels skipped because a recognised part had no row in `circuit` (a recognition that is
    /// stale for the circuit in a release build). Listed by anchor part in recognition order.
    pub fn skipped(&self) -> &[PartId] {
        &self.skipped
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
            skipped: Vec::new(),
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
    /// Canonical PD6 value per slot, aligned with `parts` (`CD12`).
    value_keys: Vec<ValueKey>,
    /// The instance net nodes in the pattern's net-variable order.
    net_nodes: Vec<NetNode>,
    topology_hash: u64,
    value_hash: u64,
}

impl Channel {
    fn from_structure(structure: &Structure, circuit: &Circuit, doc: &Doc) -> Option<Self> {
        let pattern = pattern_of(structure.kind());
        let parts = structure.parts().to_vec();
        let nets = structure.nets().to_vec();
        let mut values = Vec::with_capacity(parts.len());
        let mut value_keys = Vec::with_capacity(parts.len());
        for &part in &parts {
            let row = circuit.part_row(part)?;
            let display = circuit.part_value(row).to_owned();
            value_keys.push(resolved_value_key(doc, part, &display));
            values.push(display);
        }
        let net_nodes = pattern
            .nets
            .iter()
            .zip(&nets)
            .map(|(&rule, &net)| NetNode {
                rule,
                kind: circuit.net_kind(net),
                hub: circuit
                    .net_is_hub(net)
                    .then(|| circuit.net_key(net).clone()),
            })
            .collect();
        Some(Self::new(
            structure.kind(),
            parts,
            nets,
            values,
            value_keys,
            net_nodes,
        ))
    }

    fn new(
        kind: StructureKind,
        parts: Vec<PartId>,
        nets: Vec<NetRow>,
        values: Vec<String>,
        value_keys: Vec<ValueKey>,
        net_nodes: Vec<NetNode>,
    ) -> Self {
        let pattern = pattern_of(kind);
        debug_assert_eq!(parts.len(), pattern.slots.len());
        debug_assert_eq!(nets.len(), pattern.nets.len());
        debug_assert_eq!(values.len(), pattern.slots.len());
        debug_assert_eq!(value_keys.len(), pattern.slots.len());
        debug_assert_eq!(net_nodes.len(), pattern.nets.len());
        let anchor = parts[0];
        let topology_hash = graph_hash(pattern, &net_nodes, None);
        let value_hash = graph_hash(pattern, &net_nodes, Some(&value_keys));
        Self {
            kind,
            anchor,
            parts,
            nets,
            values,
            value_keys,
            net_nodes,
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

/// The versioned Weisfeiler-Lehman hash of one channel instance's graph: the pattern's part
/// kinds and role-class edges over the instance's net nodes, with each slot's canonical value in
/// the part label when `values` is given (`CD12`).
fn graph_hash(pattern: &Pattern, net_nodes: &[NetNode], values: Option<&[ValueKey]>) -> u64 {
    let part_count = pattern.slots.len();
    let net_count = pattern.nets.len();
    let node_count = part_count + net_count;
    assert_eq!(net_nodes.len(), net_count);
    if let Some(values) = values {
        assert_eq!(values.len(), part_count);
    }

    let mut labels: Vec<u64> = Vec::with_capacity(node_count);
    for (slot, kind) in pattern.slots.iter().enumerate() {
        let mut hasher = StableHasher::new();
        hasher.write_u32(CHANNEL_HASH_VERSION);
        hasher.write_u8(PART_NODE_TAG);
        hasher.write_u8(part_tag(*kind));
        if let Some(values) = values {
            hasher.write_u8(1);
            values[slot].write_to(&mut hasher);
        } else {
            hasher.write_u8(0);
        }
        labels.push(hasher.finish());
    }
    for net_node in net_nodes {
        let mut hasher = StableHasher::new();
        hasher.write_u32(CHANNEL_HASH_VERSION);
        hasher.write_u8(NET_NODE_TAG);
        net_node.write_to(&mut hasher);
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
            let mut hasher = StableHasher::new();
            hasher.write_u32(CHANNEL_HASH_VERSION);
            hasher.write_u64(labels[node]);
            hasher.write_u32(u32::try_from(neighbours.len()).unwrap_or(u32::MAX));
            for (class, label) in neighbours {
                hasher.write_u8(class);
                hasher.write_u64(label);
            }
            *slot = hasher.finish();
        }
        if next == labels {
            break;
        }
        labels = next;
    }

    labels.sort_unstable();
    let mut hasher = StableHasher::new();
    hasher.write_u32(CHANNEL_HASH_VERSION);
    hasher.write_u32(u32::try_from(part_count).unwrap_or(u32::MAX));
    hasher.write_u32(u32::try_from(net_count).unwrap_or(u32::MAX));
    for label in labels {
        hasher.write_u64(label);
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

static PART_PERMUTATIONS: OnceLock<Vec<Vec<Vec<usize>>>> = OnceLock::new();
static NET_PERMUTATIONS: OnceLock<Vec<Vec<Vec<usize>>>> = OnceLock::new();

fn part_permutations(n: usize) -> &'static [Vec<usize>] {
    let table =
        PART_PERMUTATIONS.get_or_init(|| (0..=MAX_STRUCTURE_PARTS).map(permutations).collect());
    &table[n]
}

fn net_permutations(n: usize) -> &'static [Vec<usize>] {
    let table =
        NET_PERMUTATIONS.get_or_init(|| (0..=MAX_STRUCTURE_NETS).map(permutations).collect());
    &table[n]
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
        || a.value_keys.len() != b.value_keys.len()
        || a.net_nodes.len() != b.net_nodes.len()
    {
        return None;
    }
    let part_maps = part_permutations(pattern_a.slots.len());
    let net_maps = net_permutations(pattern_a.nets.len());
    let mut best: Option<(usize, Vec<usize>)> = None;
    for part_map in part_maps {
        let mut kinds_ok = true;
        let mut differences = 0;
        for slot in 0..pattern_a.slots.len() {
            let mapped = part_map[slot];
            if pattern_a.slots[slot] != pattern_b.slots[mapped] {
                kinds_ok = false;
                break;
            }
            if a.value_keys[slot] != b.value_keys[mapped] {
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
        for net_map in net_maps {
            let mut nets_ok = true;
            for net in 0..pattern_a.nets.len() {
                if a.net_nodes[net] != b.net_nodes[net_map[net]] {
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
        let mut bucket_classes: Vec<Vec<usize>> = Vec::new();
        for &index in &value_order[start..end] {
            let mut placed = false;
            for class in &mut bucket_classes {
                if part_isomorphism(&channels[class[0]], &channels[index], true).is_some() {
                    class.push(index);
                    placed = true;
                    break;
                }
            }
            if !placed {
                bucket_classes.push(vec![index]);
            }
        }
        classes.extend(bucket_classes);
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
                    (channel.value_keys[slot] != reference.value_keys[mapped]).then(|| {
                        ValueDifference {
                            part: channel.parts[slot],
                            value: channel.values[slot].clone(),
                            reference_part: reference.parts[mapped],
                            reference_value: reference.values[mapped].clone(),
                        }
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
        CHANNEL_HASH_VERSION, Channel, Channels, NetNode, NetRow, StructureKind, ValueKey,
        part_isomorphism, pattern_of,
    };
    use crate::graph::{Circuit, NetKind};
    use crate::keys::CircuitKey;
    use crate::patterns::NetRule;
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
    fn channel_array_doc_in_order(order: &[u32]) -> (Doc, Vec<PartId>) {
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
        for &ch in order {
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

    fn channel_array_doc() -> (Doc, Vec<PartId>) {
        let order: Vec<u32> = (1..=8).collect();
        channel_array_doc_in_order(&order)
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

        let channels = Channels::build(&circuit, &doc, &recognition);
        assert!(channels.skipped().is_empty());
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

    fn test_value_key(raw: &str) -> ValueKey {
        let value = parse_value(raw, None).expect("test value parses");
        ValueKey::Real(if value.get() == 0.0 { 0.0 } else { value.get() }.to_bits())
    }

    fn synthetic(kind: StructureKind, id: u32, values: &[&str], rail: Option<&str>) -> Channel {
        let pattern = pattern_of(kind);
        let parts = (0..pattern.slots.len())
            .map(|slot| PartId(id + u32::try_from(slot).expect("slot fits u32")))
            .collect();
        let nets = (0..pattern.nets.len())
            .map(|net| NetRow(id + u32::try_from(net).expect("net fits u32")))
            .collect();
        let displays = values.iter().map(|value| (*value).to_owned()).collect();
        let value_keys = values.iter().map(|value| test_value_key(value)).collect();
        let net_nodes = pattern
            .nets
            .iter()
            .map(|&rule| NetNode {
                rule,
                kind: match rule {
                    NetRule::Ground => NetKind::Ground,
                    NetRule::Power => NetKind::Power,
                    NetRule::Internal | NetRule::NonGround => NetKind::Signal,
                },
                hub: match rule {
                    NetRule::Ground | NetRule::Power => {
                        rail.map(|name| CircuitKey::Label(Arc::from(name)))
                    }
                    NetRule::Internal | NetRule::NonGround => None,
                },
            })
            .collect();
        Channel::new(kind, parts, nets, displays, value_keys, net_nodes)
    }

    /// A topology-hash collision between RC low-pass and RC high-pass channels is caught by the
    /// confirmation step (`CD12`): the forced hash bucket splits into two confirmed groups.
    #[test]
    fn cd12_topology_hash_collision_is_split_by_confirmation() {
        let mut low_1 = synthetic(StructureKind::RcLowPass, 0, &["100n", "10k"], Some("0"));
        let mut low_2 = synthetic(StructureKind::RcLowPass, 10, &["100n", "10k"], Some("0"));
        let mut high_1 = synthetic(StructureKind::RcHighPass, 20, &["100n", "10k"], Some("0"));
        let mut high_2 = synthetic(StructureKind::RcHighPass, 30, &["100n", "10k"], Some("0"));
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
    /// confirmation step (`CD12`): they are not called `identical`, and the odd channel is
    /// reported with its differing value.
    #[test]
    fn cd12_value_hash_collision_is_split_by_confirmation() {
        let mut base = synthetic(StructureKind::RcLowPass, 0, &["100n", "10k"], Some("0"));
        let mut odd = synthetic(StructureKind::RcLowPass, 10, &["100n", "4.7k"], Some("0"));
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
    fn cd12_hash_is_versioned_and_topology_ignores_values() {
        let a = synthetic(StructureKind::RcLowPass, 0, &["100n", "10k"], Some("0"));
        let b = synthetic(StructureKind::RcLowPass, 10, &["100n", "4.7k"], Some("0"));
        let c = synthetic(StructureKind::RcHighPass, 20, &["100n", "4.7k"], Some("0"));
        assert_eq!(CHANNEL_HASH_VERSION, 1);
        assert_eq!(a.topology_hash(), b.topology_hash());
        assert_ne!(a.value_hash(), b.value_hash());
        assert_ne!(a.topology_hash(), c.topology_hash());
    }

    /// `CD12`: an instance's rail identity is part of its topology; two channels fed from
    /// different rails are not the same channel even when their pattern kind matches.
    #[test]
    fn cd12_rail_identity_separates_topology() {
        let mut a1 = synthetic(
            StructureKind::RcLowPass,
            0,
            &["100n", "10k"],
            Some("VCC_3V3"),
        );
        let mut a2 = synthetic(
            StructureKind::RcLowPass,
            10,
            &["100n", "10k"],
            Some("VCC_3V3"),
        );
        let mut b1 = synthetic(
            StructureKind::RcLowPass,
            20,
            &["100n", "10k"],
            Some("VCC_5V"),
        );
        let mut b2 = synthetic(
            StructureKind::RcLowPass,
            30,
            &["100n", "10k"],
            Some("VCC_5V"),
        );
        assert!(part_isomorphism(&a1, &b1, false).is_none());
        for channel in [&mut a1, &mut a2, &mut b1, &mut b2] {
            channel.topology_hash = 0xc0_f11de_u64;
            channel.value_hash = 0xc0_f11de_u64;
        }
        let channels = Channels::group(vec![a1, a2, b1, b2]);
        assert_eq!(channels.groups().len(), 2);
        for group in channels.groups() {
            assert_eq!(group.channels().len(), 2);
        }
    }

    /// `CD12`: equality uses the parsed PD6 value, not its display text, so `10000` and `10k`
    /// are the same value and produce no false outlier.
    #[test]
    fn cd12_values_compare_by_parsed_value() {
        let a = synthetic(StructureKind::RcLowPass, 0, &["100n", "10000"], Some("0"));
        let b = synthetic(StructureKind::RcLowPass, 10, &["100n", "10k"], Some("0"));
        assert_eq!(a.value_hash(), b.value_hash());
        assert!(part_isomorphism(&a, &b, true).is_some());
        let channels = Channels::group(vec![a, b]);
        assert_eq!(channels.groups().len(), 1);
        let group = &channels.groups()[0];
        assert_eq!(group.identical().len(), 1);
        assert_eq!(group.identical()[0].channels().len(), 2);
        assert!(group.outliers().is_empty());
    }

    #[test]
    fn cd12_hash_values_are_pinned() {
        let channel = synthetic(StructureKind::RcLowPass, 0, &["100n", "10k"], Some("0"));
        assert_eq!(channel.topology_hash(), 2_776_456_805_782_663_160);
        assert_eq!(channel.value_hash(), 17_928_925_128_492_301_280);
    }

    fn channel_text(doc: &Doc, channel: &Channel) -> String {
        let parts = channel
            .parts()
            .iter()
            .map(|&part| designator(doc, part))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{}:{parts}={}",
            channel.kind().as_str(),
            channel.values().join(",")
        )
    }

    fn designator(doc: &Doc, part: PartId) -> String {
        doc.part(part).expect("live part").designator.to_string()
    }

    fn channels_summary(doc: &Doc, channels: &Channels) -> Vec<String> {
        channels
            .groups()
            .iter()
            .map(|group| {
                let members = group
                    .channels()
                    .iter()
                    .map(|channel| channel_text(doc, channel))
                    .collect::<Vec<_>>()
                    .join(";");
                let identical = group
                    .identical()
                    .iter()
                    .map(|class| {
                        class
                            .channels()
                            .iter()
                            .map(|channel| channel_text(doc, channel))
                            .collect::<Vec<_>>()
                            .join(";")
                    })
                    .collect::<Vec<_>>()
                    .join("|");
                let outliers = group
                    .outliers()
                    .iter()
                    .map(|outlier| {
                        let differences = outlier
                            .differences()
                            .iter()
                            .map(|difference| {
                                format!(
                                    "{}:{}->{}:{}",
                                    designator(doc, difference.part()),
                                    difference.value(),
                                    designator(doc, difference.reference_part()),
                                    difference.reference_value()
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(",");
                        format!(
                            "{}@{}:{}",
                            channel_text(doc, outlier.channel()),
                            designator(doc, outlier.reference()),
                            differences
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("|");
                format!("[{members}][{identical}][{outliers}]")
            })
            .collect()
    }

    /// `CINV3`: rebuilding the same sheet with its parts inserted in another order produces the
    /// same channel groups, mapped by designator.
    #[test]
    fn cinv3_channels_rebuild_in_reverse_order() {
        let symbols = SymbolLibrary::builtin();
        let normal_order: Vec<u32> = (1..=8).collect();
        let mut reverse_order = normal_order.clone();
        reverse_order.reverse();
        let (doc_a, _) = channel_array_doc_in_order(&normal_order);
        let (doc_b, _) = channel_array_doc_in_order(&reverse_order);
        let circuit_a = Circuit::build(&doc_a, &symbols);
        let recognition_a = Recognition::build(&circuit_a, &doc_a, &symbols);
        let channels_a = Channels::build(&circuit_a, &doc_a, &recognition_a);
        let circuit_b = Circuit::build(&doc_b, &symbols);
        let recognition_b = Recognition::build(&circuit_b, &doc_b, &symbols);
        let channels_b = Channels::build(&circuit_b, &doc_b, &recognition_b);

        assert_eq!(
            channels_summary(&doc_a, &channels_a),
            channels_summary(&doc_b, &channels_b)
        );
        assert_eq!(channels_a.groups().len(), 1);
        assert_eq!(channels_a.groups()[0].channels().len(), 8);
        assert_eq!(channels_a.groups()[0].identical()[0].channels().len(), 7);
        assert_eq!(channels_a.groups()[0].outliers().len(), 1);
    }
}
