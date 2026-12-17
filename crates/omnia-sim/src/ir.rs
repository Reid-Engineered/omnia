//! Canonical circuit intermediate representation (`CircuitIr`), solver identity types (`NodeId`,
//! `DeviceIdx`), and complete many-to-many [`SourceMap`] (`S1.2`, `SD7`, `SD10`, `CD18`,
//! `CK1`, `SK10`, `SK12`, `SINV2`, `SINV12`, `XD4`).

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Write as _},
    sync::Arc,
};

use omnia_circuit::{Bindings, BoundNet};
use omnia_doc::{
    Doc, DocLineage, EmbeddedSimBinding, FiniteF64, NetId, ParamValue, PartId, PrimitiveKind, Pt,
    SymbolId,
};
use omnia_symbols::{SymbolClass, SymbolLibrary};
use smallvec::SmallVec;

use crate::{
    AcSweep, Analysis, EmitError, LowerOptions, MAX_DEVICES, MAX_NODES, MAX_PROBES,
    MultimeterFunction, OHMMETER_BLEED_OHM, OHMMETER_REF_BLEED_OHM, OHMMETER_TEST_CURRENT_A,
    ProbeSpec, ProbeTarget, SolverOptions, StaleBindings,
    binding::{
        DefDefaultsCache, ExpandedDevice, PartExpansion, SourceSpec, SyntheticSourceRole,
        expand_component_part_cached, fold_ascii_name, required_real,
    },
};

/// Solver node index inside a [`CircuitIr`] (`SK10`, `SD7`, `XD4`).
///
/// [`NodeId::GROUND`] (`0`) is always SPICE reference node `"0"`; non-ground nodes are numbered
/// `1..=N` in deterministic [`CircuitIr::lower`] order (`SINV2`).
///
/// ## Distinct identity type (`CK1`, `XD4`)
///
/// `NodeId` is intentionally distinct from `omnia-circuit`'s [`omnia_circuit::CircuitKey`],
/// `omnia-doc`'s [`omnia_doc::NetId`], and MCP `NetKey`. No `From`, `Into`, or `TryFrom`
/// conversion exists in either direction:
///
/// ```compile_fail,E0277
/// use omnia_circuit::CircuitKey;
/// use omnia_sim::NodeId;
///
/// fn circuit_key_to_node_id(key: CircuitKey) -> NodeId {
///     NodeId::from(key)
/// }
/// ```
///
/// ```compile_fail,E0277
/// use omnia_circuit::CircuitKey;
/// use omnia_sim::NodeId;
///
/// fn node_id_to_circuit_key(node: NodeId) -> CircuitKey {
///     CircuitKey::from(node)
/// }
/// ```
///
/// ```compile_fail,E0277
/// use omnia_circuit::CircuitKey;
/// use omnia_sim::NodeId;
///
/// fn try_circuit_key_to_node_id(key: CircuitKey) -> Result<NodeId, impl std::fmt::Debug> {
///     NodeId::try_from(key)
/// }
/// ```
///
/// ```compile_fail,E0277
/// use omnia_circuit::CircuitKey;
/// use omnia_sim::NodeId;
///
/// fn try_node_id_to_circuit_key(node: NodeId) -> Result<CircuitKey, impl std::fmt::Debug> {
///     CircuitKey::try_from(node)
/// }
/// ```
///
/// ```compile_fail,E0277
/// use omnia_doc::NetId;
/// use omnia_sim::NodeId;
///
/// fn net_id_to_node_id(id: NetId) -> NodeId {
///     NodeId::from(id)
/// }
/// ```
///
/// ```compile_fail,E0277
/// use omnia_doc::NetId;
/// use omnia_sim::NodeId;
///
/// fn node_id_to_net_id(node: NodeId) -> NetId {
///     NetId::from(node)
/// }
/// ```
///
/// ```compile_fail,E0277
/// use omnia_doc::NetId;
/// use omnia_sim::NodeId;
///
/// fn try_net_id_to_node_id(id: NetId) -> Result<NodeId, impl std::fmt::Debug> {
///     NodeId::try_from(id)
/// }
/// ```
///
/// ```compile_fail,E0277
/// use omnia_doc::NetId;
/// use omnia_sim::NodeId;
///
/// fn try_node_id_to_net_id(node: NodeId) -> Result<NetId, impl std::fmt::Debug> {
///     NetId::try_from(node)
/// }
/// ```
///
/// `NodeId` also provides no blanket `From<T>` / `TryFrom<T>` conversions for any external net
/// key type (such as MCP `NetKey` in `omnia-agent`):
///
/// ```compile_fail,E0277
/// use omnia_sim::NodeId;
///
/// struct ForeignNetKey(u32);
///
/// fn foreign_key_to_node_id(key: ForeignNetKey) -> NodeId {
///     NodeId::from(key)
/// }
/// ```
///
/// ```compile_fail,E0277
/// use omnia_sim::NodeId;
///
/// struct ForeignNetKey(u32);
///
/// fn try_foreign_key_to_node_id(key: ForeignNetKey) -> Result<NodeId, impl std::fmt::Debug> {
///     NodeId::try_from(key)
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(u32);

impl NodeId {
    /// SPICE reference ground node `"0"` (`SK10`).
    pub const GROUND: Self = Self(0);

    #[inline]
    pub(crate) const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns `true` iff this is SPICE reference node `0`.
    #[inline]
    pub const fn is_ground(self) -> bool {
        self.0 == 0
    }

    /// Numeric solver node index (`0` for ground, `1..=N` for non-ground).
    #[inline]
    pub const fn raw(self) -> u32 {
        self.0
    }

    /// Zero-based dense array index for indexing `SourceMap` node arrays.
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// Canonical SPICE node token: `"0"` for [`NodeId::GROUND`], `"n<k>"` otherwise.
    pub fn spice_name(self) -> String {
        if self.is_ground() {
            "0".to_owned()
        } else {
            format!("n{}", self.0)
        }
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_ground() {
            f.write_str("0")
        } else {
            write!(f, "n{}", self.0)
        }
    }
}

/// Zero-based index into [`CircuitIr::devices`] (`SD7`, `SINV12`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceIdx(u32);

impl DeviceIdx {
    #[inline]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u32 {
        self.0
    }

    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Typed parameters of a voltage-controlled switch primitive (`PK6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SwitchParams {
    pub ron: FiniteF64,
    pub roff: FiniteF64,
    pub vt: FiniteF64,
    pub vh: FiniteF64,
}

/// Synthesized SPICE `.model <name> SW(...)` definition for [`PrimitiveKind::Switch`] devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchModel {
    pub name: String,
    pub params: SwitchParams,
}

/// Deduplicated embedded SPICE deck (`.model` or `.subckt` closure) included in a [`CircuitIr`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedDeck {
    pub spice: Arc<str>,
}

/// Lowered electrical device variant inside [`CircuitIr`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceKind {
    Resistor {
        pos: NodeId,
        neg: NodeId,
        resistance: FiniteF64,
        tc1: Option<FiniteF64>,
    },
    Capacitor {
        pos: NodeId,
        neg: NodeId,
        capacitance: FiniteF64,
        ic: Option<FiniteF64>,
    },
    Inductor {
        pos: NodeId,
        neg: NodeId,
        inductance: FiniteF64,
        ic: Option<FiniteF64>,
    },
    VSource {
        pos: NodeId,
        neg: NodeId,
        spec: SourceSpec,
    },
    ISource {
        pos: NodeId,
        neg: NodeId,
        spec: SourceSpec,
    },
    Vcvs {
        out_pos: NodeId,
        out_neg: NodeId,
        in_pos: NodeId,
        in_neg: NodeId,
        gain: FiniteF64,
    },
    Vccs {
        out_pos: NodeId,
        out_neg: NodeId,
        in_pos: NodeId,
        in_neg: NodeId,
        gm: FiniteF64,
    },
    Cccs {
        out_pos: NodeId,
        out_neg: NodeId,
        sense_source: String,
        gain: FiniteF64,
    },
    Ccvs {
        out_pos: NodeId,
        out_neg: NodeId,
        sense_source: String,
        rm: FiniteF64,
    },
    Switch {
        sw_pos: NodeId,
        sw_neg: NodeId,
        ctrl_pos: NodeId,
        ctrl_neg: NodeId,
        model_name: String,
    },
    ModelInstance {
        spice_prefix: char,
        nodes: Vec<NodeId>,
        model_name: Arc<str>,
        deck_index: usize,
    },
    SubcktInstance {
        nodes: Vec<NodeId>,
        subckt_name: Arc<str>,
        deck_index: usize,
    },
}

/// Provenance of one lowered [`Device`] inside [`CircuitIr`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceOrigin {
    /// Lowered directly from a schematic component part (`Primitive`, `Model`, or `Subckt`).
    Component,
    /// Ideal DC voltage source synthesized for a named `PowerRail` group (`SD10`).
    Rail,
    /// Zero-volt DC source synthesized to sense the controlling current of a 4-terminal
    /// `CCCS`/`CCVS` or a current-mode `XMM` ammeter.
    CurrentSense,
    /// Zero-volt DC source spliced in series with a component pin for `ProbeTarget::PinCurrent`.
    ProbeCurrentSense,
    /// Positive DC voltage source synthesized from `SupplyDecl::implicit` (`SD3`/`SQ8`).
    ImplicitSupplyPos,
    /// Negative DC voltage source synthesized from `SupplyDecl::implicit` (`SD3`/`SQ8`).
    ImplicitSupplyNeg,
}

/// One lowered device in canonical [`CircuitIr`] order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// Deterministic, SPICE-valid, unique element name (starts with its SPICE prefix letter).
    pub spice_name: String,
    /// Uppercase SPICE element letter (`'R'`, `'C'`, `'L'`, `'V'`, `'I'`, `'E'`, `'G'`, `'F'`,
    /// `'H'`, `'S'`, `'D'`, `'Q'`, `'M'`, `'X'`, ...).
    pub spice_prefix: char,
    /// Whether this device came directly from a component, a rail group, or synthetic expansion.
    pub origin: DeviceOrigin,
    /// Electrical device body and solver node terminals.
    pub kind: DeviceKind,
}

/// Kind of top-level SPICE definition extracted from an embedded deck.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeckSymbolKind {
    /// Top-level `.model <name> ...` card.
    Model,
    /// Top-level `.subckt <name> ... .ends` block.
    Subckt,
}

impl fmt::Display for DeckSymbolKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Model => ".model",
            Self::Subckt => ".subckt",
        })
    }
}

/// Validated, lowered analysis directive stored inside [`CircuitIr`] (`SD2`).
///
/// Constructible only inside `omnia-sim` (by [`CircuitIr::lower`] or
/// [`CircuitIr::resolve_analysis`]), guaranteeing that every numeric field is finite and in-range
/// and every DC source name is a verified SPICE element name:
///
/// ```compile_fail
/// use omnia_sim::{LoweredAnalysis, LoweredAnalysisKind};
///
/// fn forge() -> LoweredAnalysis {
///     LoweredAnalysis {
///         kind: LoweredAnalysisKind::Op,
///     }
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredAnalysis {
    lineage: DocLineage,
    revision: u64,
    kind: LoweredAnalysisKind,
}

impl LoweredAnalysis {
    #[inline]
    pub(crate) const fn new(lineage: DocLineage, revision: u64, kind: LoweredAnalysisKind) -> Self {
        Self {
            lineage,
            revision,
            kind,
        }
    }

    /// Document lineage this analysis was lowered against (`CD18`).
    #[inline]
    pub const fn lineage(&self) -> DocLineage {
        self.lineage
    }

    /// Document revision this analysis was lowered against (`CD18`).
    #[inline]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Read-only view of the validated analysis variant and its parameters.
    #[inline]
    pub const fn kind(&self) -> &LoweredAnalysisKind {
        &self.kind
    }
}

/// Read-only variant payload of a validated [`LoweredAnalysis`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoweredAnalysisKind {
    Op,
    Tran {
        step_s: FiniteF64,
        stop_s: FiniteF64,
        start_s: FiniteF64,
        max_step_s: Option<FiniteF64>,
        uic: bool,
    },
    Ac {
        sweep: AcSweep,
        points: u32,
        f_start_hz: FiniteF64,
        f_stop_hz: FiniteF64,
    },
    Dc {
        source_part: PartId,
        source_device: DeviceIdx,
        source_name: String,
        start: FiniteF64,
        stop: FiniteF64,
        step: FiniteF64,
    },
}

/// Resolved target of one [`ProbeSpec`] in solver coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedProbeTarget {
    NodeVoltage(NodeId),
    DiffVoltage {
        pos: NodeId,
        neg: NodeId,
    },
    BranchCurrent {
        device: DeviceIdx,
        spice_name: String,
        negated: bool,
    },
}

/// One resolved probe channel in [`CircuitIr`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProbe {
    pub name: String,
    pub target: ResolvedProbeTarget,
}

/// Sentinel for absent dense LUT slots.
const LUT_NONE: u32 = u32::MAX;

/// Dense-LUT threshold: use a direct-indexed `Vec<u32>` when `max_id <= 4 * count + 1024`.
const DENSE_LUT_SLACK: usize = 1024;

/// Compact `NetId -> usize` lookup backed by a dense LUT (or sorted vec fallback for sparse ids).
pub(crate) struct NetIdLookup {
    dense: Vec<u32>,
    sparse: Vec<(NetId, u32)>,
}

impl NetIdLookup {
    pub(crate) fn build(bound_nets: &[BoundNet<'_>]) -> Self {
        let count = bound_nets.len();
        let max_id = bound_nets
            .iter()
            .map(|b| b.net.0 as usize)
            .max()
            .unwrap_or(0);
        if count == 0 || max_id <= count.saturating_mul(4).saturating_add(DENSE_LUT_SLACK) {
            let mut dense = vec![LUT_NONE; if count == 0 { 0 } else { max_id + 1 }];
            for (idx, bnet) in bound_nets.iter().enumerate() {
                dense[bnet.net.0 as usize] = idx as u32;
            }
            Self {
                dense,
                sparse: Vec::new(),
            }
        } else {
            let mut sparse: Vec<(NetId, u32)> = bound_nets
                .iter()
                .enumerate()
                .map(|(idx, bnet)| (bnet.net, idx as u32))
                .collect();
            sparse.sort_unstable_by_key(|&(net, _)| net);
            Self {
                dense: Vec::new(),
                sparse,
            }
        }
    }

    #[inline]
    pub(crate) fn get(&self, net: NetId) -> Option<usize> {
        if !self.dense.is_empty() {
            let v = *self.dense.get(net.0 as usize)?;
            (v != LUT_NONE).then_some(v as usize)
        } else {
            self.sparse
                .binary_search_by_key(&net, |&(n, _)| n)
                .ok()
                .map(|i| self.sparse[i].1 as usize)
        }
    }
}

/// Complete many-to-many mapping between solver entities (`NodeId`, `DeviceIdx`) and schematic
/// entities (`NetId`, `PartId`) (`SD7`, `XD4`, `SINV12`).
#[derive(Debug, Clone)]
pub struct SourceMap {
    node_net_offsets: Vec<u32>,
    node_nets: Vec<NetId>,
    net_node_entries: Vec<(NetId, NodeId)>,
    net_node_lut: Vec<u32>,
    part_device_ids: Vec<PartId>,
    part_device_offsets: Vec<u32>,
    part_devices: Vec<DeviceIdx>,
    part_device_lut: Vec<u32>,
    device_part: Vec<PartId>,
    /// Populated only when at least one device has multiple owning parts (e.g. a shared supply
    /// rail); empty otherwise so [`Self::parts_of_device`] slices [`Self::device_part`] directly.
    device_part_offsets: Vec<u32>,
    device_parts: Vec<PartId>,
}

impl PartialEq for SourceMap {
    fn eq(&self, other: &Self) -> bool {
        self.node_net_offsets == other.node_net_offsets
            && self.node_nets == other.node_nets
            && self.net_node_entries == other.net_node_entries
            && self.part_device_ids == other.part_device_ids
            && self.part_device_offsets == other.part_device_offsets
            && self.part_devices == other.part_devices
            && self.device_part == other.device_part
            && self.device_part_offsets == other.device_part_offsets
            && self.device_parts == other.device_parts
    }
}

impl Eq for SourceMap {}

impl SourceMap {
    /// Total solver node count including [`NodeId::GROUND`] (`0`).
    #[inline]
    pub fn node_count(&self) -> usize {
        self.node_net_offsets.len().saturating_sub(1)
    }

    /// Total lowered device count.
    #[inline]
    pub fn device_count(&self) -> usize {
        self.device_part.len()
    }

    /// All schematic [`NetId`]s mapped onto solver `node` (may be empty for [`NodeId::GROUND`] on
    /// an ungrounded/empty sheet, and always non-empty for every non-ground node, `SINV12`).
    #[inline]
    pub fn nets_of_node(&self, node: NodeId) -> &[NetId] {
        let idx = node.index();
        let Some(&start) = self.node_net_offsets.get(idx) else {
            return &[];
        };
        let Some(&end) = self.node_net_offsets.get(idx + 1) else {
            return &[];
        };
        &self.node_nets[start as usize..end as usize]
    }

