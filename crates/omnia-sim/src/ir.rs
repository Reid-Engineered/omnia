//! Canonical circuit intermediate representation (`CircuitIr`), solver identity types (`NodeId`,
//! `DeviceIdx`), and complete many-to-many [`SourceMap`] (`S1.2`, `SD7`, `SD10`, `CD18`,
//! `CK1`, `SK10`, `SK12`, `SINV2`, `SINV12`, `XD4`).

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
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
    AcSweep, Analysis, EmitError, MAX_DEVICES, MAX_NODES, MAX_PROBES, ProbeSpec, ProbeTarget,
    SolverOptions, StaleBindings,
    binding::{
        ExpandedDevice, PartExpansion, SourceSpec, SyntheticSourceRole, expand_component_part,
        fold_ascii_name, required_real,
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
    /// `CCCS`/`CCVS`.
    CurrentSense,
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
    },
}

/// One resolved probe channel in [`CircuitIr`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProbe {
    pub name: String,
    pub target: ResolvedProbeTarget,
}

/// Complete many-to-many mapping between solver entities (`NodeId`, `DeviceIdx`) and schematic
/// entities (`NetId`, `PartId`) (`SD7`, `XD4`, `SINV12`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceMap {
    node_nets: Vec<SmallVec<[NetId; 1]>>,
    net_node: BTreeMap<NetId, NodeId>,
    part_devices: BTreeMap<u32, Vec<DeviceIdx>>,
    device_part: Vec<PartId>,
    device_parts: Vec<SmallVec<[PartId; 1]>>,
}

impl SourceMap {
    /// Total solver node count including [`NodeId::GROUND`] (`0`).
    #[inline]
    pub fn node_count(&self) -> usize {
        self.node_nets.len()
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
        self.node_nets
            .get(node.index())
            .map_or(&[], SmallVec::as_slice)
    }

    /// The solver [`NodeId`] that schematic `net` lowered to.
    #[inline]
    pub fn node_of_net(&self, net: NetId) -> Option<NodeId> {
        self.net_node.get(&net).copied()
    }

    /// Iterates every `(NetId, NodeId)` mapping in ascending `NetId` order.
    pub fn net_mappings(&self) -> impl ExactSizeIterator<Item = (NetId, NodeId)> + '_ {
        self.net_node.iter().map(|(&net, &node)| (net, node))
    }

    /// All lowered [`DeviceIdx`]s owned by schematic `part` (empty for unmodelled, ground, or
    /// mechanical parts; multiple for potentiometers, CCCS/CCVS, or implicit-supply op-amps;
    /// shared for multi-part supply rails).
    #[inline]
    pub fn devices_of_part(&self, part: PartId) -> &[DeviceIdx] {
        self.part_devices.get(&part.0).map_or(&[], Vec::as_slice)
    }

    /// Iterates every mapped `(PartId, &[DeviceIdx])` in ascending `PartId` order.
    pub fn part_mappings(&self) -> impl ExactSizeIterator<Item = (PartId, &[DeviceIdx])> + '_ {
        self.part_devices
            .iter()
            .map(|(&raw, devs)| (PartId(raw), devs.as_slice()))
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
        self.device_parts
            .get(device.index())
            .map_or(&[], SmallVec::as_slice)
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
    implicit_supply_parts: Vec<PartId>,
}