    /// The solver [`NodeId`] that schematic `net` lowered to.
    #[inline]
    pub fn node_of_net(&self, net: NetId) -> Option<NodeId> {
        if !self.net_node_lut.is_empty() {
            let idx = *self.net_node_lut.get(net.0 as usize)?;
            (idx != LUT_NONE).then(|| self.net_node_entries[idx as usize].1)
        } else {
            self.net_node_entries
                .binary_search_by_key(&net, |&(n, _)| n)
                .ok()
                .map(|i| self.net_node_entries[i].1)
        }
    }

    /// Iterates every `(NetId, NodeId)` mapping in ascending `NetId` order.
    pub fn net_mappings(&self) -> impl ExactSizeIterator<Item = (NetId, NodeId)> + '_ {
        self.net_node_entries.iter().copied()
    }

    /// All lowered [`DeviceIdx`]s owned by schematic `part` (empty for unmodelled, ground, or
    /// mechanical parts; multiple for potentiometers, CCCS/CCVS, or implicit-supply op-amps;
    /// shared for multi-part supply rails).
    #[inline]
    pub fn devices_of_part(&self, part: PartId) -> &[DeviceIdx] {
        let entry_idx = if !self.part_device_lut.is_empty() {
            let Some(&idx) = self.part_device_lut.get(part.0 as usize) else {
                return &[];
            };
            if idx == LUT_NONE {
                return &[];
            }
            idx as usize
        } else {
            match self.part_device_ids.binary_search(&part) {
                Ok(i) => i,
                Err(_) => return &[],
            }
        };
        let start = self.part_device_offsets[entry_idx] as usize;
        let end = self.part_device_offsets[entry_idx + 1] as usize;
        &self.part_devices[start..end]
    }

    /// Iterates every mapped `(PartId, &[DeviceIdx])` in ascending `PartId` order.
    pub fn part_mappings(&self) -> impl ExactSizeIterator<Item = (PartId, &[DeviceIdx])> + '_ {
        self.part_device_ids.iter().enumerate().map(|(i, &part)| {
            let start = self.part_device_offsets[i] as usize;
            let end = self.part_device_offsets[i + 1] as usize;
            (part, &self.part_devices[start..end])
        })
    }

    /// Canonical schematic [`PartId`] that owns `device` (`SINV12`).
    #[inline]
    pub fn part_of_device(&self, device: DeviceIdx) -> Option<PartId> {
        self.device_part.get(device.index()).copied()
    }

    /// All schematic [`PartId`]s associated with `device` (length 1 for ordinary parts; may have
    /// multiple rail parts for a shared synthesized rail voltage source).
    #[inline]
    pub fn parts_of_device(&self, device: DeviceIdx) -> &[PartId] {
        let idx = device.index();
        if self.device_part_offsets.is_empty() {
            self.device_part.get(idx).map_or(&[], std::slice::from_ref)
        } else {
            let Some(&start) = self.device_part_offsets.get(idx) else {
                return &[];
            };
            let Some(&end) = self.device_part_offsets.get(idx + 1) else {
                return &[];
            };
            &self.device_parts[start as usize..end as usize]
        }
    }
}

/// Errors returned by [`CircuitIr::lower`] (`SD3`, `SD7`, `SD10`, `CD18`, `SK12`).
#[derive(Debug, Clone, PartialEq)]
pub enum LowerError {
    /// `bindings` did not match `doc`'s `(lineage, revision)` pair (`CD18`, `SD7`).
    StaleBindings(StaleBindings),
    /// A part references a [`SymbolId`] not in the built-in symbol library.
    UnknownSymbol { part: PartId, symbol: SymbolId },
    /// A part's embedded definition could not be found or failed structural checks.
    InvalidDefinition { part: PartId, reason: String },
    /// A pin of a modelled part was missing from `bindings`.
    MissingPinBinding { part: PartId, pin: u32 },
    /// A connected `Component`-class (or `PowerRail`-class) part has binding `None` (`ERC009`).
    UnmodelledPart { part: PartId },
    /// A required typed parameter is missing from the part's embedded definition.
    MissingParameter { part: PartId, param: String },
    /// A typed parameter has the wrong kind or violates electrical validity bounds.
    InvalidParameter {
        part: PartId,
        param: String,
        reason: String,
    },
    /// A `PULSE` source declares a non-positive explicit period (`period <= 0`, S1.2 defensive
    /// diagnostic for previously embedded source definitions).
    InvalidPulsePeriod { part: PartId, period: f64 },
    /// A `PowerRail` part has an empty or whitespace-only rail display name (`SD10`).
    InvalidRailName { part: PartId },
    /// Two or more `rail` parts with the same ASCII-case-folded rail name resolve to different
    /// `dc` voltages (`SD10`, `ERC010`).
    ConflictingRailVoltage {
        rail_name: String,
        parts: Vec<PartId>,
        voltages: Vec<FiniteF64>,
    },
    /// A supply rail is wired directly onto reference ground (`NodeId::GROUND`), which would
    /// short its synthesized voltage source to node `0` (`SD10`, `ERC004`).
    RailShortedToGround {
        rail_name: String,
        parts: Vec<PartId>,
    },
    /// Two or more distinct supply rail names are wired onto the same solver node, which would
    /// place ideal voltage sources in parallel (`SD10`, `ERC004`).
    ShortedRails {
        rail_names: Vec<String>,
        parts: Vec<PartId>,
    },
    /// Two distinct embedded SPICE decks (or an embedded deck and a synthesized switch model)
    /// define the same top-level `.model` or `.subckt` symbol (ASCII case-insensitively).
    ConflictingSpiceDefinition {
        kind: DeckSymbolKind,
        name: String,
        parts: Vec<PartId>,
    },
    /// An embedded SPICE deck contains a disallowed top-level card (anything other than `.model`
    /// or `.subckt ... .ends`) or a global-effect directive at any depth (`.end`, `.options`,
    /// `.temp`, analysis/output/control cards, `.ic`, `.nodeset`, `.global`).
    DisallowedDeckCard { card: String, parts: Vec<PartId> },
    /// Exactly one of a part's two `SupplyDecl` pins is connected (`SD3`, `ERC008` Error).
    PartialSupply {
        part: PartId,
        pos_connected: bool,
        neg_connected: bool,
    },
    /// Neither of a part's `SupplyDecl` pins is connected and no `implicit` fallback exists
    /// (`SD3`, `ERC008` Error).
    MissingSupply { part: PartId },
    /// The requested [`Analysis`] has invalid parameters or targets a non-source part.
    InvalidAnalysis { reason: String },
    /// A [`ProbeSpec`] is malformed, duplicate, or names a net/branch not present in the circuit.
    InvalidProbe { probe: String, reason: String },
    /// A `SK12` circuit limit (`MAX_NODES`, `MAX_DEVICES`, or `MAX_PROBES`) was exceeded.
    LimitExceeded {
        kind: &'static str,
        count: usize,
        max: usize,
    },
}

impl fmt::Display for LowerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleBindings(stale) => stale.fmt(f),
            Self::UnknownSymbol { part, symbol } => {
                write!(f, "part:{} uses unknown symbol {}", part.0, symbol.raw())
            }
            Self::InvalidDefinition { part, reason } => {
                write!(
                    f,
                    "part:{} has invalid embedded definition: {reason}",
                    part.0
                )
            }
            Self::MissingPinBinding { part, pin } => {
                write!(
                    f,
                    "part:{} pin {pin} is missing from circuit bindings",
                    part.0
                )
            }
            Self::UnmodelledPart { part } => {
                write!(
                    f,
                    "part:{} has no simulation model (replace with a library part)",
                    part.0
                )
            }
            Self::MissingParameter { part, param } => {
                write!(f, "part:{} is missing required parameter `{param}`", part.0)
            }
            Self::InvalidParameter {
                part,
                param,
                reason,
            } => write!(
                f,
                "part:{} parameter `{param}` is invalid: {reason}",
                part.0
            ),
            Self::InvalidPulsePeriod { part, period } => write!(
                f,
                "part:{} PULSE source has non-positive period ({period}); period must be > 0",
                part.0
            ),
            Self::InvalidRailName { part } => {
                write!(f, "rail part:{} has an empty rail name", part.0)
            }
            Self::ConflictingRailVoltage {
                rail_name,
                parts,
                voltages,
            } => write!(
                f,
                "conflicting voltages on rail `{rail_name}` across {} parts ({voltages:?})",
                parts.len()
            ),
            Self::RailShortedToGround { rail_name, parts } => write!(
                f,
                "supply rail `{rail_name}` ({} part(s)) is shorted to reference ground node 0",
                parts.len()
            ),
            Self::ShortedRails { rail_names, parts } => write!(
                f,
                "distinct supply rails ({}) are shorted together onto one solver node across {} part(s)",
                rail_names.join(", "),
                parts.len()
            ),
            Self::ConflictingSpiceDefinition { kind, name, parts } => write!(
                f,
                "conflicting top-level SPICE {kind} definition `{name}` across {} part(s)",
                parts.len()
            ),
            Self::DisallowedDeckCard { card, parts } => write!(
                f,
                "embedded SPICE deck contains disallowed card or directive `{card}` across {} part(s)",
                parts.len()
            ),
            Self::PartialSupply {
                part,
                pos_connected,
                neg_connected,
            } => write!(
                f,
                "part:{} has only one supply pin connected (pos={pos_connected}, neg={neg_connected})",
                part.0
            ),
            Self::MissingSupply { part } => write!(
                f,
                "part:{} has unconnected supply pins and no implicit fallback supply",
                part.0
            ),
            Self::InvalidAnalysis { reason } => write!(f, "invalid analysis: {reason}"),
            Self::InvalidProbe { probe, reason } => {
                write!(f, "invalid probe `{probe}`: {reason}")
            }
            Self::LimitExceeded { kind, count, max } => {
                write!(f, "{kind} count {count} exceeds SK12 limit of {max}")
            }
        }
    }
}

impl std::error::Error for LowerError {}

/// Canonical, insertion-order-independent lowered circuit ready for SPICE emission and solver
/// execution (`SD7`, `SINV2`, `SINV12`).
#[derive(Debug, Clone, PartialEq)]
pub struct CircuitIr {
    lineage: DocLineage,
    revision: u64,
    node_count: usize,
    devices: Vec<Device>,
    decks: Vec<EmbeddedDeck>,
    switch_models: Vec<SwitchModel>,
    analysis: LoweredAnalysis,
    probes: Vec<ResolvedProbe>,
    pin_sense_devices: Vec<((PartId, u32), DeviceIdx)>,
    implicit_supply_parts: Vec<PartId>,
}

impl CircuitIr {
    /// Lowers `doc` and its state-matched `bindings` into a deterministic [`CircuitIr`] and
    /// complete many-to-many [`SourceMap`] (`SD7`, `CD18`, `SINV2`, `SINV12`), with every
    /// multimeter defaulting to [`MultimeterFunction::Voltage`].
    pub fn lower(
        doc: &Doc,
        bindings: &Bindings<'_>,
        analysis: &Analysis,
        probes: &[ProbeSpec],
    ) -> Result<(Self, SourceMap), LowerError> {
        Self::lower_with_options(doc, bindings, analysis, probes, &LowerOptions::default())
    }

    /// Lowers `doc` and its state-matched `bindings` using per-run [`LowerOptions`] (`SD7`,
    /// `SD10`, `CD18`, `SINV2`, `SINV12`).
    pub fn lower_with_options(
        doc: &Doc,
        bindings: &Bindings<'_>,
        analysis: &Analysis,
        probes: &[ProbeSpec],
        options: &LowerOptions,
    ) -> Result<(Self, SourceMap), LowerError> {
        // CD18 / SD7: refuse any lineage or revision mismatch before reading nets.
        if bindings.lineage() != doc.lineage() || bindings.revision() != doc.revision() {
            return Err(LowerError::StaleBindings(StaleBindings {
                bindings_lineage: bindings.lineage(),
                bindings_revision: bindings.revision(),
                doc_lineage: doc.lineage(),
                doc_revision: doc.revision(),
            }));
        }

        if probes.len() > MAX_PROBES {
            return Err(LowerError::LimitExceeded {
                kind: "probes",
                count: probes.len(),
                max: MAX_PROBES,
            });
        }

        let symbols = SymbolLibrary::builtin();

        let net_count = bindings.net_count();
        // Materialized lazily only if supply rails are present (requiring UnionFind over net indices).
        let mut bound_nets_buf: Option<Vec<BoundNet<'_>>> = None;
        let mut net_id_to_idx: Option<NetIdLookup> = None;

        // Partition live parts into rails vs components, validating symbol classes and bindings.
        let mut live_part_count = 0usize;
        let mut part_info_dense: Vec<Option<(&omnia_doc::Part, &omnia_doc::EmbeddedPartDef)>> =
            Vec::new();
        let mut rail_groups: BTreeMap<String, RailGroup> = BTreeMap::new();
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum PartLoweringMode {
            Component,
            Instrument(MultimeterFunction),
        }

        let mut component_parts: Vec<(
            PartId,
            &omnia_doc::Part,
            omnia_doc::PartDefId,
            &omnia_doc::EmbeddedPartDef,
            PartLoweringMode,
        )> = Vec::new();
        let mut wire_buf: Vec<omnia_doc::WireId> = Vec::new();

        for (part_id, part) in doc.parts() {
            live_part_count += 1;
            let sym = symbols
                .try_get(part.symbol)
                .ok_or(LowerError::UnknownSymbol {
                    part: part_id,
                    symbol: part.symbol,
                })?;
            let def_id = doc
                .part_def_id(part_id)
                .ok_or_else(|| LowerError::InvalidDefinition {
                    part: part_id,
                    reason: "live part is missing an embedded part definition".into(),
                })?;
            let def = doc
                .part_def(def_id)
                .ok_or_else(|| LowerError::InvalidDefinition {
                    part: part_id,
                    reason: "part definition id not found in document table".into(),
                })?;

            let pid = part_id.0 as usize;
            let dense_part_cap = live_part_count
                .saturating_mul(4)
                .saturating_add(DENSE_LUT_SLACK);
            if pid <= dense_part_cap {
                if pid >= part_info_dense.len() {
                    part_info_dense.resize(pid + 1, None);
                }
                part_info_dense[pid] = Some((part, def));
            }

            // SD10 instruments contribute input loads, zero-volt ammeters, or ohmmeter test
            // excitations independently of the SPICE binding.
            if sym.class == SymbolClass::Instrument {
                let mm_fn = if sym.name == "Instrument-Omnia-XMM" && def.pins.len() == 2 {
                    options.multimeter_function(part_id)
                } else {
                    MultimeterFunction::Voltage
                };
                component_parts.push((
                    part_id,
                    part,
                    def_id,
                    def,
                    PartLoweringMode::Instrument(mm_fn),
                ));
                continue;
            }
            if sym.class == SymbolClass::Probe {
                continue;
            }

            match &def.sim {
                EmbeddedSimBinding::None => {
                    if sym.class == SymbolClass::Ground {
                        continue;
                    }
                    if sym.class == SymbolClass::PowerRail {
                        return Err(LowerError::UnmodelledPart { part: part_id });
                    }
                    // Component with binding None: skip 0-pin mechanical/annotation parts or
                    // wholly disconnected unmodelled parts; refuse connected ones (ERC009).
                    if part_has_connected_pin(doc, bindings, part_id, &mut wire_buf) {
                        return Err(LowerError::UnmodelledPart { part: part_id });
                    }
                }
                EmbeddedSimBinding::Primitive {
                    kind: PrimitiveKind::Ground,
                    ..
                } => {
                    // Reference ground node evidence comes strictly from `bindings` (SK10/XD4).
                }
                EmbeddedSimBinding::Primitive {
                    kind: PrimitiveKind::Rail,
                    terminals,
                } => {
                    if terminals.len() != 1 {
                        return Err(LowerError::InvalidDefinition {
                            part: part_id,
                            reason: format!(
                                "rail primitive requires 1 terminal, got {}",
                                terminals.len()
                            ),
                        });
                    }
                    let dc = required_real(doc, part_id, "dc")?;
                    if part.value.trim().is_empty() {
                        return Err(LowerError::InvalidRailName { part: part_id });
                    }
                    let folded = fold_ascii_name(&part.value);
                    let pin_idx = u32::from(terminals[0]);
                    let bnet = bindings.net_of_pin(part_id, pin_idx).ok_or(
                        LowerError::MissingPinBinding {
                            part: part_id,
                            pin: pin_idx,
                        },
                    )?;
                    let bound_nets =
                        bound_nets_buf.get_or_insert_with(|| bindings.nets().collect());
                    let lut = net_id_to_idx.get_or_insert_with(|| NetIdLookup::build(bound_nets));
                    let net_idx = lut.get(bnet.net).ok_or(LowerError::MissingPinBinding {
                        part: part_id,
                        pin: pin_idx,
                    })?;
                    rail_groups
                        .entry(folded.clone())
                        .or_insert_with(|| RailGroup {
                            folded_name: folded,
                            members: Vec::new(),
                        })
                        .members
                        .push(RailMember {
                            part_id,
                            net_id: bnet.net,
                            net_idx,
                            dc,
                            display_name: Arc::clone(&part.value),
                            sort_key: part_content_sort_key(part_id, part),
                        });
                }
                EmbeddedSimBinding::Primitive { .. }
                | EmbeddedSimBinding::Model { .. }
                | EmbeddedSimBinding::Subckt { .. } => {
                    component_parts.push((part_id, part, def_id, def, PartLoweringMode::Component));
                }
            }
        }

        // Validate every rail group (ERC010), union nets sharing a folded rail name (SD10), and
        // group non-ground equivalence classes. Fast path when no rails exist avoids collecting
        // `Vec<BoundNet>`, UnionFind, intermediate grouping allocations, and upfront 176-byte
        // `NodeSortKey` materialization: almost every net orders strictly from its
        // `(tag, primary_str, pin_number)` `u64` prefix, computing the full `NodeSortKey` only on
        // prefix ties.
        let mut validated_rails: Vec<ValidatedRailGroup> = Vec::with_capacity(rail_groups.len());
        let mut ground_nets: SmallVec<[NetId; 1]> = SmallVec::new();
        let mut total_nodes: usize;
        let mut total_ground_pins: usize = 0;
        let mut node_net_offsets: Vec<u32>;
        let mut node_nets: Vec<NetId>;
        let mut net_idx_to_node: Vec<NodeId> = Vec::new();

        let (net_node_entries, net_node_lut) = if rail_groups.is_empty() {
            let mut any_node_nul = false;
            let mut max_net_id: usize = 0;
            let mut node_order: Vec<(u64, u32)> = Vec::with_capacity(net_count);
            for bnet in bindings.nets() {
                let raw = bnet.net.0 as usize;
                if raw > max_net_id {
                    max_net_id = raw;
                }
                if bnet.is_ground_reference() {
                    total_ground_pins += bnet.pins.len();
                    ground_nets.push(bnet.net);
                } else {
                    let (prefix, has_nul) =
                        compute_single_net_prefix(doc, &part_info_dense, &bnet, &mut wire_buf);
                    if has_nul {
                        any_node_nul = true;
                    }
                    node_order.push((prefix, bnet.net.0));
                }
            }

            total_nodes = 1 + node_order.len();
            if total_nodes > MAX_NODES {
                return Err(LowerError::LimitExceeded {
                    kind: "nodes",
                    count: total_nodes,
                    max: MAX_NODES,
                });
            }

            if any_node_nul {
                let mut full_keys: Vec<NodeSortKey<'_>> = Vec::with_capacity(node_order.len());
                for &(_, net_raw) in &node_order {
                    let bnet = bindings
                        .net_by_doc_id(NetId(net_raw))
                        .expect("live net exists in bindings");
                    full_keys.push(compute_single_node_sort_key(doc, &bnet, &mut wire_buf));
                }
                let mut perm: Vec<usize> = (0..node_order.len()).collect();
                perm.sort_unstable_by(|&a, &b| full_keys[a].cmp(&full_keys[b]));
                node_order = perm.into_iter().map(|i| node_order[i]).collect();
            } else {
                node_order.sort_unstable_by_key(|&(k, _)| k);
                let mut tie_start = 0usize;
                let mut wa: Vec<omnia_doc::WireId> = Vec::new();
                let mut wb: Vec<omnia_doc::WireId> = Vec::new();
                while tie_start < node_order.len() {
                    let k = node_order[tie_start].0;
                    let mut tie_end = tie_start + 1;
                    while tie_end < node_order.len() && node_order[tie_end].0 == k {
                        tie_end += 1;
                    }
                    if tie_end - tie_start > 1 {
                        node_order[tie_start..tie_end].sort_unstable_by(|a, b| {
                            let ba = bindings
                                .net_by_doc_id(NetId(a.1))
                                .expect("live net exists in bindings");
                            let bb = bindings
                                .net_by_doc_id(NetId(b.1))
                                .expect("live net exists in bindings");
                            let ka = compute_single_node_sort_key(doc, &ba, &mut wa);
                            let kb = compute_single_node_sort_key(doc, &bb, &mut wb);
                            ka.cmp(&kb)
                        });
                    }
                    tie_start = tie_end;
                }
            }

            let dense_nets = net_count > 0
                && max_net_id <= net_count.saturating_mul(4).saturating_add(DENSE_LUT_SLACK);
            node_net_offsets = Vec::with_capacity(total_nodes + 1);
            node_nets = Vec::with_capacity(net_count);
            node_net_offsets.push(0);
            node_nets.extend_from_slice(&ground_nets);
            node_net_offsets.push(node_nets.len() as u32);

            if dense_nets {
                let mut dense_nodes: Vec<u32> = vec![LUT_NONE; max_net_id + 1];
                for &net_id in &ground_nets {
                    dense_nodes[net_id.0 as usize] = NodeId::GROUND.raw();
                }
                for (offset, &(_, net_raw)) in node_order.iter().enumerate() {
                    let node_id = NodeId::new((offset + 1) as u32);
                    dense_nodes[net_raw as usize] = node_id.raw();
                    node_nets.push(NetId(net_raw));
                    node_net_offsets.push(node_nets.len() as u32);
                }
                let mut entries: Vec<(NetId, NodeId)> = Vec::with_capacity(net_count);
                for (raw_id, slot) in dense_nodes.iter_mut().enumerate() {
                    let raw_node = *slot;
                    if raw_node != LUT_NONE {
                        *slot = entries.len() as u32;
                        entries.push((NetId(raw_id as u32), NodeId::new(raw_node)));
                    }
                }
                (entries, dense_nodes)
            } else {
                let mut entries: Vec<(NetId, NodeId)> = Vec::with_capacity(net_count);
                for &net_id in &ground_nets {
                    entries.push((net_id, NodeId::GROUND));
                }
                for (offset, &(_, net_raw)) in node_order.iter().enumerate() {
                    let node_id = NodeId::new((offset + 1) as u32);
                    let net_id = NetId(net_raw);
                    entries.push((net_id, node_id));
                    node_nets.push(net_id);
                    node_net_offsets.push(node_nets.len() as u32);
                }
                entries.sort_unstable_by_key(|&(net_id, _)| net_id);
                (entries, Vec::new())
            }
        } else {
            let bound_nets = bound_nets_buf
                .as_deref()
                .expect("rail loop populated bound_nets");
            let max_net_id = bound_nets
                .iter()
                .map(|bnet| bnet.net.0 as usize)
                .max()
                .unwrap_or(0);
            let dense_nets = net_count > 0
                && max_net_id <= net_count.saturating_mul(4).saturating_add(DENSE_LUT_SLACK);

            net_idx_to_node.resize(net_count, NodeId::GROUND);
            let mut uf = NetUnionFind::new(net_count);
            let mut first_ground_idx: Option<usize> = None;
            for (idx, bnet) in bound_nets.iter().enumerate() {
                if bnet.is_ground_reference() {
                    total_ground_pins += bnet.pins.len();
                    uf.mark_ground(idx);
                    if let Some(g0) = first_ground_idx {
                        uf.union(g0, idx);
                    } else {
                        first_ground_idx = Some(idx);
                    }
                }
            }

            for (_, mut group) in rail_groups {
                group.members.sort_by(|a, b| a.sort_key.cmp(&b.sort_key));
                let first_dc = group.members[0].dc;
                if group.members.iter().any(|m| m.dc != first_dc) {
                    let parts = group.members.iter().map(|m| m.part_id).collect();
                    let voltages = group.members.iter().map(|m| m.dc).collect();
                    return Err(LowerError::ConflictingRailVoltage {
                        rail_name: group.members[0].display_name.to_string(),
                        parts,
                        voltages,
                    });
                }
                let first_net = group.members[0].net_idx;
                for member in &group.members[1..] {
                    uf.union(first_net, member.net_idx);
                }
                validated_rails.push(ValidatedRailGroup {
                    folded_name: group.folded_name,
                    dc: first_dc,
                    members: group.members,
                });
            }

            // Refuse rails shorted to reference ground or distinct rail names shorted onto one
            // solver node (SD10 / ERC004), rather than emitting shorted or parallel voltage sources.
            let mut rails_by_root: BTreeMap<usize, Vec<&ValidatedRailGroup>> = BTreeMap::new();
            for rail in &validated_rails {
                let root = uf.find(rail.members[0].net_idx);
                if uf.is_ground(root) {
                    return Err(LowerError::RailShortedToGround {
                        rail_name: rail.members[0].display_name.to_string(),
                        parts: rail.members.iter().map(|m| m.part_id).collect(),
                    });
                }
                rails_by_root.entry(root).or_default().push(rail);
            }

            let mut shorted_conflicts: Vec<Vec<&ValidatedRailGroup>> = rails_by_root
                .values()
                .filter(|groups| groups.len() > 1)
                .cloned()
                .collect();
            if !shorted_conflicts.is_empty() {
                shorted_conflicts.sort_by(|a, b| a[0].folded_name.cmp(&b[0].folded_name));
                let groups = &shorted_conflicts[0];
                return Err(LowerError::ShortedRails {
                    rail_names: groups
                        .iter()
                        .map(|g| g.members[0].display_name.to_string())
                        .collect(),
                    parts: groups
                        .iter()
                        .flat_map(|g| g.members.iter().map(|m| m.part_id))
                        .collect(),
                });
            }

            // Group nets by equivalence-class root in flat vectors indexed by root.
            let mut root_slot: Vec<u32> = vec![LUT_NONE; net_count];
            let mut group_roots: Vec<usize> = Vec::with_capacity(net_count);
            let mut multi_net_groups: Vec<SmallVec<[usize; 1]>> = Vec::with_capacity(net_count);
            for (idx, bnet) in bound_nets.iter().enumerate() {
                let root = uf.find(idx);
                if uf.is_ground(root) {
                    ground_nets.push(bnet.net);
                } else {
                    let slot = root_slot[root];
                    if slot == LUT_NONE {
                        root_slot[root] = multi_net_groups.len() as u32;
                        group_roots.push(root);
                        let mut members: SmallVec<[usize; 1]> = SmallVec::new();
                        members.push(idx);
                        multi_net_groups.push(members);
                    } else {
                        multi_net_groups[slot as usize].push(idx);
                    }
                }
            }

            let mut node_keys: Vec<NodeSortKey<'_>> = Vec::with_capacity(multi_net_groups.len());
            for (root, net_indices) in group_roots.into_iter().zip(multi_net_groups.iter()) {
                let rail_name = rails_by_root
                    .get(&root)
                    .map(|groups| groups[0].folded_name.as_str());
                node_keys.push(compute_node_sort_key(
                    doc,
                    bound_nets,
                    net_indices,
                    rail_name,
                    &mut wire_buf,
                ));
            }

            total_nodes = 1 + node_keys.len();
            if total_nodes > MAX_NODES {
                return Err(LowerError::LimitExceeded {
                    kind: "nodes",
                    count: total_nodes,
                    max: MAX_NODES,
                });
            }

            let mut any_node_nul = false;
            let mut node_order: Vec<(u64, u32)> = node_keys
                .iter()
                .enumerate()
                .map(|(idx, key)| {
                    let (tag, s) = if !key.unlabelled {
                        (0u8, key.explicit_label)
                    } else if let Some(pin) = key.min_pin {
                        (1u8, pin.designator)
                    } else {
                        (2u8, "")
                    };
                    let (packed, has_nul) = pack_tag_str7(tag, s);
                    if has_nul {
                        any_node_nul = true;
                    }
                    (packed, idx as u32)
                })
                .collect();
            if any_node_nul {
                node_order
                    .sort_unstable_by(|a, b| node_keys[a.1 as usize].cmp(&node_keys[b.1 as usize]));
            } else {
                node_order.sort_unstable_by(|a, b| {
                    a.0.cmp(&b.0)
                        .then_with(|| node_keys[a.1 as usize].cmp(&node_keys[b.1 as usize]))
                });
            }

            node_net_offsets = Vec::with_capacity(total_nodes + 1);
            node_nets = Vec::with_capacity(net_count);
            node_net_offsets.push(0);
            node_nets.extend_from_slice(&ground_nets);
            node_net_offsets.push(node_nets.len() as u32);

            if dense_nets {
                let mut dense_nodes: Vec<u32> = vec![LUT_NONE; max_net_id + 1];
                for &net_id in &ground_nets {
                    dense_nodes[net_id.0 as usize] = NodeId::GROUND.raw();
                }
                for (offset, &(_, slot)) in node_order.iter().enumerate() {
                    let node_id = NodeId::new((offset + 1) as u32);
                    let net_indices = &multi_net_groups[slot as usize];
                    for &net_idx in net_indices {
                        let net_id = bound_nets[net_idx].net;
                        node_nets.push(net_id);
                        net_idx_to_node[net_idx] = node_id;
                        dense_nodes[net_id.0 as usize] = node_id.raw();
                    }
                    node_net_offsets.push(node_nets.len() as u32);
                }
                let mut entries: Vec<(NetId, NodeId)> = Vec::with_capacity(net_count);
                for (raw_id, slot) in dense_nodes.iter_mut().enumerate() {
                    let raw_node = *slot;
                    if raw_node != LUT_NONE {
                        *slot = entries.len() as u32;
                        entries.push((NetId(raw_id as u32), NodeId::new(raw_node)));
                    }
                }
                (entries, dense_nodes)
            } else {
                let mut entries: Vec<(NetId, NodeId)> = Vec::with_capacity(net_count);
                for &net_id in &ground_nets {
                    entries.push((net_id, NodeId::GROUND));
                }
                for (offset, &(_, slot)) in node_order.iter().enumerate() {
                    let node_id = NodeId::new((offset + 1) as u32);
                    let net_indices = &multi_net_groups[slot as usize];
                    for &net_idx in net_indices {
                        let net_id = bound_nets[net_idx].net;
                        node_nets.push(net_id);
                        net_idx_to_node[net_idx] = node_id;
                        entries.push((net_id, node_id));
                    }
                    node_net_offsets.push(node_nets.len() as u32);
                }
                entries.sort_unstable_by_key(|&(net_id, _)| net_id);
                (entries, Vec::new())
            }
        };

        // Validate and allocate deterministic internal pin nodes for `ProbeTarget::PinCurrent`
        // (SD10, SINV2, SINV12). Only runs when at least one `PinCurrent` probe is requested.
        let mut spliced_pin_nodes: BTreeMap<(PartId, u32), NodeId> = BTreeMap::new();
        if probes
            .iter()
            .any(|p| matches!(p.target, ProbeTarget::PinCurrent { .. }))
        {
            const PIN_PROBE_SUB_INDEX_BASE: u32 = 10_000;
            let _ = PIN_PROBE_SUB_INDEX_BASE;

            #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
            struct PinSenseSortKey<'a> {
                designator: &'a str,
                pin_number: PinNumRef<'a>,
                world_y: i32,
                world_x: i32,
                symbol_raw: u16,
                value: &'a str,
                orient_raw: u8,
                pin: u32,
                part_id_raw: u32,
            }

            let mut seen_probe_names: BTreeSet<String> = BTreeSet::new();
            let mut unique_targets: BTreeSet<(PartId, u32)> = BTreeSet::new();
            let mut sense_entries: Vec<(PinSenseSortKey<'_>, PartId, u32, NetId)> = Vec::new();

            for probe in probes {
                if probe.name.trim().is_empty() {
                    return Err(LowerError::InvalidProbe {
                        probe: probe.name.clone(),
                        reason: "probe name must not be empty".into(),
                    });
                }
                if !seen_probe_names.insert(probe.name.to_ascii_lowercase()) {
                    return Err(LowerError::InvalidProbe {
                        probe: probe.name.clone(),
                        reason: "duplicate probe name".into(),
                    });
                }
                if let ProbeTarget::PinCurrent { part, pin, .. } = probe.target {
                    let (p, def, bnet) = validate_pin_current_target(
                        doc,
                        &symbols,
                        bindings,
                        total_ground_pins,
                        part,
                        pin,
                    )
                    .map_err(|fault| LowerError::InvalidProbe {
                        probe: probe.name.clone(),
                        reason: fault.lower_reason(part, pin),
                    })?;
                    if unique_targets.insert((part, pin)) {
                        let pin_pt = doc
                            .pins(part)
                            .and_then(|pts| pts.get(pin as usize))
                            .copied()
                            .unwrap_or(p.at);
                        let pin_number = def
                            .pins
                            .get(pin as usize)
                            .map_or(PinNumRef::Idx(pin), |ep| PinNumRef::Str(ep.number.as_ref()));
                        sense_entries.push((
                            PinSenseSortKey {
                                designator: p.designator.as_ref(),
                                pin_number,
                                world_y: pin_pt.y,
                                world_x: pin_pt.x,
                                symbol_raw: p.symbol.raw(),
                                value: p.value.as_ref(),
                                orient_raw: p.orient.to_raw(),
                                pin,
                                part_id_raw: part.0,
                            },
                            part,
                            pin,
                            bnet.net,
                        ));
                    }
                }
            }

            sense_entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            if total_nodes + sense_entries.len() > MAX_NODES {
                return Err(LowerError::LimitExceeded {
                    kind: "nodes",
                    count: total_nodes + sense_entries.len(),
                    max: MAX_NODES,
                });
            }

            for (_, part, pin, net_id) in sense_entries {
                let pin_node = NodeId::new(total_nodes as u32);
                total_nodes += 1;
                node_nets.push(net_id);
                node_net_offsets.push(node_nets.len() as u32);
                spliced_pin_nodes.insert((part, pin), pin_node);
            }
        }

        // Build pending devices from all component parts and rail groups.
        let mut pending: Vec<Option<PendingDevice<'_>>> =
            Vec::with_capacity(component_parts.len() + validated_rails.len());
        let mut any_implicit_supply = false;
        let mut has_cccs_or_ccvs = false;
        let mut terminal_nodes: SmallVec<[NodeId; 8]> = SmallVec::new();
        let mut def_defaults_cache = DefDefaultsCache::default();

        for (part_id, part, def_id, def, lowering_mode) in component_parts {
            let node_for_pin = |pin_idx| {
                let net = bindings
                    .net_of_pin(part_id, pin_idx)
                    .ok_or(LowerError::MissingPinBinding {
                        part: part_id,
                        pin: pin_idx,
                    })?
                    .net;
                if let Some(&entry_idx) = net_node_lut.get(net.0 as usize)
                    && entry_idx != LUT_NONE
                {
                    return Ok(net_node_entries[entry_idx as usize].1);
                }
                net_node_entries
                    .binary_search_by_key(&net, |&(n, _)| n)
                    .ok()
                    .map(|i| net_node_entries[i].1)
                    .ok_or(LowerError::MissingPinBinding {
                        part: part_id,
                        pin: pin_idx,
                    })
            };

            let is_instrument = matches!(lowering_mode, PartLoweringMode::Instrument(_));
            let mut part_pin_senses: SmallVec<[(u32, NodeId, NodeId); 2]> = SmallVec::new();
            let expansion = match lowering_mode {
                PartLoweringMode::Instrument(MultimeterFunction::Voltage) => {
                    let mut devices: SmallVec<[(u32, ExpandedDevice); 3]> = SmallVec::new();
                    if !matches!(
                        doc.resolved_param(part_id, "ideal_open"),
                        Some(ParamValue::Bool(true))
                    ) {
                        let resistance = required_real(doc, part_id, "input_resistance")?;
                        for pin in 0..def.pins.len() as u32 {
                            let node = node_for_pin(pin)?;
                            if node != NodeId::GROUND {
                                devices.push((
                                    pin,
                                    ExpandedDevice::Resistor {
                                        pos: node,
                                        neg: NodeId::GROUND,
                                        resistance,
                                        tc1: None,
                                        name_suffix: None,
                                    },
                                ));
                            }
                        }
                    }
                    PartExpansion {
                        devices,
                        used_implicit_supply: false,
                    }
                }
                PartLoweringMode::Instrument(MultimeterFunction::Current) => {
                    // SD10 zero-volt ammeter: V = 0 from `+` (pin 0) to `-` (pin 1), so
                    // SPICE branch current `I(V__sense_XMM1)` is positive from `+` into `-`.
                    let pos = node_for_pin(0)?;
                    let neg = node_for_pin(1)?;
                    let mut devices: SmallVec<[(u32, ExpandedDevice); 3]> = SmallVec::new();
                    devices.push((
                        0,
                        ExpandedDevice::VSource {
                            pos,
                            neg,
                            spec: SourceSpec::pure_dc(FiniteF64::new(0.0).expect("0.0 is finite")),
                            synthetic_role: Some(SyntheticSourceRole::CurrentSense),
                        },
                    ));
                    PartExpansion {
                        devices,
                        used_implicit_supply: false,
                    }
                }
                PartLoweringMode::Instrument(MultimeterFunction::Resistance) => {
                    // SD10 2-terminal DC ohmmeter on a de-energized circuit: 100 µA DC test
                    // current exiting `+` (pin 0) into the DUT and returning into `-` (pin 1),
                    // 1 GΩ parallel bleed across `+`/`-`, and 100 GΩ ground reference from `-`
                    // when `-` is not reference ground.
                    let pos = node_for_pin(0)?;
                    let neg = node_for_pin(1)?;
                    let mut devices: SmallVec<[(u32, ExpandedDevice); 3]> = SmallVec::new();
                    if pos != neg {
                        devices.push((
                            0,
                            ExpandedDevice::ISource {
                                pos: neg,
                                neg: pos,
                                spec: SourceSpec::pure_dc(
                                    FiniteF64::new(OHMMETER_TEST_CURRENT_A)
                                        .expect("ohmmeter test current is finite"),
                                ),
                            },
                        ));
                        devices.push((
                            1,
                            ExpandedDevice::Resistor {
                                pos,
                                neg,
                                resistance: FiniteF64::new(OHMMETER_BLEED_OHM)
                                    .expect("ohmmeter bleed is finite"),
                                tc1: None,
                                name_suffix: Some("ohm_bleed"),
                            },
                        ));
                    }
                    if neg != NodeId::GROUND {
                        devices.push((
                            2,
                            ExpandedDevice::Resistor {
                                pos: neg,
                                neg: NodeId::GROUND,
                                resistance: FiniteF64::new(OHMMETER_REF_BLEED_OHM)
                                    .expect("ohmmeter reference bleed is finite"),
                                tc1: None,
                                name_suffix: Some("ohm_ref"),
                            },
                        ));
                    }
                    PartExpansion {
                        devices,
                        used_implicit_supply: false,
                    }
                }
                PartLoweringMode::Component => {
                    // Resolve terminal nodes strictly in embedded terminals order (PD5),
                    // substituting any spliced `PinCurrent` internal node.
                    terminal_nodes.clear();
                    for &pin in def.sim.terminals() {
                        let pin_u32 = u32::from(pin);
                        let n_net = node_for_pin(pin_u32)?;
                        if let Some(&n_pin) = spliced_pin_nodes.get(&(part_id, pin_u32)) {
                            terminal_nodes.push(n_pin);
                            part_pin_senses.push((pin_u32, n_net, n_pin));
                        } else {
                            terminal_nodes.push(n_net);
                        }
                    }
                    expand_component_part_cached(
                        doc,
                        bindings,
                        part_id,
                        def_id,
                        def,
                        &terminal_nodes,
                        &mut def_defaults_cache,
                    )?
                }
            };
            if expansion.used_implicit_supply {
                any_implicit_supply = true;
            }
            for (sub_index, expanded) in expansion.devices {
                if matches!(
                    expanded,
                    ExpandedDevice::Cccs { .. } | ExpandedDevice::Ccvs { .. }
                ) {
                    has_cccs_or_ccvs = true;
                }
                let spice_prefix = expanded.spice_prefix();
                pending.push(Some(PendingDevice {
                    sort_key: DeviceSortKey {
                        spice_prefix,
                        designator: part.designator.as_ref(),
                        world_y: part.at.y,
                        world_x: part.at.x,
                        rail_folded_name: None,
                        symbol_raw: part.symbol.raw(),
                        value: part.value.as_ref(),
                        orient_raw: part.orient.to_raw(),
                        part_id_raw: part_id.0,
                        sub_index,
                    },
                    primary_part: part_id,
                    rail_index: None,
                    used_implicit_supply: expansion.used_implicit_supply,
                    is_instrument,
                    expanded,
                }));
            }
            if !part_pin_senses.is_empty() {
                const PIN_PROBE_SUB_INDEX_BASE: u32 = 10_000;
                let zero = FiniteF64::new(0.0).expect("0.0 is finite");
                for (pin_u32, n_net, n_pin) in part_pin_senses {
                    pending.push(Some(PendingDevice {
                        sort_key: DeviceSortKey {
                            spice_prefix: 'V',
                            designator: part.designator.as_ref(),
                            world_y: part.at.y,
                            world_x: part.at.x,
                            rail_folded_name: None,
                            symbol_raw: part.symbol.raw(),
                            value: part.value.as_ref(),
                            orient_raw: part.orient.to_raw(),
                            part_id_raw: part_id.0,
                            sub_index: PIN_PROBE_SUB_INDEX_BASE + pin_u32,
                        },
                        primary_part: part_id,
                        rail_index: None,
                        used_implicit_supply: false,
                        is_instrument: false,
                        expanded: ExpandedDevice::VSource {
                            pos: n_net,
                            neg: n_pin,
                            spec: SourceSpec::pure_dc(zero),
                            synthetic_role: Some(SyntheticSourceRole::ProbeCurrentSense(pin_u32)),
                        },
                    }));
                }
            }
        }

        // Synthesize one ideal DC voltage source per rail group (SD10).
        for (rail_idx, rail) in validated_rails.iter().enumerate() {
            let rep = &rail.members[0];
            let rep_part = doc
                .part(rep.part_id)
                .expect("rail representative part is live");
            let rail_node = net_idx_to_node[rep.net_idx];

            pending.push(Some(PendingDevice {
                sort_key: DeviceSortKey {
                    spice_prefix: 'V',
                    designator: rep_part.designator.as_ref(),
                    world_y: rep_part.at.y,
                    world_x: rep_part.at.x,
                    rail_folded_name: Some(rail.folded_name.as_str()),
                    symbol_raw: rep_part.symbol.raw(),
                    value: rep_part.value.as_ref(),
                    orient_raw: rep_part.orient.to_raw(),
                    part_id_raw: rep.part_id.0,
                    sub_index: 0,
                },
                primary_part: rep.part_id,
                rail_index: Some(rail_idx as u32),
                used_implicit_supply: false,
                is_instrument: false,
                expanded: ExpandedDevice::VSource {
                    pos: rail_node,
                    neg: NodeId::GROUND,
                    spec: SourceSpec::pure_dc(rail.dc),
                    synthetic_role: None,
                },
            }));
        }

        if pending.len() > MAX_DEVICES {
            return Err(LowerError::LimitExceeded {
                kind: "devices",
                count: pending.len(),
                max: MAX_DEVICES,
            });
        }

        // Sort devices deterministically via a compact 16-byte prefix permutation (SD7, SINV2).
        let mut any_dev_nul = false;
        let mut device_order: Vec<(u64, u32)> = pending
            .iter()
            .enumerate()
            .map(|(idx, slot)| {
                let key = &slot.as_ref().expect("pending slot populated").sort_key;
                if key.spice_prefix.is_ascii() {
                    let (packed, has_nul) = pack_tag_str7(key.spice_prefix as u8, key.designator);
                    if has_nul {
                        any_dev_nul = true;
                    }
                    (packed, idx as u32)
                } else {
                    any_dev_nul = true;
                    (0, idx as u32)
                }
            })
            .collect();
        if any_dev_nul {
            device_order.sort_unstable_by(|a, b| {
                let ka = &pending[a.1 as usize]
                    .as_ref()
                    .expect("pending slot populated")
                    .sort_key;
                let kb = &pending[b.1 as usize]
                    .as_ref()
                    .expect("pending slot populated")
                    .sort_key;
                ka.cmp(kb)
            });
        } else {
            device_order.sort_unstable_by_key(|&(k, _)| k);
            let mut tie_start = 0usize;
            while tie_start < device_order.len() {
                let k = device_order[tie_start].0;
                let mut tie_end = tie_start + 1;
                while tie_end < device_order.len() && device_order[tie_end].0 == k {
                    tie_end += 1;
                }
                if tie_end - tie_start > 1 {
                    device_order[tie_start..tie_end].sort_unstable_by(|a, b| {
                        let ka = &pending[a.1 as usize]
                            .as_ref()
                            .expect("pending slot populated")
                            .sort_key;
                        let kb = &pending[b.1 as usize]
                            .as_ref()
                            .expect("pending slot populated")
                            .sort_key;
                        ka.cmp(kb)
                    });
                }
                tie_start = tie_end;
            }
        }

        // Assign unique, deterministic, insertion-order-independent SPICE element names (`SINV2`),
        // finalize `Device`s, deduplicate embedded decks and switch models, and build `SourceMap`.
        // When no CCCS/CCVS device is present, name assignment and finalization run in a single
        // fused pass without an intermediate `assigned_names: Vec<String>`.
        let mut used_names = AsciiLowerNameSet::with_capacity(pending.len());
        let mut sense_source_by_part: BTreeMap<u32, String> = BTreeMap::new();
        let mut assigned_names: Vec<String> = if has_cccs_or_ccvs {
            let mut names: Vec<String> = Vec::with_capacity(pending.len());
            for &(_, ord) in &device_order {
                let item = pending[ord as usize]
                    .as_ref()
                    .expect("pending slot populated");
                let base = base_spice_name(item);
                let final_name =
                    make_unique_spice_name_with(base, names.len() as u32, &mut used_names, |i| {
                        names[i].as_str()
                    });
                if matches!(
                    item.expanded,
                    ExpandedDevice::VSource {
                        synthetic_role: Some(SyntheticSourceRole::CurrentSense),
                        ..
                    }
                ) {
                    sense_source_by_part.insert(item.primary_part.0, final_name.clone());
                }
                names.push(final_name);
            }
            names
        } else {
            Vec::new()
        };

        let need_primary_source_map = matches!(analysis, Analysis::Dc { .. }) || !probes.is_empty();
        let has_multi_owner_device = validated_rails.iter().any(|r| r.members.len() > 1);
        let mut devices: Vec<Device> = Vec::with_capacity(pending.len());
        let mut decks: Vec<EmbeddedDeck> = Vec::new();
        // Lookup-only 16-slot direct-mapped cache by `Arc<str>` pointer (never iterated),
        // avoiding SipHash and full SPICE deck comparisons when parts share an `Arc<str>`.
        let mut deck_ptr_cache: [(usize, usize); 16] = [(0, 0); 16];
        let mut deck_index_by_text: BTreeMap<Arc<str>, usize> = BTreeMap::new();
        let mut deck_parts: Vec<Vec<PartId>> = Vec::new();
        let mut switch_models: Vec<SwitchModel> = Vec::new();
        let mut switch_model_by_params: BTreeMap<SwitchParams, String> = BTreeMap::new();
        let mut switch_model_parts: BTreeMap<String, Vec<PartId>> = BTreeMap::new();

        let mut part_dev_pairs: Vec<(PartId, DeviceIdx)> = Vec::with_capacity(pending.len());
        let mut max_owner_part_id: usize = 0;
        let mut device_part: Vec<PartId> = Vec::with_capacity(pending.len());
        let mut device_part_offsets: Vec<u32> = if has_multi_owner_device {
            let mut v = Vec::with_capacity(pending.len() + 1);
            v.push(0);
            v
        } else {
            Vec::new()
        };
        let mut device_parts: Vec<PartId> = if has_multi_owner_device {
            Vec::with_capacity(pending.len())
        } else {
            Vec::new()
        };
        let mut primary_source_device_by_part: BTreeMap<u32, (DeviceIdx, bool)> = BTreeMap::new();
        let mut pin_sense_devices: Vec<((PartId, u32), DeviceIdx)> =
            Vec::with_capacity(spliced_pin_nodes.len());
        let mut implicit_supply_parts: Vec<PartId> = Vec::new();
        let mut implicit_seen_dense: Vec<bool> = Vec::new();
        let mut implicit_seen_sparse: BTreeSet<u32> = BTreeSet::new();
        let mut assigned_iter = assigned_names.drain(..);

        for (idx, &(_, ord)) in device_order.iter().enumerate() {
            let item = pending[ord as usize]
                .take()
                .expect("each permutation index is visited once");
            let spice_name = if let Some(preassigned) = assigned_iter.next() {
                preassigned
            } else {
                let base = base_spice_name(&item);
                make_unique_spice_name_with(base, idx as u32, &mut used_names, |i| {
                    devices[i].spice_name.as_str()
                })
            };
            let dev_idx = DeviceIdx::new(idx as u32);
            let spice_prefix = item.sort_key.spice_prefix;
            let origin = if item.rail_index.is_some() {
                DeviceOrigin::Rail
            } else {
                match item.expanded {
                    ExpandedDevice::VSource {
                        synthetic_role: Some(SyntheticSourceRole::CurrentSense),
                        ..
                    } => DeviceOrigin::CurrentSense,
                    ExpandedDevice::VSource {
                        synthetic_role: Some(SyntheticSourceRole::ProbeCurrentSense(_)),
                        ..
                    } => DeviceOrigin::ProbeCurrentSense,
                    ExpandedDevice::VSource {
                        synthetic_role: Some(SyntheticSourceRole::ImplicitSupplyPos),
                        ..
                    } => DeviceOrigin::ImplicitSupplyPos,
                    ExpandedDevice::VSource {
                        synthetic_role: Some(SyntheticSourceRole::ImplicitSupplyNeg),
                        ..
                    } => DeviceOrigin::ImplicitSupplyNeg,
                    _ => DeviceOrigin::Component,
                }
            };

            let kind = match item.expanded {
                ExpandedDevice::Resistor {
                    pos,
                    neg,
                    resistance,
                    tc1,
                    ..
                } => DeviceKind::Resistor {
                    pos,
                    neg,
                    resistance,
                    tc1,
                },
                ExpandedDevice::Capacitor {
                    pos,
                    neg,
                    capacitance,
                    ic,
                } => DeviceKind::Capacitor {
                    pos,
                    neg,
                    capacitance,
                    ic,
                },
                ExpandedDevice::Inductor {
                    pos,
                    neg,
                    inductance,
                    ic,
                } => DeviceKind::Inductor {
                    pos,
                    neg,
                    inductance,
                    ic,
                },
                ExpandedDevice::VSource {
                    pos,
                    neg,
                    spec,
                    synthetic_role,
                } => {
                    if !has_cccs_or_ccvs
                        && matches!(synthetic_role, Some(SyntheticSourceRole::CurrentSense))
                    {
                        sense_source_by_part.insert(item.primary_part.0, spice_name.clone());
                    }
                    if let Some(SyntheticSourceRole::ProbeCurrentSense(pin)) = synthetic_role {
                        pin_sense_devices.push(((item.primary_part, pin), dev_idx));
                    }
                    if need_primary_source_map && synthetic_role.is_none() {
                        if let Some(rail_idx) = item.rail_index {
                            for member in &validated_rails[rail_idx as usize].members {
                                primary_source_device_by_part
                                    .insert(member.part_id.0, (dev_idx, true));
                            }
                        } else {
                            primary_source_device_by_part
                                .insert(item.primary_part.0, (dev_idx, true));
                        }
                    }
                    DeviceKind::VSource { pos, neg, spec }
                }
                ExpandedDevice::ISource { pos, neg, spec } => {
                    if need_primary_source_map && !item.is_instrument {
                        primary_source_device_by_part.insert(item.primary_part.0, (dev_idx, false));
                    }
                    DeviceKind::ISource { pos, neg, spec }
                }
                ExpandedDevice::Vcvs {
                    out_pos,
                    out_neg,
                    in_pos,
                    in_neg,
                    gain,
                } => DeviceKind::Vcvs {
                    out_pos,
                    out_neg,
                    in_pos,
                    in_neg,
                    gain,
                },
                ExpandedDevice::Vccs {
                    out_pos,
                    out_neg,
                    in_pos,
                    in_neg,
                    gm,
                } => DeviceKind::Vccs {
                    out_pos,
                    out_neg,
                    in_pos,
                    in_neg,
                    gm,
                },
                ExpandedDevice::Cccs {
                    out_pos,
                    out_neg,
                    gain,
                } => {
                    let sense_source = sense_source_by_part
                        .get(&item.primary_part.0)
                        .expect("paired sense source exists for CCCS")
                        .clone();
                    DeviceKind::Cccs {
                        out_pos,
                        out_neg,
                        sense_source,
                        gain,
                    }
                }
                ExpandedDevice::Ccvs {
                    out_pos,
                    out_neg,
                    rm,
                } => {
                    let sense_source = sense_source_by_part
                        .get(&item.primary_part.0)
                        .expect("paired sense source exists for CCVS")
                        .clone();
                    DeviceKind::Ccvs {
                        out_pos,
                        out_neg,
                        sense_source,
                        rm,
                    }
                }
                ExpandedDevice::Switch {
                    sw_pos,
                    sw_neg,
                    ctrl_pos,
                    ctrl_neg,
                    params,
                } => {
                    let model_name = switch_model_by_params
                        .entry(params)
                        .or_insert_with(|| {
                            let name = format!("SW_MOD_{}", switch_models.len() + 1);
                            switch_models.push(SwitchModel {
                                name: name.clone(),
                                params,
                            });
                            name
                        })
                        .clone();
                    switch_model_parts
                        .entry(model_name.to_ascii_lowercase())
                        .or_default()
                        .push(item.primary_part);
                    DeviceKind::Switch {
                        sw_pos,
                        sw_neg,
                        ctrl_pos,
                        ctrl_neg,
                        model_name,
                    }
                }
                ExpandedDevice::ModelInstance {
                    spice_prefix,
                    nodes,
                    model_name,
                    spice_deck,
                } => {
                    let ptr = Arc::as_ptr(&spice_deck) as *const () as usize;
                    let slot = (ptr >> 4) & 15;
                    let deck_index = if deck_ptr_cache[slot].0 == ptr {
                        deck_ptr_cache[slot].1
                    } else {
                        let idx = if let Some(&idx) = deck_index_by_text.get(&spice_deck) {
                            idx
                        } else {
                            let idx = decks.len();
                            deck_index_by_text.insert(Arc::clone(&spice_deck), idx);
                            decks.push(EmbeddedDeck { spice: spice_deck });
                            deck_parts.push(Vec::new());
                            idx
                        };
                        deck_ptr_cache[slot] = (ptr, idx);
                        idx
                    };
                    deck_parts[deck_index].push(item.primary_part);
                    DeviceKind::ModelInstance {
                        spice_prefix,
                        nodes,
                        model_name,
                        deck_index,
                    }
                }
                ExpandedDevice::SubcktInstance {
                    nodes,
                    subckt_name,
                    spice_deck,
                } => {
                    let ptr = Arc::as_ptr(&spice_deck) as *const () as usize;
                    let slot = (ptr >> 4) & 15;
                    let deck_index = if deck_ptr_cache[slot].0 == ptr {
                        deck_ptr_cache[slot].1
                    } else {
                        let idx = if let Some(&idx) = deck_index_by_text.get(&spice_deck) {
                            idx
                        } else {
                            let idx = decks.len();
                            deck_index_by_text.insert(Arc::clone(&spice_deck), idx);
                            decks.push(EmbeddedDeck { spice: spice_deck });
                            deck_parts.push(Vec::new());
                            idx
                        };
                        deck_ptr_cache[slot] = (ptr, idx);
                        idx
                    };
                    deck_parts[deck_index].push(item.primary_part);
                    DeviceKind::SubcktInstance {
                        nodes,
                        subckt_name,
                        deck_index,
                    }
                }
            };

            let mut record_owner = |owner: PartId| {
                part_dev_pairs.push((owner, dev_idx));
                let raw = owner.0 as usize;
                if raw > max_owner_part_id {
                    max_owner_part_id = raw;
                }
                if any_implicit_supply && item.used_implicit_supply {
                    let is_new = if raw
                        <= pending
                            .len()
                            .saturating_mul(4)
                            .saturating_add(DENSE_LUT_SLACK)
                    {
                        if raw >= implicit_seen_dense.len() {
                            implicit_seen_dense.resize(raw + 1, false);
                        }
                        let slot = &mut implicit_seen_dense[raw];
                        if *slot {
                            false
                        } else {
                            *slot = true;
                            true
                        }
                    } else {
                        implicit_seen_sparse.insert(owner.0)
                    };
                    if is_new {
                        implicit_supply_parts.push(owner);
                    }
                }
                if has_multi_owner_device {
                    device_parts.push(owner);
                }
            };
            if let Some(rail_idx) = item.rail_index {
                for member in &validated_rails[rail_idx as usize].members {
                    record_owner(member.part_id);
                }
            } else {
                record_owner(item.primary_part);
            }
            if has_multi_owner_device {
                device_part_offsets.push(device_parts.len() as u32);
            }
            device_part.push(item.primary_part);

            devices.push(Device {
                spice_name,
                spice_prefix,
                origin,
                kind,
            });
        }

        // Refuse top-level `.model` / `.subckt` symbol clashes across distinct embedded decks or
        // between an embedded deck and a synthesized switch model (case-insensitive per SPICE).
        check_spice_deck_symbol_clashes(&decks, &deck_parts, &switch_models, &switch_model_parts)?;

        // Group `(PartId, DeviceIdx)` into ascending `PartId` CSR slices (preserving canonical
        // `DeviceIdx` order per part). When `PartId`s are dense (the common case), count and
        // scatter in O(N) with zero sorting and zero per-part heap allocations.
        let dense_parts = !part_dev_pairs.is_empty()
            && max_owner_part_id
                <= part_dev_pairs
                    .len()
                    .saturating_mul(4)
                    .saturating_add(DENSE_LUT_SLACK);
        let (part_device_ids, part_device_offsets, part_devices, part_device_lut) = if dense_parts {
            let mut counts = vec![0u32; max_owner_part_id + 1];
            for &(part_id, _) in &part_dev_pairs {
                counts[part_id.0 as usize] += 1;
            }
            let mut lut = vec![LUT_NONE; max_owner_part_id + 1];
            let mut ids: Vec<PartId> = Vec::with_capacity(part_dev_pairs.len());
            let mut offsets: Vec<u32> = Vec::with_capacity(part_dev_pairs.len() + 1);
            let mut cursor = 0u32;
            offsets.push(0);
            for (raw_id, count_slot) in counts.iter_mut().enumerate() {
                let count = *count_slot;
                if count > 0 {
                    lut[raw_id] = ids.len() as u32;
                    ids.push(PartId(raw_id as u32));
                    *count_slot = cursor;
                    cursor += count;
                    offsets.push(cursor);
                }
            }
            let mut devs = vec![DeviceIdx::new(0); part_dev_pairs.len()];
            for (part_id, dev_idx) in part_dev_pairs {
                let pos = &mut counts[part_id.0 as usize];
                devs[*pos as usize] = dev_idx;
                *pos += 1;
            }
            (ids, offsets, devs, lut)
        } else {
            part_dev_pairs.sort_unstable();
            let mut ids: Vec<PartId> = Vec::with_capacity(part_dev_pairs.len());
            let mut offsets: Vec<u32> = Vec::with_capacity(part_dev_pairs.len() + 1);
            let mut devs: Vec<DeviceIdx> = Vec::with_capacity(part_dev_pairs.len());
            offsets.push(0);
            for (part_id, dev_idx) in part_dev_pairs {
                if ids.last() != Some(&part_id) {
                    if !ids.is_empty() {
                        offsets.push(devs.len() as u32);
                    }
                    ids.push(part_id);
                }
                devs.push(dev_idx);
            }
            if !ids.is_empty() {
                offsets.push(devs.len() as u32);
            }
            (ids, offsets, devs, Vec::new())
        };

        let source_map = SourceMap {
            node_net_offsets,
            node_nets,
            net_node_entries,
            net_node_lut,
            part_device_ids,
            part_device_offsets,
            part_devices,
            part_device_lut,
            device_part,
            device_part_offsets,
            device_parts,
        };

        // Validate and lower the requested Analysis (SD2).
        let lowered_analysis = lower_analysis(
            doc.lineage(),
            doc.revision(),
            analysis,
            &devices,
            &primary_source_device_by_part,
        )?;

        pin_sense_devices.sort_unstable_by_key(|&(key, _)| key);

        // Build name lookup tables only when probes are actually requested.
        let resolved_probes = if probes.is_empty() {
            Vec::new()
        } else {
            let probe_index = ProbeLookupIndex::build(doc, bindings, &validated_rails, &source_map);
            resolve_probes(
                probes,
                &probe_index,
                &source_map,
                &devices,
                &primary_source_device_by_part,
                &sense_source_by_part,
                &pin_sense_devices,
            )?
        };

        let ir = Self {
            lineage: doc.lineage(),
            revision: doc.revision(),
            node_count: total_nodes,
            devices,
            decks,
            switch_models,
            analysis: lowered_analysis,
            probes: resolved_probes,
            pin_sense_devices,
            implicit_supply_parts,
        };

        Ok((ir, source_map))
    }