impl CircuitIr {
    /// Lowers `doc` and its state-matched `bindings` into a deterministic [`CircuitIr`] and
    /// complete many-to-many [`SourceMap`] (`SD7`, `CD18`, `SINV2`, `SINV12`).
    pub fn lower(
        doc: &Doc,
        bindings: &Bindings<'_>,
        analysis: &Analysis,
        probes: &[ProbeSpec],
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

        // Collect all live nets in CD18 order from bindings.
        let bound_nets: Vec<BoundNet<'_>> = bindings.nets().collect();
        let net_count = bound_nets.len();
        let mut net_id_to_idx: BTreeMap<NetId, usize> = BTreeMap::new();
        for (idx, bnet) in bound_nets.iter().enumerate() {
            net_id_to_idx.insert(bnet.net, idx);
        }

        let mut uf = NetUnionFind::new(net_count);
        let mut first_ground_idx: Option<usize> = None;
        for (idx, bnet) in bound_nets.iter().enumerate() {
            if bnet.is_ground_reference() {
                uf.mark_ground(idx);
                if let Some(g0) = first_ground_idx {
                    uf.union(g0, idx);
                } else {
                    first_ground_idx = Some(idx);
                }
            }
        }

        // Partition live parts into rails vs components, validating symbol classes and bindings.
        let mut rail_groups: BTreeMap<String, RailGroup> = BTreeMap::new();
        let mut component_parts: Vec<PartId> = Vec::new();
        let mut wire_buf: Vec<omnia_doc::WireId> = Vec::new();

        for (part_id, part) in doc.parts() {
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

            // SD10 instruments contribute input loads independently of the SPICE binding.
            if sym.class == SymbolClass::Instrument {
                component_parts.push(part_id);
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
                    let net_idx =
                        *net_id_to_idx
                            .get(&bnet.net)
                            .ok_or(LowerError::MissingPinBinding {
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
                            net_idx,
                            dc,
                            display_name: Arc::clone(&part.value),
                            sort_key: part_content_sort_key(part_id, part),
                        });
                }
                EmbeddedSimBinding::Primitive { .. }
                | EmbeddedSimBinding::Model { .. }
                | EmbeddedSimBinding::Subckt { .. } => {
                    component_parts.push(part_id);
                }
            }
        }

        // Validate every rail group (ERC010) and union nets sharing a folded rail name (SD10).
        let mut validated_rails: Vec<ValidatedRailGroup> = Vec::with_capacity(rail_groups.len());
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

        // Refuse rails shorted to reference ground or distinct rail names shorted onto one solver
        // node (SD10 / ERC004), rather than emitting shorted or parallel ideal voltage sources.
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
            // Order deterministically by the lowest folded rail name in each conflicting group.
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

        // Group nets by equivalence-class root, separating ground (NodeId::GROUND) from non-ground.
        let mut ground_nets: SmallVec<[NetId; 1]> = SmallVec::new();
        let mut non_ground_groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (idx, bnet) in bound_nets.iter().enumerate() {
            let root = uf.find(idx);
            if uf.is_ground(root) {
                ground_nets.push(bnet.net);
            } else {
                non_ground_groups.entry(root).or_default().push(idx);
            }
        }

        // Each non-ground root has at most one rail group after the conflict check above.
        let mut root_rail_names: BTreeMap<usize, String> = BTreeMap::new();
        for (root, groups) in &rails_by_root {
            root_rail_names.insert(*root, groups[0].folded_name.clone());
        }

        // Check SK12 node limit (total nodes including ground node 0).
        let total_nodes = 1 + non_ground_groups.len();
        if total_nodes > MAX_NODES {
            return Err(LowerError::LimitExceeded {
                kind: "nodes",
                count: total_nodes,
                max: MAX_NODES,
            });
        }

        // Sort non-ground equivalence classes deterministically (SD7, SINV2).
        let mut sorted_non_ground: Vec<(NodeSortKey, Vec<usize>)> =
            Vec::with_capacity(non_ground_groups.len());
        for (root, net_indices) in non_ground_groups {
            let sort_key = compute_node_sort_key(
                doc,
                &bound_nets,
                &net_indices,
                root_rail_names.get(&root).map(String::as_str),
                &mut wire_buf,
            );
            sorted_non_ground.push((sort_key, net_indices));
        }
        sorted_non_ground.sort_by(|(ka, _), (kb, _)| ka.cmp(kb));

        // Assign solver NodeIds and populate net <-> node SourceMap tables.
        let mut node_nets: Vec<SmallVec<[NetId; 1]>> = Vec::with_capacity(total_nodes);
        let mut net_node: BTreeMap<NetId, NodeId> = BTreeMap::new();
        for &net_id in &ground_nets {
            net_node.insert(net_id, NodeId::GROUND);
        }
        node_nets.push(ground_nets);

        for (offset, (_, net_indices)) in sorted_non_ground.into_iter().enumerate() {
            let node_id = NodeId::new((offset + 1) as u32);
            let mut nets: SmallVec<[NetId; 1]> = SmallVec::with_capacity(net_indices.len());
            for net_idx in net_indices {
                let net_id = bound_nets[net_idx].net;
                nets.push(net_id);
                net_node.insert(net_id, node_id);
            }
            node_nets.push(nets);
        }

        // Build pending devices from all component parts and rail groups.
        let mut pending: Vec<PendingDevice> = Vec::new();
        let mut implicit_supply_set: BTreeSet<u32> = BTreeSet::new();