    /// Document lineage this IR was lowered from (`CD18`, `SD11`).
    #[inline]
    pub const fn lineage(&self) -> DocLineage {
        self.lineage
    }

    /// Document revision this IR was lowered from (`CD18`, `SD11`).
    #[inline]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Returns `true` iff `doc` is at the exact `(lineage, revision)` this IR was lowered from.
    #[inline]
    pub fn matches_doc(&self, doc: &Doc) -> bool {
        self.lineage == doc.lineage() && self.revision == doc.revision()
    }

    /// Total number of solver nodes, including [`NodeId::GROUND`] (`0`).
    #[inline]
    pub const fn node_count(&self) -> usize {
        self.node_count
    }

    /// Lowered devices in canonical deterministic order (`SD7`, `SINV2`).
    #[inline]
    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    /// Look up one device by [`DeviceIdx`].
    #[inline]
    pub fn device(&self, idx: DeviceIdx) -> Option<&Device> {
        self.devices.get(idx.index())
    }

    /// Deduplicated embedded SPICE decks (`.model` and `.subckt`) in canonical device order.
    #[inline]
    pub fn decks(&self) -> &[EmbeddedDeck] {
        &self.decks
    }

    /// Synthesized `.model` definitions for voltage-controlled switches.
    #[inline]
    pub fn switch_models(&self) -> &[SwitchModel] {
        &self.switch_models
    }