        for part_id in component_parts {
            let part = doc
                .part(part_id)
                .expect("part_id collected from live doc.parts()");
            let def_id = doc
                .part_def_id(part_id)
                .expect("part_def_id verified above");
            let def = doc.part_def(def_id).expect("part_def verified above");

            let node_for_pin = |pin_idx| {
                bindings
                    .net_of_pin(part_id, pin_idx)
                    .and_then(|net| net_node.get(&net.net).copied())
                    .ok_or(LowerError::MissingPinBinding {
                        part: part_id,
                        pin: pin_idx,
                    })
            };

            let expansion = if symbols.get(part.symbol).class == SymbolClass::Instrument {
                let mut devices = Vec::new();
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
            } else {
                // Resolve terminal nodes strictly in embedded terminals order (PD5).
                let terminal_nodes = def
                    .sim
                    .terminals()
                    .iter()
                    .map(|&pin| node_for_pin(u32::from(pin)))
                    .collect::<Result<Vec<_>, _>>()?;
                expand_component_part(doc, bindings, part_id, def, &terminal_nodes)?
            };
            if expansion.used_implicit_supply {
                implicit_supply_set.insert(part_id.0);
            }
            for (sub_index, expanded) in expansion.devices {
                let spice_prefix = expanded.spice_prefix();
                let mut owners = SmallVec::new();
                owners.push(part_id);
                pending.push(PendingDevice {
                    sort_key: DeviceSortKey {
                        spice_prefix,
                        designator: Arc::clone(&part.designator),
                        world_y: part.at.y,
                        world_x: part.at.x,
                        rail_folded_name: None,
                        symbol_raw: part.symbol.raw(),
                        value: Arc::clone(&part.value),
                        orient_raw: part.orient.to_raw(),
                        part_id_raw: part_id.0,
                        sub_index,
                    },
                    primary_part: part_id,
                    owners,
                    designator: Arc::clone(&part.designator),
                    rail_folded_name: None,
                    is_rail: false,
                    expanded,
                });
            }
        }

        // Synthesize one ideal DC voltage source per rail group (SD10).
        for rail in &validated_rails {
            let rep = &rail.members[0];
            let rep_part = doc
                .part(rep.part_id)
                .expect("rail representative part is live");
            let rail_net_id = bound_nets[rep.net_idx].net;
            let rail_node = net_node[&rail_net_id];
            let owners: SmallVec<[PartId; 1]> = rail.members.iter().map(|m| m.part_id).collect();

            pending.push(PendingDevice {
                sort_key: DeviceSortKey {
                    spice_prefix: 'V',
                    designator: Arc::clone(&rep_part.designator),
                    world_y: rep_part.at.y,
                    world_x: rep_part.at.x,
                    rail_folded_name: Some(rail.folded_name.clone()),
                    symbol_raw: rep_part.symbol.raw(),
                    value: Arc::clone(&rep_part.value),
                    orient_raw: rep_part.orient.to_raw(),
                    part_id_raw: rep.part_id.0,
                    sub_index: 0,
                },
                primary_part: rep.part_id,
                owners,
                designator: Arc::clone(&rep_part.designator),
                rail_folded_name: Some(rail.folded_name.clone()),
                is_rail: true,
                expanded: ExpandedDevice::VSource {
                    pos: rail_node,
                    neg: NodeId::GROUND,
                    spec: SourceSpec::pure_dc(rail.dc),
                    synthetic_role: None,
                },
            });
        }

        if pending.len() > MAX_DEVICES {
            return Err(LowerError::LimitExceeded {
                kind: "devices",
                count: pending.len(),
                max: MAX_DEVICES,
            });
        }

        // Sort devices deterministically (SD7, SINV2).
        pending.sort_by(|a, b| a.sort_key.cmp(&b.sort_key));

        // Pass 1: assign unique, deterministic, insertion-order-independent SPICE element names
        // and record sense-source names for CCCS/CCVS.
        let mut used_names: BTreeSet<String> = BTreeSet::new();
        let mut assigned_names: Vec<String> = Vec::with_capacity(pending.len());
        let mut sense_source_by_part: BTreeMap<u32, String> = BTreeMap::new();

        for item in &pending {
            let base = base_spice_name(item);
            let final_name = make_unique_spice_name(&base, &mut used_names);
            if matches!(
                item.expanded,
                ExpandedDevice::VSource {
                    synthetic_role: Some(SyntheticSourceRole::CurrentSense),
                    ..
                }
            ) {
                sense_source_by_part.insert(item.primary_part.0, final_name.clone());
            }
            assigned_names.push(final_name);
        }

        // Pass 2: finalize `Device`s, deduplicate embedded decks and switch models in canonical
        // device order, and build `SourceMap`.
        let mut devices: Vec<Device> = Vec::with_capacity(pending.len());
        let mut decks: Vec<EmbeddedDeck> = Vec::new();
        let mut deck_index_by_text: BTreeMap<Arc<str>, usize> = BTreeMap::new();
        let mut deck_parts: Vec<Vec<PartId>> = Vec::new();
        let mut switch_models: Vec<SwitchModel> = Vec::new();
        let mut switch_model_by_params: BTreeMap<SwitchParams, String> = BTreeMap::new();
        let mut switch_model_parts: BTreeMap<String, Vec<PartId>> = BTreeMap::new();

        let mut part_devices: BTreeMap<u32, Vec<DeviceIdx>> = BTreeMap::new();
        let mut device_part: Vec<PartId> = Vec::with_capacity(pending.len());
        let mut device_parts: Vec<SmallVec<[PartId; 1]>> = Vec::with_capacity(pending.len());
        let mut primary_source_device_by_part: BTreeMap<u32, (DeviceIdx, bool)> = BTreeMap::new();
        let mut implicit_supply_parts: Vec<PartId> = Vec::new();
        let mut implicit_seen: BTreeSet<u32> = BTreeSet::new();