    /// Validated analysis directive lowered with this circuit.
    #[inline]
    pub fn analysis(&self) -> &LoweredAnalysis {
        &self.analysis
    }

    /// Resolved probe channels in caller-supplied order.
    #[inline]
    pub fn probes(&self) -> &[ResolvedProbe] {
        &self.probes
    }

    /// Look up the synthesized zero-volt current-sense [`DeviceIdx`] spliced for
    /// [`ProbeTarget::PinCurrent`] on `(part, pin)`, if present in this lowered circuit.
    #[inline]
    pub fn pin_sense_device(&self, part: PartId, pin: u32) -> Option<DeviceIdx> {
        self.pin_sense_devices
            .binary_search_by_key(&(part, pin), |&(key, _)| key)
            .ok()
            .map(|idx| self.pin_sense_devices[idx].1)
    }

    /// Parts that fell back to their `SupplyDecl::implicit` voltages during lowering (`SD3`/`SQ8`).
    #[inline]
    pub fn implicit_supply_parts(&self) -> &[PartId] {
        &self.implicit_supply_parts
    }

    /// Emits a deterministic SPICE netlist with [`SolverOptions::INTERACTIVE`] (`SK2`, `SINV6`).
    pub fn emit_netlist(&self) -> String {
        crate::netlist::emit_netlist(self, &SolverOptions::INTERACTIVE)
            .expect("SolverOptions::INTERACTIVE and ir.analysis() are always valid")
    }

    /// Emits a deterministic SPICE netlist with explicit [`SolverOptions`] (`SK2`, `SINV6`),
    /// returning [`EmitError`] if any option is non-finite or out of range.
    pub fn emit_netlist_with_options(&self, options: &SolverOptions) -> Result<String, EmitError> {
        crate::netlist::emit_netlist(self, options)
    }

    /// Resolves a different [`Analysis`] against this already-lowered circuit (for `SimEngine`).
    pub fn resolve_analysis(
        &self,
        analysis: &Analysis,
        source_map: &SourceMap,
    ) -> Result<LoweredAnalysis, LowerError> {
        let mut primary: BTreeMap<u32, (DeviceIdx, bool)> = BTreeMap::new();
        for (part, devs) in source_map.part_mappings() {
            for &dev_idx in devs {
                if let Some(dev) = self.device(dev_idx) {
                    match dev.kind {
                        DeviceKind::VSource { .. } => {
                            if matches!(dev.origin, DeviceOrigin::Component | DeviceOrigin::Rail) {
                                primary.insert(part.0, (dev_idx, true));
                            }
                        }
                        DeviceKind::ISource { .. } => {
                            primary.insert(part.0, (dev_idx, false));
                        }
                        _ => {}
                    }
                }
            }
        }
        lower_analysis(
            self.lineage,
            self.revision,
            analysis,
            &self.devices,
            &primary,
        )
    }
}

// ---------------------------------------------------------------------------
// Internal helpers: union-find, sort keys, SPICE naming, analysis/probe checks
// ---------------------------------------------------------------------------

struct NetUnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
    ground: Vec<bool>,
}

impl NetUnionFind {
    fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
            rank: vec![0; len],
            ground: vec![false; len],
        }
    }

    fn mark_ground(&mut self, x: usize) {
        let r = self.find(x);
        self.ground[r] = true;
    }

    fn is_ground(&mut self, x: usize) -> bool {
        let r = self.find(x);
        self.ground[r]
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            let p = self.parent[x];
            self.parent[x] = self.parent[p];
            x = p;
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return;
        }
        let is_gnd = self.ground[ra] || self.ground[rb];
        let (root, child) = if self.rank[ra] < self.rank[rb] {
            (rb, ra)
        } else {
            if self.rank[ra] == self.rank[rb] {
                self.rank[ra] = self.rank[ra].saturating_add(1);
            }
            (ra, rb)
        };
        self.parent[child] = root;
        self.ground[root] = is_gnd;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PartContentSortKey {
    designator: Arc<str>,
    world_y: i32,
    world_x: i32,
    value: Arc<str>,
    symbol_raw: u16,
    orient_raw: u8,
    part_id_raw: u32,
}