        for (idx, (item, spice_name)) in pending.into_iter().zip(assigned_names).enumerate() {
            let dev_idx = DeviceIdx::new(idx as u32);
            let spice_prefix = item.sort_key.spice_prefix;
            let origin = if item.is_rail {
                DeviceOrigin::Rail
            } else {
                match item.expanded {
                    ExpandedDevice::VSource {
                        synthetic_role: Some(SyntheticSourceRole::CurrentSense),
                        ..
                    } => DeviceOrigin::CurrentSense,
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
                    if synthetic_role.is_none() {
                        for &owner in &item.owners {
                            primary_source_device_by_part.insert(owner.0, (dev_idx, true));
                        }
                    }
                    DeviceKind::VSource { pos, neg, spec }
                }
                ExpandedDevice::ISource { pos, neg, spec } => {
                    primary_source_device_by_part.insert(item.primary_part.0, (dev_idx, false));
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
                    push_unique_part(
                        switch_model_parts
                            .entry(model_name.to_ascii_lowercase())
                            .or_default(),
                        item.primary_part,
                    );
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
                    let deck_index = *deck_index_by_text
                        .entry(Arc::clone(&spice_deck))
                        .or_insert_with(|| {
                            let idx = decks.len();
                            decks.push(EmbeddedDeck { spice: spice_deck });
                            deck_parts.push(Vec::new());
                            idx
                        });
                    push_unique_part(&mut deck_parts[deck_index], item.primary_part);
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
                    let deck_index = *deck_index_by_text
                        .entry(Arc::clone(&spice_deck))
                        .or_insert_with(|| {
                            let idx = decks.len();
                            decks.push(EmbeddedDeck { spice: spice_deck });
                            deck_parts.push(Vec::new());
                            idx
                        });
                    push_unique_part(&mut deck_parts[deck_index], item.primary_part);
                    DeviceKind::SubcktInstance {
                        nodes,
                        subckt_name,
                        deck_index,
                    }
                }
            };

            for &owner in &item.owners {
                part_devices.entry(owner.0).or_default().push(dev_idx);
                if implicit_supply_set.contains(&owner.0) && implicit_seen.insert(owner.0) {
                    implicit_supply_parts.push(owner);
                }
            }
            device_part.push(item.primary_part);
            device_parts.push(item.owners);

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

        let source_map = SourceMap {
            node_nets,
            net_node,
            part_devices,
            device_part,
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

        // Build name lookup tables for probe resolution (labels and rails).
        let probe_index = ProbeLookupIndex::build(doc, &bound_nets, &validated_rails, &source_map);
        let resolved_probes = resolve_probes(
            probes,
            &probe_index,
            &source_map,
            &devices,
            &primary_source_device_by_part,
            &sense_source_by_part,
        )?;

        let ir = Self {
            lineage: doc.lineage(),
            revision: doc.revision(),
            node_count: total_nodes,
            devices,
            decks,
            switch_models,
            analysis: lowered_analysis,
            probes: resolved_probes,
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

/// Canonical non-ground solver node ordering (`SD7`, `SINV2`):
/// `(explicit_label_name, min_pin_key, ...)` with labelled nodes before unlabelled, and
/// content/geometry before item ids.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct NodeSortKey {
    /// `false` when an explicit label exists (labelled nodes sort first), `true` otherwise.
    unlabelled: bool,
    explicit_label: String,
    /// `false` when at least one pin is present.
    pinless: bool,
    min_pin: Option<PinSortKey>,
    /// Lowest folded rail name on this node (breaks ties if rail has blank designator).
    rail_absent: bool,
    rail_folded_name: String,
    /// Lowest label geometry for label-only nets.
    min_label_geom: Option<(String, i32, i32)>,
    /// Lowest normalized wire geometry for wire-only islands.
    min_wire_geom: Option<((i32, i32), (i32, i32))>,
    fallback_net_id: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PinSortKey {
    designator: Arc<str>,
    pin_number: String,
    world_y: i32,
    world_x: i32,
    symbol_raw: u16,
    value: Arc<str>,
    orient_raw: u8,
    part_at_y: i32,
    part_at_x: i32,
    part_id_raw: u32,
}

fn compute_node_sort_key(
    doc: &Doc,
    bound_nets: &[BoundNet<'_>],
    net_indices: &[usize],
    rail_folded_name: Option<&str>,
    wire_buf: &mut Vec<omnia_doc::WireId>,
) -> NodeSortKey {
    let mut min_label: Option<&str> = None;
    let mut min_label_geom: Option<(String, i32, i32)> = None;
    let mut min_pin: Option<PinSortKey> = None;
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
                let cand = (text.to_owned(), label.at.y, label.at.x);
                if min_label_geom.as_ref().is_none_or(|cur| cand < *cur) {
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
                    .map(|p| p.number.to_string())
                    .unwrap_or_else(|| pin_idx.to_string());
                let cand = PinSortKey {
                    designator: Arc::clone(&part.designator),
                    pin_number,
                    world_y: pin_pt.y,
                    world_x: pin_pt.x,
                    symbol_raw: part.symbol.raw(),
                    value: Arc::clone(&part.value),
                    orient_raw: part.orient.to_raw(),
                    part_at_y: part.at.y,
                    part_at_x: part.at.x,
                    part_id_raw: part_id.0,
                };
                if min_pin.as_ref().is_none_or(|cur| cand < *cur) {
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
        explicit_label: min_label.unwrap_or("").to_owned(),
        pinless: min_pin.is_none(),
        min_pin,
        rail_absent: rail_folded_name.is_none(),
        rail_folded_name: rail_folded_name.unwrap_or("").to_owned(),
        min_label_geom,
        min_wire_geom,
        fallback_net_id: min_net_id,
    }
}

/// Canonical device ordering (`SD7`, `SINV2`):
/// `(spice_prefix, part.designator, world_y, world_x, content tie-breaks, part_id, sub_index)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct DeviceSortKey {
    spice_prefix: char,
    designator: Arc<str>,
    world_y: i32,
    world_x: i32,
    rail_folded_name: Option<String>,
    symbol_raw: u16,
    value: Arc<str>,
    orient_raw: u8,
    part_id_raw: u32,
    sub_index: u32,
}

struct PendingDevice {
    sort_key: DeviceSortKey,
    primary_part: PartId,
    owners: SmallVec<[PartId; 1]>,
    designator: Arc<str>,
    rail_folded_name: Option<String>,
    is_rail: bool,
    expanded: ExpandedDevice,
}

fn sanitize_spice_ident(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' => out.push(b as char),
            b'+' => out.push('p'),
            b'-' => out.push('m'),
            _ => out.push('_'),
        }
    }
    out
}

fn base_spice_name(item: &PendingDevice) -> String {
    let prefix = item.sort_key.spice_prefix;
    if item.is_rail {
        let rail_tag = sanitize_spice_ident(item.rail_folded_name.as_deref().unwrap_or("rail"));
        return format!("V__rail_{rail_tag}");
    }

    let clean_desig = sanitize_spice_ident(&item.designator);
    let desig_body = if clean_desig.is_empty() {
        "anon".to_owned()
    } else {
        clean_desig
    };

    match &item.expanded {
        ExpandedDevice::VSource {
            synthetic_role: Some(SyntheticSourceRole::CurrentSense),
            ..
        } => format!("V__sense_{desig_body}"),
        ExpandedDevice::VSource {
            synthetic_role: Some(SyntheticSourceRole::ImplicitSupplyPos),
            ..
        } => format!("V__sup_pos_{desig_body}"),
        ExpandedDevice::VSource {
            synthetic_role: Some(SyntheticSourceRole::ImplicitSupplyNeg),
            ..
        } => format!("V__sup_neg_{desig_body}"),
        ExpandedDevice::Resistor {
            name_suffix: Some(suffix),
            ..
        } => {
            if desig_body
                .as_bytes()
                .first()
                .is_some_and(|b| b.eq_ignore_ascii_case(&(prefix as u8)))
            {
                format!("{desig_body}__{suffix}")
            } else {
                format!("{prefix}{desig_body}__{suffix}")
            }
        }
        _ => {
            if desig_body.len() >= 2
                && desig_body
                    .as_bytes()
                    .first()
                    .is_some_and(|b| b.eq_ignore_ascii_case(&(prefix as u8)))
            {
                desig_body
            } else {
                format!("{prefix}{desig_body}")
            }
        }
    }
}

fn make_unique_spice_name(base: &str, used_lower: &mut BTreeSet<String>) -> String {
    let lower = base.to_ascii_lowercase();
    if used_lower.insert(lower) {
        return base.to_owned();
    }
    let mut suffix = 2u32;
    loop {
        let candidate = format!("{base}_{suffix}");
        let cand_lower = candidate.to_ascii_lowercase();
        if used_lower.insert(cand_lower) {
            return candidate;
        }
        suffix = suffix.saturating_add(1);
    }
}

fn push_unique_part(parts: &mut Vec<PartId>, part: PartId) {
    if !parts.contains(&part) {
        parts.push(part);
    }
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
                parts: parts.to_vec(),
            });
        }
        let head_lower = head.to_ascii_lowercase();
        let rest = line[head.len()..].trim_start_matches(is_spice_head_delim);