fn part_content_sort_key(part_id: PartId, part: &omnia_doc::Part) -> PartContentSortKey {
    PartContentSortKey {
        designator: Arc::clone(&part.designator),
        world_y: part.at.y,
        world_x: part.at.x,
        value: Arc::clone(&part.value),
        symbol_raw: part.symbol.raw(),
        orient_raw: part.orient.to_raw(),
        part_id_raw: part_id.0,
    }
}

struct RailMember {
    part_id: PartId,
    net_id: NetId,
    net_idx: usize,
    dc: FiniteF64,
    display_name: Arc<str>,
    sort_key: PartContentSortKey,
}

struct RailGroup {
    folded_name: String,
    members: Vec<RailMember>,
}

struct ValidatedRailGroup {
    folded_name: String,
    dc: FiniteF64,
    members: Vec<RailMember>,
}

fn part_has_connected_pin(
    doc: &Doc,
    bindings: &Bindings<'_>,
    part_id: PartId,
    wire_buf: &mut Vec<omnia_doc::WireId>,
) -> bool {
    let pin_count = doc.pins(part_id).map_or(0, <[Pt]>::len);
    for pin_idx in 0..pin_count {
        if let Some(bnet) = bindings.net_of_pin(part_id, pin_idx as u32) {
            if bnet.pins.len() > 1 || bnet.is_ground_reference() || !bnet.labels.is_empty() {
                return true;
            }
            doc.net_wires(bnet.net, wire_buf);
            if !wire_buf.is_empty() {
                return true;
            }
        }
    }
    false
}

/// Borrowed pin-number token matching `String::cmp` byte order without heap allocation.
#[derive(Debug, Clone, Copy, Eq)]
enum PinNumRef<'a> {
    Str(&'a str),
    Idx(u32),
}

impl PinNumRef<'_> {
    #[inline]
    fn fmt_u32(mut n: u32, buf: &mut [u8; 10]) -> &str {
        let mut i = buf.len();
        loop {
            i -= 1;
            buf[i] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        std::str::from_utf8(&buf[i..]).expect("ASCII digits")
    }
}

impl PartialEq for PinNumRef<'_> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl PartialOrd for PinNumRef<'_> {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PinNumRef<'_> {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        match (*self, *other) {
            (Self::Str(a), Self::Str(b)) => a.cmp(b),
            (Self::Str(a), Self::Idx(b)) => {
                let mut buf = [0u8; 10];
                a.cmp(Self::fmt_u32(b, &mut buf))
            }
            (Self::Idx(a), Self::Str(b)) => {
                let mut buf = [0u8; 10];
                Self::fmt_u32(a, &mut buf).cmp(b)
            }
            (Self::Idx(a), Self::Idx(b)) => {
                let mut ba = [0u8; 10];
                let mut bb = [0u8; 10];
                Self::fmt_u32(a, &mut ba).cmp(Self::fmt_u32(b, &mut bb))
            }
        }
    }
}

/// Canonical non-ground solver node ordering (`SD7`, `SINV2`):
/// `(explicit_label_name, min_pin_key, ...)` with labelled nodes before unlabelled, and
/// content/geometry before item ids. Borrows `&'a str` directly from `doc` with zero allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct NodeSortKey<'a> {
    /// `false` when an explicit label exists (labelled nodes sort first), `true` otherwise.
    unlabelled: bool,
    explicit_label: &'a str,
    /// `false` when at least one pin is present.
    pinless: bool,
    min_pin: Option<PinSortKey<'a>>,
    /// Lowest folded rail name on this node (breaks ties if rail has blank designator).
    rail_absent: bool,
    rail_folded_name: &'a str,
    /// Lowest label geometry for label-only nets.
    min_label_geom: Option<(&'a str, i32, i32)>,
    /// Lowest normalized wire geometry for wire-only islands.
    min_wire_geom: Option<((i32, i32), (i32, i32))>,
    fallback_net_id: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct PinSortKey<'a> {
    designator: &'a str,
    pin_number: PinNumRef<'a>,
    world_y: i32,
    world_x: i32,
    symbol_raw: u16,
    value: &'a str,
    orient_raw: u8,
    part_at_y: i32,
    part_at_x: i32,
    part_id_raw: u32,
}

fn compute_node_sort_key<'a>(
    doc: &'a Doc,
    bound_nets: &[BoundNet<'_>],
    net_indices: &[usize],
    rail_folded_name: Option<&'a str>,
    wire_buf: &mut Vec<omnia_doc::WireId>,
) -> NodeSortKey<'a> {
    let mut min_label: Option<&'a str> = None;
    let mut min_label_geom: Option<(&'a str, i32, i32)> = None;
    let mut min_pin: Option<PinSortKey<'a>> = None;
    let mut min_wire_geom: Option<((i32, i32), (i32, i32))> = None;
    let mut min_net_id = u32::MAX;

    for &net_idx in net_indices {
        let bnet = &bound_nets[net_idx];
        min_net_id = min_net_id.min(bnet.net.0);

        for &label_id in bnet.labels {
            if let Some(label) = doc.label(label_id) {
                let text = label.text.as_ref();
                if min_label.is_none_or(|cur| text < cur) {
                    min_label = Some(text);
                }
                let cand = (text, label.at.y, label.at.x);
                if min_label_geom.is_none_or(|cur| cand < cur) {
                    min_label_geom = Some(cand);
                }
            }
        }

        for &(part_id, pin_idx) in bnet.pins {
            if let (Some(part), Some(world_pins)) = (doc.part(part_id), doc.pins(part_id)) {
                let pin_pt = world_pins.get(pin_idx as usize).copied().unwrap_or(part.at);
                let pin_number = doc
                    .part_def_id(part_id)
                    .and_then(|def_id| doc.part_def(def_id))
                    .and_then(|def| def.pins.get(pin_idx as usize))
                    .map_or(PinNumRef::Idx(pin_idx), |p| {
                        PinNumRef::Str(p.number.as_ref())
                    });
                let cand = PinSortKey {
                    designator: part.designator.as_ref(),
                    pin_number,
                    world_y: pin_pt.y,
                    world_x: pin_pt.x,
                    symbol_raw: part.symbol.raw(),
                    value: part.value.as_ref(),
                    orient_raw: part.orient.to_raw(),
                    part_at_y: part.at.y,
                    part_at_x: part.at.x,
                    part_id_raw: part_id.0,
                };
                if min_pin.is_none_or(|cur| cand < cur) {
                    min_pin = Some(cand);
                }
            }
        }

        if bnet.pins.is_empty() && bnet.labels.is_empty() {
            doc.net_wires(bnet.net, wire_buf);
            for &wire_id in wire_buf.iter() {
                if let Some(wire) = doc.wire(wire_id) {
                    let a = (wire.a.y, wire.a.x);
                    let b = (wire.b.y, wire.b.x);
                    let cand = if a <= b { (a, b) } else { (b, a) };
                    if min_wire_geom.is_none_or(|cur| cand < cur) {
                        min_wire_geom = Some(cand);
                    }
                }
            }
        }
    }

    NodeSortKey {
        unlabelled: min_label.is_none(),
        explicit_label: min_label.unwrap_or(""),
        pinless: min_pin.is_none(),
        min_pin,
        rail_absent: rail_folded_name.is_none(),
        rail_folded_name: rail_folded_name.unwrap_or(""),
        min_label_geom,
        min_wire_geom,
        fallback_net_id: min_net_id,
    }
}

/// Canonical device ordering (`SD7`, `SINV2`):
/// `(spice_prefix, part.designator, world_y, world_x, content tie-breaks, part_id, sub_index)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct DeviceSortKey<'a> {
    spice_prefix: char,
    designator: &'a str,
    world_y: i32,
    world_x: i32,
    rail_folded_name: Option<&'a str>,
    symbol_raw: u16,
    value: &'a str,
    orient_raw: u8,
    part_id_raw: u32,
    sub_index: u32,
}

/// Packs up to 6 bytes of `s` big-endian into bits `14..62` and `s.len() > 6` into bit `13`,
/// leaving bits `62..64` for a 2-bit tag and bits `0..13` for secondary tie-breaking.
/// Strictly monotonic with `str::cmp` whenever those bytes contain no `\0` byte.
#[inline]
fn pack_str6_with_more(s: &str) -> (u64, bool) {
    let bytes = s.as_bytes();
    let len = bytes.len().min(6);
    let mut acc = 0u64;
    let mut has_nul = false;
    let mut i = 0;
    while i < len {
        let b = bytes[i];
        if b == 0 {
            has_nul = true;
        }
        acc |= u64::from(b) << (54 - i * 8);
        i += 1;
    }
    if bytes.len() > 6 {
        acc |= 1u64 << 13;
    }
    (acc, has_nul)
}

fn compute_single_node_sort_key<'a>(
    doc: &'a Doc,
    bnet: &BoundNet<'_>,
    wire_buf: &mut Vec<omnia_doc::WireId>,
) -> NodeSortKey<'a> {
    compute_node_sort_key(doc, std::slice::from_ref(bnet), &[0], None, wire_buf)
}

/// Computes an order-preserving `u64` prefix for a single non-ground net when no supply rails
/// exist (`rail_groups.is_empty()`), fitting in a 16-byte `(u64, u32)` sort tuple and avoiding
/// `NodeSortKey` construction unless two prefixes tie:
/// - `tag = 0` (labelled): `(0, min_label[0..6], min_label.len() > 6, 0)`
/// - `tag = 1` (unlabelled with pins): `(1, min_desig[0..6], min_desig.len() > 6, pin_num[0], pin_num.len() > 1)`
///   where `pin_num` is packed into bits `4..13` only when `min_desig.len() <= 6`.
/// - `tag = 2` (unlabelled pinless with no wires): `2 << 62`
/// - `tag = 3` (unlabelled pinless with wires): `(3, ay_u32, ax_u32 >> 2)` using `wire_buf`.
#[inline]
fn compute_single_net_prefix(
    doc: &Doc,
    part_info_dense: &[Option<(&omnia_doc::Part, &omnia_doc::EmbeddedPartDef)>],
    bnet: &BoundNet<'_>,
    wire_buf: &mut Vec<omnia_doc::WireId>,
) -> (u64, bool) {
    if !bnet.labels.is_empty() {
        let mut min_label: Option<&str> = None;
        for &label_id in bnet.labels {
            if let Some(label) = doc.label(label_id) {
                let text = label.text.as_ref();
                if min_label.is_none_or(|cur| text < cur) {
                    min_label = Some(text);
                }
            }
        }
        if let Some(text) = min_label {
            return pack_str6_with_more(text);
        }
    }

    if !bnet.pins.is_empty() {
        let lookup_part = |part_id: PartId| -> Option<(&str, Option<&omnia_doc::EmbeddedPartDef>)> {
            if let Some(&Some((part, def))) = part_info_dense.get(part_id.0 as usize) {
                return Some((part.designator.as_ref(), Some(def)));
            }
            let part = doc.part(part_id)?;
            let def = doc.part_def_id(part_id).and_then(|id| doc.part_def(id));
            Some((part.designator.as_ref(), def))
        };
        fn pin_num_of<'a>(
            def: Option<&'a omnia_doc::EmbeddedPartDef>,
            pin_idx: u32,
        ) -> PinNumRef<'a> {
            def.and_then(|d| d.pins.get(pin_idx as usize))
                .map_or(PinNumRef::Idx(pin_idx), |p| {
                    PinNumRef::Str(p.number.as_ref())
                })
        }

        let (min_des, min_pin_num) = if bnet.pins.len() == 1 {
            let (part_id, pin_idx) = bnet.pins[0];
            match lookup_part(part_id) {
                Some((des, def)) => (Some(des), Some(pin_num_of(def, pin_idx))),
                None => (None, None),
            }
        } else {
            let mut min_des: Option<&str> = None;
            let mut min_pin_num: Option<PinNumRef<'_>> = None;
            for &(part_id, pin_idx) in bnet.pins {
                if let Some((des, def)) = lookup_part(part_id) {
                    match min_des.map(|cur| des.cmp(cur)) {
                        Some(Ordering::Greater) => continue,
                        Some(Ordering::Equal) => {
                            let pin_num = pin_num_of(def, pin_idx);
                            if min_pin_num.is_none_or(|cur| pin_num < cur) {
                                min_pin_num = Some(pin_num);
                            }
                        }
                        None | Some(Ordering::Less) => {
                            min_des = Some(des);
                            min_pin_num = Some(pin_num_of(def, pin_idx));
                        }
                    }
                }
            }
            (min_des, min_pin_num)
        };
        if let (Some(des), Some(pin_num)) = (min_des, min_pin_num) {
            let (des_packed, mut has_nul) = pack_str6_with_more(des);
            let mut acc = (1u64 << 62) | des_packed;
            if des.len() <= 6 {
                let mut num_buf = [0u8; 10];
                let num_bytes = match pin_num {
                    PinNumRef::Str(s) => s.as_bytes(),
                    PinNumRef::Idx(idx) => PinNumRef::fmt_u32(idx, &mut num_buf).as_bytes(),
                };
                if let Some(&b0) = num_bytes.first() {
                    if b0 == 0 {
                        has_nul = true;
                    }
                    acc |= u64::from(b0) << 5;
                    if num_bytes.len() > 1 {
                        acc |= 1u64 << 4;
                    }
                }
            }
            return (acc, has_nul);
        }
    }

    let mut min_wire_geom: Option<((i32, i32), (i32, i32))> = None;
    doc.net_wires(bnet.net, wire_buf);
    for &wire_id in wire_buf.iter() {
        if let Some(wire) = doc.wire(wire_id) {
            let a = (wire.a.y, wire.a.x);
            let b = (wire.b.y, wire.b.x);
            let cand = if a <= b { (a, b) } else { (b, a) };
            if min_wire_geom.is_none_or(|cur| cand < cur) {
                min_wire_geom = Some(cand);
            }
        }
    }
    let prefix = if let Some(((ay, ax), _)) = min_wire_geom {
        let ay_u = u64::from((ay as u32) ^ 0x8000_0000);
        let ax_u = u64::from((ax as u32) ^ 0x8000_0000);
        (3u64 << 62) | (ay_u << 30) | (ax_u >> 2)
    } else {
        // `min_wire_geom == None` sorts strictly before `Some(_)` in `NodeSortKey`.
        2u64 << 62
    };
    (prefix, false)
}

/// Packs `tag` into the top byte and up to 7 bytes of `s` big-endian into the lower 56 bits.
/// Strictly monotonic with `(tag, s)` whenever those bytes contain no `\0` byte.
#[inline]
fn pack_tag_str7(tag: u8, s: &str) -> (u64, bool) {
    let bytes = s.as_bytes();
    let mut acc = u64::from(tag) << 56;
    let len = bytes.len().min(7);
    let mut has_nul = false;
    let mut i = 0;
    while i < len {
        let b = bytes[i];
        if b == 0 {
            has_nul = true;
        }
        acc |= u64::from(b) << (48 - i * 8);
        i += 1;
    }
    (acc, has_nul)
}

struct PendingDevice<'a> {
    sort_key: DeviceSortKey<'a>,
    primary_part: PartId,
    rail_index: Option<u32>,
    used_implicit_supply: bool,
    is_instrument: bool,
    expanded: ExpandedDevice,
}

#[inline]
fn sanitize_spice_byte(b: u8) -> u8 {
    match b {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' => b,
        b'+' => b'p',
        b'-' => b'm',
        _ => b'_',
    }
}

fn sanitize_spice_ident_into(raw: &str, out: &mut String) {
    for b in raw.bytes() {
        out.push(sanitize_spice_byte(b) as char);
    }
}

#[inline]
fn base_spice_name(item: &PendingDevice<'_>) -> String {
    let prefix = item.sort_key.spice_prefix;
    if item.rail_index.is_some() {
        let raw = item.sort_key.rail_folded_name.unwrap_or("rail");
        let mut out = String::with_capacity(8 + raw.len());
        out.push_str("V__rail_");
        sanitize_spice_ident_into(raw, &mut out);
        return out;
    }

    let raw_desig = item.sort_key.designator;
    let is_empty = raw_desig.is_empty();

    match &item.expanded {
        ExpandedDevice::VSource {
            synthetic_role: Some(SyntheticSourceRole::CurrentSense),
            ..
        } => {
            let mut out = String::with_capacity(9 + raw_desig.len().max(4));
            out.push_str("V__sense_");
            if is_empty {
                out.push_str("anon");
            } else {
                sanitize_spice_ident_into(raw_desig, &mut out);
            }
            out
        }
        ExpandedDevice::VSource {
            synthetic_role: Some(SyntheticSourceRole::ProbeCurrentSense(pin)),
            ..
        } => {
            let mut out = String::with_capacity(14 + raw_desig.len().max(4));
            out.push_str("V__probe_");
            if is_empty {
                out.push_str("anon");
            } else {
                sanitize_spice_ident_into(raw_desig, &mut out);
            }
            let _ = write!(out, "_p{pin}");
            out
        }
        ExpandedDevice::VSource {
            synthetic_role: Some(SyntheticSourceRole::ImplicitSupplyPos),
            ..
        } => {
            let mut out = String::with_capacity(11 + raw_desig.len().max(4));
            out.push_str("V__sup_pos_");
            if is_empty {
                out.push_str("anon");
            } else {
                sanitize_spice_ident_into(raw_desig, &mut out);
            }
            out
        }
        ExpandedDevice::VSource {
            synthetic_role: Some(SyntheticSourceRole::ImplicitSupplyNeg),
            ..
        } => {
            let mut out = String::with_capacity(11 + raw_desig.len().max(4));
            out.push_str("V__sup_neg_");
            if is_empty {
                out.push_str("anon");
            } else {
                sanitize_spice_ident_into(raw_desig, &mut out);
            }
            out
        }
        ExpandedDevice::Resistor {
            name_suffix: Some(suffix),
            ..
        } => {
            let first_matches = !is_empty
                && raw_desig
                    .as_bytes()
                    .first()
                    .is_some_and(|&b| sanitize_spice_byte(b).eq_ignore_ascii_case(&(prefix as u8)));
            let mut out = String::with_capacity(3 + raw_desig.len().max(4) + suffix.len());
            if !first_matches {
                out.push(prefix);
            }
            if is_empty {
                out.push_str("anon");
            } else {
                sanitize_spice_ident_into(raw_desig, &mut out);
            }
            out.push_str("__");
            out.push_str(suffix);
            out
        }
        _ => {
            let bytes = raw_desig.as_bytes();
            if bytes.len() >= 2
                && bytes[0].eq_ignore_ascii_case(&(prefix as u8))
                && bytes
                    .iter()
                    .all(|&b| b.is_ascii_alphanumeric() || b == b'_')
            {
                return raw_desig.to_owned();
            }
            let starts_with_prefix = bytes.len() >= 2
                && sanitize_spice_byte(bytes[0]).eq_ignore_ascii_case(&(prefix as u8));
            let mut out = String::with_capacity(1 + raw_desig.len().max(4));
            if !starts_with_prefix {
                out.push(prefix);
            }
            if is_empty {
                out.push_str("anon");
            } else {
                sanitize_spice_ident_into(raw_desig, &mut out);
            }
            out
        }
    }
}

/// Non-iterable open-addressed set of ASCII case-folded SPICE names referencing already-assigned
/// names by index, avoiding SipHash and duplicate key allocations (`SINV2`).
struct AsciiLowerNameSet {
    slots: Vec<(u32, u32)>,
    len: usize,
}

impl AsciiLowerNameSet {
    const VACANT: u32 = u32::MAX;

    fn with_capacity(capacity: usize) -> Self {
        let cap = capacity.saturating_mul(2).max(16).next_power_of_two();
        Self {
            slots: vec![(0, Self::VACANT); cap],
            len: 0,
        }
    }

    #[inline]
    fn hash_ascii_lower(s: &str) -> u32 {
        let mut h: u32 = 0;
        for &b in s.as_bytes() {
            h = (h.rotate_left(5) ^ u32::from(b.to_ascii_lowercase())).wrapping_mul(0x9e37_79b9);
        }
        h ^ (h >> 16)
    }

    fn grow(&mut self) {
        let new_cap = (self.slots.len() * 2).max(16);
        let mask = new_cap - 1;
        let mut next = vec![(0, Self::VACANT); new_cap];
        for &(hash, idx) in &self.slots {
            if idx != Self::VACANT {
                let mut pos = hash as usize & mask;
                while next[pos].1 != Self::VACANT {
                    pos = (pos + 1) & mask;
                }
                next[pos] = (hash, idx);
            }
        }
        self.slots = next;
    }

    /// Inserts `new_idx` for `candidate` iff no existing name returned by `name_at` matches
    /// case-insensitively.
    #[inline]
    fn try_insert_with<'a>(
        &mut self,
        candidate: &str,
        new_idx: u32,
        name_at: impl Fn(usize) -> &'a str,
    ) -> bool {
        if (self.len + 1).saturating_mul(3) > self.slots.len().saturating_mul(2) {
            self.grow();
        }
        let hash = Self::hash_ascii_lower(candidate);
        let mask = self.slots.len() - 1;
        let mut pos = hash as usize & mask;
        loop {
            let (slot_hash, slot_idx) = self.slots[pos];
            if slot_idx == Self::VACANT {
                self.slots[pos] = (hash, new_idx);
                self.len += 1;
                return true;
            }
            if slot_hash == hash && name_at(slot_idx as usize).eq_ignore_ascii_case(candidate) {
                return false;
            }
            pos = (pos + 1) & mask;
        }
    }
}

#[inline]
fn make_unique_spice_name_with<'a>(
    base: String,
    new_idx: u32,
    used_lower: &mut AsciiLowerNameSet,
    name_at: impl Fn(usize) -> &'a str,
) -> String {
    if used_lower.try_insert_with(&base, new_idx, &name_at) {
        return base;
    }
    let mut suffix = 2u32;
    loop {
        let candidate = format!("{base}_{suffix}");
        if used_lower.try_insert_with(&candidate, new_idx, &name_at) {
            return candidate;
        }
        suffix = suffix.saturating_add(1);
    }
}

fn dedup_parts_preserving_order(parts: &[PartId]) -> Vec<PartId> {
    let mut seen: BTreeSet<PartId> = BTreeSet::new();
    let mut out: Vec<PartId> = Vec::with_capacity(parts.len());
    for &p in parts {
        if seen.insert(p) {
            out.push(p);
        }
    }
    out
}

fn merge_unique_parts(a: &[PartId], b: &[PartId]) -> Vec<PartId> {
    let mut seen: BTreeSet<PartId> = BTreeSet::new();
    let mut out: Vec<PartId> = Vec::with_capacity(a.len() + b.len());
    for &p in a.iter().chain(b.iter()) {
        if seen.insert(p) {
            out.push(p);
        }
    }
    out
}

/// Strips inline SPICE comments (`;`, whitespace-delimited `$`, or `//` after whitespace) while
/// ignoring quoted strings, matching `omnia-doc`'s `part_def.rs` deck parser.
fn deck_code_part(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_quote = false;
    for i in 0..bytes.len() {
        let c = bytes[i];
        if c == b'"' {
            in_quote = !in_quote;
            continue;
        }
        if in_quote {
            continue;
        }
        let prev_ws = i == 0 || bytes[i - 1].is_ascii_whitespace();
        match c {
            b';' => return &line[..i],
            b'$' if prev_ws && (i + 1 == bytes.len() || bytes[i + 1].is_ascii_whitespace()) => {
                return &line[..i];
            }
            b'/' if prev_ws && bytes.get(i + 1) == Some(&b'/') => return &line[..i],
            _ => {}
        }
    }
    line
}

/// Returns `true` for ASCII whitespace characters that SPICE engines treat as token separators,
/// including vertical tab (`\x0b`, which Rust's `char::is_ascii_whitespace` omits).
fn is_spice_whitespace(c: char) -> bool {
    c.is_ascii_whitespace() || c == '\x0b'
}

/// Returns `true` for delimiter characters that terminate a leading SPICE directive or name token.
fn is_spice_head_delim(c: char) -> bool {
    is_spice_whitespace(c) || matches!(c, '(' | ')' | ',' | '=')
}

/// Returns `true` for SPICE dot directives permitted inside `.subckt ... .ends` bodies.
///
/// Using an explicit allow-list (instead of an exact-word deny-list) blocks every global-effect
/// directive and engine prefix-match form (such as `.temp\v150`, `.measX`, `.fourX`, `.saveX`,
/// `.optX`, `.pss`, `.end`, `.options`, `.ic`, `.nodeset`, `.global`, etc.).
fn is_allowed_subckt_directive(head_lower: &str) -> bool {
    matches!(
        head_lower,
        ".model" | ".subckt" | ".ends" | ".param" | ".func"
    )
}

/// Screens an embedded SPICE deck and extracts all top-level `.model <name>` and `.subckt <name>`
/// definitions:
/// - At top level (`depth == 0`), ONLY `.model` and `.subckt ... .ends` blocks are permitted
///   (refusing top-level devices, `.param`, `.end`, `.options`, `.temp`, analysis cards, etc.).
/// - Inside `.subckt ... .ends` (`depth > 0`), dot directives are restricted to an explicit
///   allow-list (`.model`, `.subckt`, `.ends`, `.param`, `.func`), refusing every other dot card
///   including global-effect directives and engine prefix-match variants.
fn extract_and_screen_deck_symbols(
    spice: &str,
    parts: &[PartId],
) -> Result<Vec<(DeckSymbolKind, String)>, LowerError> {
    let mut logical: Vec<String> = Vec::new();
    for raw in spice.split('\n') {
        let trimmed = raw.trim_start_matches(is_spice_whitespace);
        if trimmed.starts_with('*') {
            continue;
        }
        if let Some(body) = trimmed.strip_prefix('+') {
            if let Some(cur) = logical.last_mut() {
                let code = deck_code_part(body).trim_matches(is_spice_whitespace);
                if !code.is_empty() {
                    cur.push(' ');
                    cur.push_str(code);
                }
            }
            continue;
        }
        let code = deck_code_part(trimmed).trim_matches(is_spice_whitespace);
        if !code.is_empty() {
            logical.push(code.to_owned());
        }
    }

    let mut depth: usize = 0;
    let mut symbols: Vec<(DeckSymbolKind, String)> = Vec::new();
    for line in &logical {
        let head = line.split(is_spice_head_delim).next().unwrap_or_default();
        if head.is_empty() {
            // Non-empty logical line beginning with `(`, `,`, or `=`: fail closed.
            return Err(LowerError::DisallowedDeckCard {
                card: line.to_owned(),
                parts: dedup_parts_preserving_order(parts),
            });
        }
        let head_lower = head.to_ascii_lowercase();
        let rest = line[head.len()..].trim_start_matches(is_spice_head_delim);

        if head_lower == ".subckt" {
            let name = rest.split(is_spice_head_delim).next().unwrap_or_default();
            if name.is_empty() {
                return Err(LowerError::DisallowedDeckCard {
                    card: line.to_owned(),
                    parts: dedup_parts_preserving_order(parts),
                });
            }
            if depth == 0 {
                symbols.push((DeckSymbolKind::Subckt, name.to_owned()));
            }
            depth = depth.saturating_add(1);
        } else if head_lower == ".ends" {
            if depth == 0 {
                return Err(LowerError::DisallowedDeckCard {
                    card: head.to_owned(),
                    parts: dedup_parts_preserving_order(parts),
                });
            }
            depth -= 1;
        } else if head_lower == ".model" {
            let name = rest.split(is_spice_head_delim).next().unwrap_or_default();
            if name.is_empty() {
                return Err(LowerError::DisallowedDeckCard {
                    card: line.to_owned(),
                    parts: dedup_parts_preserving_order(parts),
                });
            }
            if depth == 0 {
                symbols.push((DeckSymbolKind::Model, name.to_owned()));
            }
        } else if depth == 0 || (head.starts_with('.') && !is_allowed_subckt_directive(&head_lower))
        {
            // Outside `.subckt ... .ends`, only `.model` and `.subckt` definitions are permitted.
            // Inside `.subckt ... .ends`, only allow-listed dot directives are permitted.
            return Err(LowerError::DisallowedDeckCard {
                card: head.to_owned(),
                parts: dedup_parts_preserving_order(parts),
            });
        }
    }

    if depth != 0 {
        return Err(LowerError::DisallowedDeckCard {
            card: ".subckt".to_owned(),
            parts: dedup_parts_preserving_order(parts),
        });
    }

    Ok(symbols)
}

/// Screens embedded SPICE decks for disallowed cards/directives and refuses top-level `.model` /
/// `.subckt` symbol clashes across distinct embedded decks or against synthesized switch models
/// (ASCII case-insensitively per SPICE).
fn check_spice_deck_symbol_clashes(
    decks: &[EmbeddedDeck],
    deck_parts: &[Vec<PartId>],
    switch_models: &[SwitchModel],
    switch_model_parts: &BTreeMap<String, Vec<PartId>>,
) -> Result<(), LowerError> {
    let mut defined: BTreeMap<(DeckSymbolKind, String), (usize, String)> = BTreeMap::new();

    for (deck_idx, deck) in decks.iter().enumerate() {
        let symbols = extract_and_screen_deck_symbols(&deck.spice, &deck_parts[deck_idx])?;
        for (kind, name) in symbols {
            let folded = name.to_ascii_lowercase();
            if let Some(&(first_deck_idx, _)) = defined.get(&(kind, folded.clone())) {
                if first_deck_idx != deck_idx {
                    let parts =
                        merge_unique_parts(&deck_parts[first_deck_idx], &deck_parts[deck_idx]);
                    return Err(LowerError::ConflictingSpiceDefinition { kind, name, parts });
                }
            } else {
                defined.insert((kind, folded), (deck_idx, name));
            }
        }
    }

    for sw in switch_models {
        let folded = sw.name.to_ascii_lowercase();
        if let Some(&(deck_idx, _)) = defined.get(&(DeckSymbolKind::Model, folded.clone())) {
            let sw_parts = switch_model_parts
                .get(&folded)
                .map_or(&[][..], Vec::as_slice);
            let parts = merge_unique_parts(&deck_parts[deck_idx], sw_parts);
            return Err(LowerError::ConflictingSpiceDefinition {
                kind: DeckSymbolKind::Model,
                name: sw.name.clone(),
                parts,
            });
        }
    }

    Ok(())
}

fn lower_analysis(
    lineage: DocLineage,
    revision: u64,
    analysis: &Analysis,
    devices: &[Device],
    primary_source_by_part: &BTreeMap<u32, (DeviceIdx, bool)>,
) -> Result<LoweredAnalysis, LowerError> {
    match *analysis {
        Analysis::Op => Ok(LoweredAnalysis::new(
            lineage,
            revision,
            LoweredAnalysisKind::Op,
        )),
        Analysis::Tran {
            step_s,
            stop_s,
            start_s,
            max_step_s,
            uic,
        } => {
            let step_s = FiniteF64::new(step_s)
                .ok()
                .filter(|v| v.get() > 0.0)
                .ok_or_else(|| LowerError::InvalidAnalysis {
                    reason: format!("TRAN step_s must be finite and > 0, got {step_s}"),
                })?;
            let stop_s = FiniteF64::new(stop_s)
                .ok()
                .filter(|v| v.get() > 0.0)
                .ok_or_else(|| LowerError::InvalidAnalysis {
                    reason: format!("TRAN stop_s must be finite and > 0, got {stop_s}"),
                })?;
            let start_s = FiniteF64::new(start_s)
                .ok()
                .filter(|v| v.get() >= 0.0 && v.get() < stop_s.get())
                .ok_or_else(|| LowerError::InvalidAnalysis {
                    reason: format!(
                        "TRAN start_s must be finite with 0 <= start_s < stop_s, got {start_s} (stop={})",
                        stop_s.get()
                    ),
                })?;
            let max_step_s = match max_step_s {
                Some(m) => Some(
                    FiniteF64::new(m)
                        .ok()
                        .filter(|v| v.get() > 0.0)
                        .ok_or_else(|| LowerError::InvalidAnalysis {
                            reason: format!("TRAN max_step_s must be finite and > 0, got {m}"),
                        })?,
                ),
                None => None,
            };
            Ok(LoweredAnalysis::new(
                lineage,
                revision,
                LoweredAnalysisKind::Tran {
                    step_s,
                    stop_s,
                    start_s,
                    max_step_s,
                    uic,
                },
            ))
        }
        Analysis::Ac {
            sweep,
            points,
            f_start_hz,
            f_stop_hz,
        } => {
            if points == 0 {
                return Err(LowerError::InvalidAnalysis {
                    reason: "AC sweep points must be >= 1".into(),
                });
            }
            let f_start_hz = FiniteF64::new(f_start_hz)
                .ok()
                .filter(|v| v.get() > 0.0)
                .ok_or_else(|| LowerError::InvalidAnalysis {
                    reason: format!("AC f_start_hz must be finite and > 0, got {f_start_hz}"),
                })?;
            let f_stop_hz = FiniteF64::new(f_stop_hz)
                .ok()
                .filter(|v| v.get() >= f_start_hz.get())
                .ok_or_else(|| LowerError::InvalidAnalysis {
                    reason: format!(
                        "AC f_stop_hz must be finite and >= f_start_hz, got {f_stop_hz} (start={})",
                        f_start_hz.get()
                    ),
                })?;
            Ok(LoweredAnalysis::new(
                lineage,
                revision,
                LoweredAnalysisKind::Ac {
                    sweep,
                    points,
                    f_start_hz,
                    f_stop_hz,
                },
            ))
        }
        Analysis::Dc {
            source,
            start,
            stop,
            step,
        } => {
            let start = FiniteF64::new(start).map_err(|_| LowerError::InvalidAnalysis {
                reason: format!("DC sweep start must be finite, got {start}"),
            })?;
            let stop = FiniteF64::new(stop).map_err(|_| LowerError::InvalidAnalysis {
                reason: format!("DC sweep stop must be finite, got {stop}"),
            })?;
            let step = FiniteF64::new(step)
                .ok()
                .filter(|v| v.get() != 0.0)
                .ok_or_else(|| LowerError::InvalidAnalysis {
                    reason: format!("DC sweep step must be finite and != 0, got {step}"),
                })?;
            let span = stop.get() - start.get();
            if (span > 0.0 && step.get() < 0.0) || (span < 0.0 && step.get() > 0.0) {
                return Err(LowerError::InvalidAnalysis {
                    reason: format!(
                        "DC sweep step ({}) sign must match direction from {} to {}",
                        step.get(),
                        start.get(),
                        stop.get()
                    ),
                });
            }
            let &(source_device, _) = primary_source_by_part.get(&source.0).ok_or_else(|| {
                LowerError::InvalidAnalysis {
                    reason: format!(
                        "DC sweep source part:{} is not an independent voltage or current source",
                        source.0
                    ),
                }
            })?;
            let source_name = devices[source_device.index()].spice_name.clone();
            Ok(LoweredAnalysis::new(
                lineage,
                revision,
                LoweredAnalysisKind::Dc {
                    source_part: source,
                    source_device,
                    source_name,
                    start,
                    stop,
                    step,
                },
            ))
        }
    }
}