        if head_lower == ".subckt" {
            let name = rest.split(is_spice_head_delim).next().unwrap_or_default();
            if name.is_empty() {
                return Err(LowerError::DisallowedDeckCard {
                    card: line.to_owned(),
                    parts: parts.to_vec(),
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
                    parts: parts.to_vec(),
                });
            }
            depth -= 1;
        } else if head_lower == ".model" {
            let name = rest.split(is_spice_head_delim).next().unwrap_or_default();
            if name.is_empty() {
                return Err(LowerError::DisallowedDeckCard {
                    card: line.to_owned(),
                    parts: parts.to_vec(),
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
                parts: parts.to_vec(),
            });
        }
    }

    if depth != 0 {
        return Err(LowerError::DisallowedDeckCard {
            card: ".subckt".to_owned(),
            parts: parts.to_vec(),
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
                    let mut parts = deck_parts[first_deck_idx].clone();
                    for &p in &deck_parts[deck_idx] {
                        push_unique_part(&mut parts, p);
                    }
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
            let mut parts = deck_parts[deck_idx].clone();
            if let Some(sw_parts) = switch_model_parts.get(&folded) {
                for &p in sw_parts {
                    push_unique_part(&mut parts, p);
                }
            }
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
        bound_nets: &[BoundNet<'_>],
        rails: &[ValidatedRailGroup],
        source_map: &SourceMap,
    ) -> Self {
        let mut exact_labels: BTreeMap<String, BTreeSet<NodeId>> = BTreeMap::new();
        for bnet in bound_nets {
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
            let net_id = bound_nets[rail.members[0].net_idx].net;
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

fn resolve_probes(
    probes: &[ProbeSpec],
    index: &ProbeLookupIndex,
    source_map: &SourceMap,
    devices: &[Device],
    primary_source_by_part: &BTreeMap<u32, (DeviceIdx, bool)>,
    sense_source_by_part: &BTreeMap<u32, String>,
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
            ProbeTarget::BranchCurrent { part } => {
                if let Some(&(dev_idx, is_vsource)) = primary_source_by_part.get(&part.0)
                    && is_vsource
                {
                    ResolvedProbeTarget::BranchCurrent {
                        device: dev_idx,
                        spice_name: devices[dev_idx.index()].spice_name.clone(),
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
        };

        out.push(ResolvedProbe {
            name: probe.name.clone(),
            target,
        });
    }

    Ok(out)
}