struct ProbeLookupIndex {
    exact_labels: BTreeMap<String, BTreeSet<NodeId>>,
    exact_rails: BTreeMap<String, BTreeSet<NodeId>>,
    folded_rails: BTreeMap<String, BTreeSet<NodeId>>,
}

impl ProbeLookupIndex {
    fn build(
        doc: &Doc,
        bindings: &Bindings<'_>,
        rails: &[ValidatedRailGroup],
        source_map: &SourceMap,
    ) -> Self {
        let mut exact_labels: BTreeMap<String, BTreeSet<NodeId>> = BTreeMap::new();
        for bnet in bindings.nets() {
            if let Some(node) = source_map.node_of_net(bnet.net) {
                for &label_id in bnet.labels {
                    if let Some(label) = doc.label(label_id) {
                        exact_labels
                            .entry(label.text.to_string())
                            .or_default()
                            .insert(node);
                    }
                }
            }
        }

        let mut exact_rails: BTreeMap<String, BTreeSet<NodeId>> = BTreeMap::new();
        let mut folded_rails: BTreeMap<String, BTreeSet<NodeId>> = BTreeMap::new();
        for rail in rails {
            let net_id = rail.members[0].net_id;
            if let Some(node) = source_map.node_of_net(net_id) {
                folded_rails
                    .entry(rail.folded_name.clone())
                    .or_default()
                    .insert(node);
                for member in &rail.members {
                    exact_rails
                        .entry(member.display_name.to_string())
                        .or_default()
                        .insert(node);
                }
            }
        }

        Self {
            exact_labels,
            exact_rails,
            folded_rails,
        }
    }

    fn resolve_net_name(&self, probe: &str, name: &str) -> Result<NodeId, LowerError> {
        if name == "0" {
            return Ok(NodeId::GROUND);
        }
        let pick_unique = |set: &BTreeSet<NodeId>| -> Result<NodeId, LowerError> {
            if set.len() == 1 {
                Ok(*set.iter().next().expect("set has 1 element"))
            } else {
                Err(LowerError::InvalidProbe {
                    probe: probe.to_owned(),
                    reason: format!("net name `{name}` matches multiple solver nodes"),
                })
            }
        };
        if let Some(set) = self.exact_labels.get(name) {
            return pick_unique(set);
        }
        if let Some(set) = self.exact_rails.get(name) {
            return pick_unique(set);
        }
        let folded = fold_ascii_name(name);
        if let Some(set) = self.folded_rails.get(&folded) {
            return pick_unique(set);
        }
        Err(LowerError::InvalidProbe {
            probe: probe.to_owned(),
            reason: format!("net `{name}` does not exist in the circuit"),
        })
    }
}

pub(crate) enum PinCurrentTargetFault {
    MissingPart,
    OutOfRangePin {
        target_desc: String,
        pin_count: usize,
    },
    NotProbeableComponent {
        target_desc: String,
    },
    UnwiredPin {
        target_desc: String,
    },
}

impl PinCurrentTargetFault {
    pub(crate) fn requested_target(&self, part: PartId, pin: u32) -> String {
        match self {
            Self::MissingPart => format!("part:{}:pin {pin}", part.0),
            Self::OutOfRangePin { target_desc, .. }
            | Self::NotProbeableComponent { target_desc }
            | Self::UnwiredPin { target_desc } => format!("{target_desc}:pin {pin}"),
        }
    }

    pub(crate) fn lower_reason(&self, part: PartId, pin: u32) -> String {
        match self {
            Self::MissingPart => format!("part:{} does not exist in the circuit", part.0),
            Self::OutOfRangePin {
                target_desc,
                pin_count,
            } => format!("pin {pin} is out of range for `{target_desc}` (pin count {pin_count})"),
            Self::NotProbeableComponent { target_desc } => {
                format!("`{target_desc}` pin {pin} is not a current-probeable component terminal")
            }
            Self::UnwiredPin { target_desc } => {
                format!("`{target_desc}` pin {pin} is unwired")
            }
        }
    }

    pub(crate) fn erc_message_and_hint(
        &self,
        probe_name: &str,
        part: PartId,
        pin: u32,
    ) -> (String, String) {
        match self {
            Self::MissingPart => (
                format!(
                    "Probe \"{probe_name}\" targets missing part:{} pin {pin}",
                    part.0
                ),
                "Target a wired pin of a modelled component.".to_owned(),
            ),
            Self::OutOfRangePin {
                target_desc,
                pin_count,
            } => (
                format!(
                    "Probe \"{probe_name}\" targets out-of-range pin {pin} on \"{target_desc}\" (pin count {pin_count})"
                ),
                "Choose a valid pin index on the target component.".to_owned(),
            ),
            Self::NotProbeableComponent { target_desc } => (
                format!(
                    "Probe \"{probe_name}\" targets \"{target_desc}\" pin {pin} which is not a current-probeable component terminal"
                ),
                "Pin current probes require a modelled component terminal.".to_owned(),
            ),
            Self::UnwiredPin { target_desc } => (
                format!("Probe \"{probe_name}\" targets unwired pin {pin} on \"{target_desc}\""),
                "Connect the pin to a circuit net before probing its current.".to_owned(),
            ),
        }
    }
}

pub(crate) fn validate_pin_current_target<'a>(
    doc: &'a Doc,
    symbols: &SymbolLibrary,
    bindings: &Bindings<'a>,
    total_ground_pins: usize,
    part: PartId,
    pin: u32,
) -> Result<
    (
        &'a omnia_doc::Part,
        &'a omnia_doc::EmbeddedPartDef,
        BoundNet<'a>,
    ),
    PinCurrentTargetFault,
> {
    let Some(p) = doc.part(part) else {
        return Err(PinCurrentTargetFault::MissingPart);
    };
    let target_desc = if !p.designator.bytes().all(|b| b == b' ' || b == b'\t') {
        p.designator.to_string()
    } else {
        format!("part:{}", part.0)
    };
    let pins = doc.pins(part);
    let def = doc.part_def_id(part).and_then(|id| doc.part_def(id));
    if pins.is_none_or(|ps| (pin as usize) >= ps.len()) {
        return Err(PinCurrentTargetFault::OutOfRangePin {
            target_desc,
            pin_count: pins.map_or(0, <[Pt]>::len),
        });
    }
    if let Some(d) = def
        && (pin as usize) >= d.pins.len()
    {
        return Err(PinCurrentTargetFault::OutOfRangePin {
            target_desc,
            pin_count: d.pins.len(),
        });
    }
    let Some(sym) = symbols.try_get(p.symbol) else {
        return Err(PinCurrentTargetFault::NotProbeableComponent { target_desc });
    };
    if sym.class != SymbolClass::Component {
        return Err(PinCurrentTargetFault::NotProbeableComponent { target_desc });
    }
    let Some(def) = def else {
        return Err(PinCurrentTargetFault::NotProbeableComponent { target_desc });
    };
    if matches!(
        def.sim,
        EmbeddedSimBinding::None
            | EmbeddedSimBinding::Primitive {
                kind: omnia_doc::PrimitiveKind::Ground | omnia_doc::PrimitiveKind::Rail,
                ..
            }
    ) {
        return Err(PinCurrentTargetFault::NotProbeableComponent { target_desc });
    }
    let Ok(pin_u16) = u16::try_from(pin) else {
        return Err(PinCurrentTargetFault::NotProbeableComponent { target_desc });
    };
    if !def.sim.terminals().contains(&pin_u16) {
        return Err(PinCurrentTargetFault::NotProbeableComponent { target_desc });
    }
    let Some(bnet) = bindings.net_of_pin(part, pin) else {
        return Err(PinCurrentTargetFault::UnwiredPin { target_desc });
    };
    let is_wired = bnet.pins.len() > 1 || (bnet.is_ground_reference() && total_ground_pins > 1);
    if !is_wired {
        return Err(PinCurrentTargetFault::UnwiredPin { target_desc });
    }
    Ok((p, def, bnet))
}

fn resolve_probes(
    probes: &[ProbeSpec],
    index: &ProbeLookupIndex,
    source_map: &SourceMap,
    devices: &[Device],
    primary_source_by_part: &BTreeMap<u32, (DeviceIdx, bool)>,
    sense_source_by_part: &BTreeMap<u32, String>,
    pin_sense_devices: &[((PartId, u32), DeviceIdx)],
) -> Result<Vec<ResolvedProbe>, LowerError> {
    let mut seen_names: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::with_capacity(probes.len());

    for probe in probes {
        if probe.name.trim().is_empty() {
            return Err(LowerError::InvalidProbe {
                probe: probe.name.clone(),
                reason: "probe name must not be empty".into(),
            });
        }
        if !seen_names.insert(probe.name.to_ascii_lowercase()) {
            return Err(LowerError::InvalidProbe {
                probe: probe.name.clone(),
                reason: "duplicate probe name".into(),
            });
        }

        let target = match &probe.target {
            ProbeTarget::NetVoltage { net } => {
                ResolvedProbeTarget::NodeVoltage(index.resolve_net_name(&probe.name, net)?)
            }
            ProbeTarget::DiffVoltage { pos, neg } => ResolvedProbeTarget::DiffVoltage {
                pos: index.resolve_net_name(&probe.name, pos)?,
                neg: index.resolve_net_name(&probe.name, neg)?,
            },
            ProbeTarget::NetIdVoltage { net } => {
                let node =
                    source_map
                        .node_of_net(*net)
                        .ok_or_else(|| LowerError::InvalidProbe {
                            probe: probe.name.clone(),
                            reason: format!("NetId({}) does not exist in the circuit", net.0),
                        })?;
                ResolvedProbeTarget::NodeVoltage(node)
            }
            ProbeTarget::DiffNetIdVoltage { pos, neg } => {
                let resolve_opt =
                    |opt: Option<NetId>| -> Result<NodeId, LowerError> {
                        match opt {
                            Some(net) => source_map.node_of_net(net).ok_or_else(|| {
                                LowerError::InvalidProbe {
                                    probe: probe.name.clone(),
                                    reason: format!(
                                        "NetId({}) does not exist in the circuit",
                                        net.0
                                    ),
                                }
                            }),
                            None => Ok(NodeId::GROUND),
                        }
                    };
                ResolvedProbeTarget::DiffVoltage {
                    pos: resolve_opt(*pos)?,
                    neg: resolve_opt(*neg)?,
                }
            }
            ProbeTarget::BranchCurrent { part } => {
                if let Some(&(dev_idx, is_vsource)) = primary_source_by_part.get(&part.0)
                    && is_vsource
                {
                    ResolvedProbeTarget::BranchCurrent {
                        device: dev_idx,
                        spice_name: devices[dev_idx.index()].spice_name.clone(),
                        negated: false,
                    }
                } else if let Some(sense_name) = sense_source_by_part.get(&part.0) {
                    let dev_idx = source_map
                        .devices_of_part(*part)
                        .iter()
                        .copied()
                        .find(|idx| devices[idx.index()].spice_name == *sense_name)
                        .ok_or_else(|| LowerError::InvalidProbe {
                            probe: probe.name.clone(),
                            reason: format!("part:{} sense source missing", part.0),
                        })?;
                    ResolvedProbeTarget::BranchCurrent {
                        device: dev_idx,
                        spice_name: sense_name.clone(),
                        negated: false,
                    }
                } else {
                    return Err(LowerError::InvalidProbe {
                        probe: probe.name.clone(),
                        reason: format!(
                            "part:{} does not lower to a current-observable voltage source",
                            part.0
                        ),
                    });
                }
            }
            ProbeTarget::PinCurrent {
                part,
                pin,
                reversed,
            } => {
                let dev_idx = pin_sense_devices
                    .binary_search_by_key(&(*part, *pin), |&(key, _)| key)
                    .ok()
                    .map(|i| pin_sense_devices[i].1)
                    .ok_or_else(|| LowerError::InvalidProbe {
                        probe: probe.name.clone(),
                        reason: format!("part:{} pin {pin} sense source was not lowered", part.0),
                    })?;
                ResolvedProbeTarget::BranchCurrent {
                    device: dev_idx,
                    spice_name: devices[dev_idx.index()].spice_name.clone(),
                    negated: *reversed,
                }
            }
        };

        out.push(ResolvedProbe {
            name: probe.name.clone(),
            target,
        });
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sinv2_pack_str7_prefix_helpers_are_monotonic_and_flag_nul() {
        let samples = [
            "",
            "1",
            "10",
            "2",
            "R1",
            "R10",
            "R123456",
            "R1234567",
            "R12345678",
            "U1",
            "U10000",
        ];
        for &a in &samples {
            let (pa, na) = pack_str6_with_more(a);
            let (ta, tna) = pack_tag_str7(b'R', a);
            assert!(!na && !tna);
            for &b in &samples {
                let (pb, nb) = pack_str6_with_more(b);
                let (tb, tnb) = pack_tag_str7(b'R', b);
                assert!(!nb && !tnb);
                if pa != pb {
                    assert_eq!(pa.cmp(&pb), a.cmp(b), "pack_str6_with_more {a:?} vs {b:?}");
                }
                if ta != tb {
                    assert_eq!(ta.cmp(&tb), a.cmp(b), "pack_tag_str7 {a:?} vs {b:?}");
                }
            }
        }
        assert!(pack_str6_with_more("R1\x002").1);
        assert!(pack_tag_str7(b'R', "R1\x002").1);
    }

    #[test]
    fn ascii_lower_name_set_deduplicates_case_insensitively_across_growth() {
        let mut set = AsciiLowerNameSet::with_capacity(2);
        let mut names: Vec<String> = Vec::new();
        for i in 0..40 {
            let base = format!("R{}", i % 10);
            let unique = make_unique_spice_name_with(base, names.len() as u32, &mut set, |idx| {
                names[idx].as_str()
            });
            names.push(unique);
        }
        let dup =
            make_unique_spice_name_with("r0".to_owned(), names.len() as u32, &mut set, |idx| {
                names[idx].as_str()
            });
        assert_eq!(dup, "r0_5");
        let lower_set: BTreeSet<String> = names.iter().map(|s| s.to_ascii_lowercase()).collect();
        assert_eq!(lower_set.len(), names.len());
    }

    #[test]
    fn base_spice_name_checks_sanitized_prefix_for_dash_mosfet() {
        let item = PendingDevice {
            sort_key: DeviceSortKey {
                spice_prefix: 'M',
                designator: "-1",
                world_y: 0,
                world_x: 0,
                rail_folded_name: None,
                symbol_raw: 0,
                value: "",
                orient_raw: 0,
                part_id_raw: 1,
                sub_index: 0,
            },
            primary_part: PartId(1),
            rail_index: None,
            used_implicit_supply: false,
            is_instrument: false,
            expanded: ExpandedDevice::ModelInstance {
                spice_prefix: 'M',
                nodes: Vec::new(),
                model_name: Arc::from("NMOS"),
                spice_deck: Arc::from(""),
            },
        };
        assert_eq!(base_spice_name(&item), "m1");
    }
}
