//! Component binding resolution and typed parameter reading (`S1.2`, `SD3`, `SD10`, `PD5`, `PK6`,
//! `PK12`, `XD3`).
//!
//! Every value is read exclusively through `omnia-doc`'s typed parameter queries
//! (`Doc::part_def`, `Doc::part_def_id`, `Doc::part_params`, `Doc::resolved_param`), and models
//! are chosen only from the embedded [`EmbeddedSimBinding`] (and the `PK12` `model` enum
//! parameter where declared) — never from `Part::value`.

use std::{collections::BTreeMap, sync::Arc};

use omnia_circuit::Bindings;
use omnia_doc::{
    Doc, EmbeddedPartDef, EmbeddedSimBinding, FiniteF64, ParamValue, PartId, PinRole, PrimitiveKind,
};
use smallvec::{SmallVec, smallvec};

use crate::ir::{LowerError, NodeId, SwitchParams};

/// Context section 9.4 / `SD10` ASCII case folding (`A`–`Z` to `a`–`z`, no trimming or Unicode
/// normalisation).
#[inline]
pub fn fold_ascii_name(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// Outcome of the `SD3` / `SQ8` model-required supply contract for one part.
///
/// Shared between `S1.2` lowering and `S1.3` `ERC008` so both evaluate the exact same predicate
/// over the embedded [`omnia_doc::SupplyDecl`] and [`omnia_circuit::Bindings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupplyStatus {
    /// Both positive and negative supply pins are connected (each shares a net with another pin
    /// or carries declared ground evidence).
    Connected,
    /// Neither supply pin is connected, and the definition declares an implicit fallback pair
    /// (`ERC008` Warning; lowering synthesizes two internal DC sources referenced to node `0`).
    ImplicitFallback { pos_v: FiniteF64, neg_v: FiniteF64 },
    /// Exactly one supply pin is connected (`ERC008` Error; part cannot be lowered).
    Partial {
        pos_connected: bool,
        neg_connected: bool,
    },
    /// Neither supply pin is connected and the definition declares no implicit fallback (`ERC008`
    /// Error; part cannot be lowered).
    Missing,
}

/// Evaluates the `SD3` / `SQ8` supply contract for `part` using its embedded definition and
/// state-matched `bindings`.
///
/// Returns `Ok(None)` when the binding declares no [`omnia_doc::SupplyDecl`].
pub fn classify_supply_status(
    def: &EmbeddedPartDef,
    part: PartId,
    bindings: &Bindings<'_>,
) -> Result<Option<SupplyStatus>, LowerError> {
    let Some(supply) = def.sim.supply() else {
        return Ok(None);
    };

    let terminals = def.sim.terminals();
    let is_valid_power_pin = |pin: u16| {
        terminals.contains(&pin)
            && def
                .pins
                .get(usize::from(pin))
                .is_some_and(|row| row.role == PinRole::Power)
    };
    if supply.pos == supply.neg
        || !is_valid_power_pin(supply.pos)
        || !is_valid_power_pin(supply.neg)
    {
        return Err(LowerError::InvalidDefinition {
            part,
            reason: "supply declaration must name two distinct power-role terminals".into(),
        });
    }

    let pos_net =
        bindings
            .net_of_pin(part, u32::from(supply.pos))
            .ok_or(LowerError::MissingPinBinding {
                part,
                pin: u32::from(supply.pos),
            })?;
    let neg_net =
        bindings
            .net_of_pin(part, u32::from(supply.neg))
            .ok_or(LowerError::MissingPinBinding {
                part,
                pin: u32::from(supply.neg),
            })?;

    let pos_connected = pos_net.pins.len() > 1 || pos_net.is_ground_reference();
    let neg_connected = neg_net.pins.len() > 1 || neg_net.is_ground_reference();

    let status = match (pos_connected, neg_connected) {
        (true, true) => SupplyStatus::Connected,
        (true, false) | (false, true) => SupplyStatus::Partial {
            pos_connected,
            neg_connected,
        },
        (false, false) => match supply.implicit {
            Some((pos_v, neg_v)) => {
                if pos_v <= neg_v {
                    return Err(LowerError::InvalidDefinition {
                        part,
                        reason: "implicit positive supply must exceed negative supply".into(),
                    });
                }
                SupplyStatus::ImplicitFallback { pos_v, neg_v }
            }
            None => SupplyStatus::Missing,
        },
    };
    Ok(Some(status))
}

/// AC small-signal phasor excitation (`AC <mag> <phase>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceAc {
    pub mag: FiniteF64,
    pub phase_deg: FiniteF64,
}

/// Time-domain waveform of an independent voltage or current source (`SD3`, `PK12`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceWaveform {
    Dc(FiniteF64),
    Sin {
        offset: FiniteF64,
        ampl: FiniteF64,
        freq: FiniteF64,
        delay: FiniteF64,
    },
    Pulse {
        v1: FiniteF64,
        v2: FiniteF64,
        delay: FiniteF64,
        rise: FiniteF64,
        fall: FiniteF64,
        width: FiniteF64,
        period: FiniteF64,
    },
}

/// Complete lowered specification of an independent voltage or current source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceSpec {
    /// Explicit DC component (`DC <val>`), always present for [`SourceWaveform::Dc`] and present
    /// on `Sin`/`Pulse` sources when explicitly overridden or non-zero.
    pub dc: Option<FiniteF64>,
    /// Optional small-signal AC excitation (`AC <mag> <phase>`).
    pub ac: Option<SourceAc>,
    /// Primary waveform specification.
    pub waveform: SourceWaveform,
}

impl SourceSpec {
    /// Pure DC source with no AC excitation (used for supply rails, implicit supplies, and
    /// current-sense sources).
    #[inline]
    pub const fn pure_dc(dc: FiniteF64) -> Self {
        Self {
            dc: Some(dc),
            ac: None,
            waveform: SourceWaveform::Dc(dc),
        }
    }
}

/// Intermediate lowered representation of one device expanded from a schematic part, before
/// canonical sorting and SPICE element naming.
#[derive(Debug, Clone)]
pub(crate) enum ExpandedDevice {
    Resistor {
        pos: NodeId,
        neg: NodeId,
        resistance: FiniteF64,
        tc1: Option<FiniteF64>,
        /// Optional suffix distinguishing potentiometer legs (`"a"` / `"b"`).
        name_suffix: Option<&'static str>,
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
        /// Optional role tag for synthesized sources (`"sense"`, `"sup_pos"`, `"sup_neg"`).
        synthetic_role: Option<SyntheticSourceRole>,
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
    /// Four-terminal CCCS whose controlling current is sensed by the paired zero-volt `VSource`
    /// emitted for the same `PartId` with `SyntheticSourceRole::CurrentSense`.
    Cccs {
        out_pos: NodeId,
        out_neg: NodeId,
        gain: FiniteF64,
    },
    /// Four-terminal CCVS whose controlling current is sensed by the paired zero-volt `VSource`
    /// emitted for the same `PartId` with `SyntheticSourceRole::CurrentSense`.
    Ccvs {
        out_pos: NodeId,
        out_neg: NodeId,
        rm: FiniteF64,
    },
    Switch {
        sw_pos: NodeId,
        sw_neg: NodeId,
        ctrl_pos: NodeId,
        ctrl_neg: NodeId,
        params: SwitchParams,
    },
    ModelInstance {
        spice_prefix: char,
        nodes: Vec<NodeId>,
        model_name: Arc<str>,
        spice_deck: Arc<str>,
    },
    SubcktInstance {
        nodes: Vec<NodeId>,
        subckt_name: Arc<str>,
        spice_deck: Arc<str>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyntheticSourceRole {
    /// Zero-volt sense source generated for 4-terminal `CCCS`/`CCVS` or `XMM` ammeter.
    CurrentSense,
    /// Zero-volt sense source spliced in series with one component pin for `ProbeTarget::PinCurrent`.
    ProbeCurrentSense(u32),
    /// Positive implicit supply source (`SD3`/`SQ8`).
    ImplicitSupplyPos,
    /// Negative implicit supply source (`SD3`/`SQ8`).
    ImplicitSupplyNeg,
}

impl ExpandedDevice {
    pub(crate) fn spice_prefix(&self) -> char {
        match self {
            Self::Resistor { .. } => 'R',
            Self::Capacitor { .. } => 'C',
            Self::Inductor { .. } => 'L',
            Self::VSource { .. } => 'V',
            Self::ISource { .. } => 'I',
            Self::Vcvs { .. } => 'E',
            Self::Vccs { .. } => 'G',
            Self::Cccs { .. } => 'F',
            Self::Ccvs { .. } => 'H',
            Self::Switch { .. } => 'S',
            Self::ModelInstance { spice_prefix, .. } => spice_prefix.to_ascii_uppercase(),
            Self::SubcktInstance { .. } => 'X',
        }
    }
}

/// Result of lowering one non-rail, non-ground component part into 0 or more expanded devices.
pub(crate) struct PartExpansion {
    pub(crate) devices: SmallVec<[(u32, ExpandedDevice); 3]>,
    pub(crate) used_implicit_supply: bool,
}

/// Cached default parameter expansion for one [`omnia_doc::PartDefId`] when a part has no
/// per-part parameter overrides (`doc.part_params(part)` is `None` or empty), avoiding repeated
/// `Doc::resolved_param` lookups across thousands of parts sharing a built-in definition (`SB2`).
#[derive(Debug, Clone)]
pub(crate) enum CachedDefDefaults {
    None,
    Resistor {
        resistance: FiniteF64,
        tc1: Option<FiniteF64>,
    },
    Capacitor {
        capacitance: FiniteF64,
        ic: Option<FiniteF64>,
    },
    Inductor {
        inductance: FiniteF64,
        ic: Option<FiniteF64>,
    },
    Potentiometer {
        r_upper: FiniteF64,
        r_lower: FiniteF64,
    },
    VSource {
        spec: SourceSpec,
    },
    ISource {
        spec: SourceSpec,
    },
    Vcvs {
        gain: FiniteF64,
    },
    Vccs {
        gm: FiniteF64,
    },
    Cccs {
        gain: FiniteF64,
    },
    Ccvs {
        rm: FiniteF64,
    },
    Switch {
        params: SwitchParams,
    },
    Model {
        spice_prefix: char,
        model_name: Arc<str>,
        spice_deck: Arc<str>,
        has_supply: bool,
    },
    Subckt {
        subckt_name: Arc<str>,
        spice_deck: Arc<str>,
        has_supply: bool,
    },
    /// Defaults failed validation; fall back to per-part expansion to emit the exact `PartId`.
    Fallthrough,
}

impl CachedDefDefaults {
    fn from_expansion(def: &EmbeddedPartDef, expansion: &PartExpansion) -> Self {
        match &def.sim {
            EmbeddedSimBinding::None => Self::None,
            EmbeddedSimBinding::Primitive { kind, .. } => {
                match (kind, expansion.devices.as_slice()) {
                    (PrimitiveKind::Ground | PrimitiveKind::Rail, []) => Self::None,
                    (
                        PrimitiveKind::Resistor,
                        [
                            (
                                0,
                                ExpandedDevice::Resistor {
                                    resistance, tc1, ..
                                },
                            ),
                        ],
                    ) => Self::Resistor {
                        resistance: *resistance,
                        tc1: *tc1,
                    },
                    (
                        PrimitiveKind::Capacitor,
                        [
                            (
                                0,
                                ExpandedDevice::Capacitor {
                                    capacitance, ic, ..
                                },
                            ),
                        ],
                    ) => Self::Capacitor {
                        capacitance: *capacitance,
                        ic: *ic,
                    },
                    (
                        PrimitiveKind::Inductor,
                        [(0, ExpandedDevice::Inductor { inductance, ic, .. })],
                    ) => Self::Inductor {
                        inductance: *inductance,
                        ic: *ic,
                    },
                    (
                        PrimitiveKind::Potentiometer,
                        [
                            (
                                0,
                                ExpandedDevice::Resistor {
                                    resistance: r_upper,
                                    ..
                                },
                            ),
                            (
                                1,
                                ExpandedDevice::Resistor {
                                    resistance: r_lower,
                                    ..
                                },
                            ),
                        ],
                    ) => Self::Potentiometer {
                        r_upper: *r_upper,
                        r_lower: *r_lower,
                    },
                    (PrimitiveKind::VSource, [(0, ExpandedDevice::VSource { spec, .. })]) => {
                        Self::VSource { spec: *spec }
                    }
                    (PrimitiveKind::ISource, [(0, ExpandedDevice::ISource { spec, .. })]) => {
                        Self::ISource { spec: *spec }
                    }
                    (PrimitiveKind::Vcvs, [(0, ExpandedDevice::Vcvs { gain, .. })]) => {
                        Self::Vcvs { gain: *gain }
                    }
                    (PrimitiveKind::Vccs, [(0, ExpandedDevice::Vccs { gm, .. })]) => {
                        Self::Vccs { gm: *gm }
                    }
                    (PrimitiveKind::Cccs, [_, (1, ExpandedDevice::Cccs { gain, .. })]) => {
                        Self::Cccs { gain: *gain }
                    }
                    (PrimitiveKind::Ccvs, [_, (1, ExpandedDevice::Ccvs { rm, .. })]) => {
                        Self::Ccvs { rm: *rm }
                    }
                    (PrimitiveKind::Switch, [(0, ExpandedDevice::Switch { params, .. })]) => {
                        Self::Switch { params: *params }
                    }
                    _ => Self::Fallthrough,
                }
            }
            EmbeddedSimBinding::Model { supply, .. } => match expansion.devices.first() {
                Some((
                    0,
                    ExpandedDevice::ModelInstance {
                        spice_prefix,
                        model_name,
                        spice_deck,
                        ..
                    },
                )) => Self::Model {
                    spice_prefix: *spice_prefix,
                    model_name: Arc::clone(model_name),
                    spice_deck: Arc::clone(spice_deck),
                    has_supply: supply.is_some(),
                },
                _ => Self::Fallthrough,
            },
            EmbeddedSimBinding::Subckt { supply, .. } => match expansion.devices.first() {
                Some((
                    0,
                    ExpandedDevice::SubcktInstance {
                        subckt_name,
                        spice_deck,
                        ..
                    },
                )) => Self::Subckt {
                    subckt_name: Arc::clone(subckt_name),
                    spice_deck: Arc::clone(spice_deck),
                    has_supply: supply.is_some(),
                },
                _ => Self::Fallthrough,
            },
        }
    }

    fn instantiate(
        &self,
        def: &EmbeddedPartDef,
        part: PartId,
        bindings: &Bindings<'_>,
        nodes: &[NodeId],
    ) -> Result<Option<PartExpansion>, LowerError> {
        let zero = FiniteF64::new(0.0).expect("0.0 is finite");
        match self {
            Self::Fallthrough => Ok(None),
            Self::None => Ok(Some(PartExpansion {
                devices: SmallVec::new(),
                used_implicit_supply: false,
            })),
            Self::Resistor { resistance, tc1 } => Ok(Some(PartExpansion {
                devices: smallvec![(
                    0,
                    ExpandedDevice::Resistor {
                        pos: nodes[0],
                        neg: nodes[1],
                        resistance: *resistance,
                        tc1: *tc1,
                        name_suffix: None,
                    },
                )],
                used_implicit_supply: false,
            })),
            Self::Capacitor { capacitance, ic } => Ok(Some(PartExpansion {
                devices: smallvec![(
                    0,
                    ExpandedDevice::Capacitor {
                        pos: nodes[0],
                        neg: nodes[1],
                        capacitance: *capacitance,
                        ic: *ic,
                    },
                )],
                used_implicit_supply: false,
            })),
            Self::Inductor { inductance, ic } => Ok(Some(PartExpansion {
                devices: smallvec![(
                    0,
                    ExpandedDevice::Inductor {
                        pos: nodes[0],
                        neg: nodes[1],
                        inductance: *inductance,
                        ic: *ic,
                    },
                )],
                used_implicit_supply: false,
            })),
            Self::Potentiometer { r_upper, r_lower } => Ok(Some(PartExpansion {
                devices: smallvec![
                    (
                        0,
                        ExpandedDevice::Resistor {
                            pos: nodes[0],
                            neg: nodes[2],
                            resistance: *r_upper,
                            tc1: None,
                            name_suffix: Some("a"),
                        },
                    ),
                    (
                        1,
                        ExpandedDevice::Resistor {
                            pos: nodes[2],
                            neg: nodes[1],
                            resistance: *r_lower,
                            tc1: None,
                            name_suffix: Some("b"),
                        },
                    ),
                ],
                used_implicit_supply: false,
            })),
            Self::VSource { spec } => Ok(Some(PartExpansion {
                devices: smallvec![(
                    0,
                    ExpandedDevice::VSource {
                        pos: nodes[0],
                        neg: nodes[1],
                        spec: *spec,
                        synthetic_role: None,
                    },
                )],
                used_implicit_supply: false,
            })),
            Self::ISource { spec } => Ok(Some(PartExpansion {
                devices: smallvec![(
                    0,
                    ExpandedDevice::ISource {
                        pos: nodes[0],
                        neg: nodes[1],
                        spec: *spec,
                    },
                )],
                used_implicit_supply: false,
            })),
            Self::Vcvs { gain } => Ok(Some(PartExpansion {
                devices: smallvec![(
                    0,
                    ExpandedDevice::Vcvs {
                        out_pos: nodes[0],
                        out_neg: nodes[1],
                        in_pos: nodes[2],
                        in_neg: nodes[3],
                        gain: *gain,
                    },
                )],
                used_implicit_supply: false,
            })),
            Self::Vccs { gm } => Ok(Some(PartExpansion {
                devices: smallvec![(
                    0,
                    ExpandedDevice::Vccs {
                        out_pos: nodes[0],
                        out_neg: nodes[1],
                        in_pos: nodes[2],
                        in_neg: nodes[3],
                        gm: *gm,
                    },
                )],
                used_implicit_supply: false,
            })),
            Self::Cccs { gain } => Ok(Some(PartExpansion {
                devices: smallvec![
                    (
                        0,
                        ExpandedDevice::VSource {
                            pos: nodes[2],
                            neg: nodes[3],
                            spec: SourceSpec::pure_dc(zero),
                            synthetic_role: Some(SyntheticSourceRole::CurrentSense),
                        },
                    ),
                    (
                        1,
                        ExpandedDevice::Cccs {
                            out_pos: nodes[0],
                            out_neg: nodes[1],
                            gain: *gain,
                        },
                    ),
                ],
                used_implicit_supply: false,
            })),
            Self::Ccvs { rm } => Ok(Some(PartExpansion {
                devices: smallvec![
                    (
                        0,
                        ExpandedDevice::VSource {
                            pos: nodes[2],
                            neg: nodes[3],
                            spec: SourceSpec::pure_dc(zero),
                            synthetic_role: Some(SyntheticSourceRole::CurrentSense),
                        },
                    ),
                    (
                        1,
                        ExpandedDevice::Ccvs {
                            out_pos: nodes[0],
                            out_neg: nodes[1],
                            rm: *rm,
                        },
                    ),
                ],
                used_implicit_supply: false,
            })),
            Self::Switch { params } => Ok(Some(PartExpansion {
                devices: smallvec![(
                    0,
                    ExpandedDevice::Switch {
                        sw_pos: nodes[0],
                        sw_neg: nodes[1],
                        ctrl_pos: nodes[2],
                        ctrl_neg: nodes[3],
                        params: *params,
                    },
                )],
                used_implicit_supply: false,
            })),
            Self::Model {
                spice_prefix,
                model_name,
                spice_deck,
                has_supply,
            } => {
                let mut devices: SmallVec<[(u32, ExpandedDevice); 3]> = SmallVec::new();
                devices.push((
                    0,
                    ExpandedDevice::ModelInstance {
                        spice_prefix: *spice_prefix,
                        nodes: nodes.to_vec(),
                        model_name: Arc::clone(model_name),
                        spice_deck: Arc::clone(spice_deck),
                    },
                ));
                let used_implicit_supply = if *has_supply {
                    apply_supply_contract(
                        def,
                        part,
                        bindings,
                        def.sim.terminals(),
                        nodes,
                        &mut devices,
                    )?
                } else {
                    false
                };
                Ok(Some(PartExpansion {
                    devices,
                    used_implicit_supply,
                }))
            }
            Self::Subckt {
                subckt_name,
                spice_deck,
                has_supply,
            } => {
                let mut devices: SmallVec<[(u32, ExpandedDevice); 3]> = SmallVec::new();
                devices.push((
                    0,
                    ExpandedDevice::SubcktInstance {
                        nodes: nodes.to_vec(),
                        subckt_name: Arc::clone(subckt_name),
                        spice_deck: Arc::clone(spice_deck),
                    },
                ));
                let used_implicit_supply = if *has_supply {
                    apply_supply_contract(
                        def,
                        part,
                        bindings,
                        def.sim.terminals(),
                        nodes,
                        &mut devices,
                    )?
                } else {
                    false
                };
                Ok(Some(PartExpansion {
                    devices,
                    used_implicit_supply,
                }))
            }
        }
    }
}

/// Bounded-memory cache of default parameter expansions keyed by `PartDefId`: O(1) dense lookup
/// for compact definition IDs `< 1024` and O(log K) `BTreeMap` fallback for sparse high IDs
/// (`PD8` preserves pruned IDs, so allocation stays proportional to live definitions).
#[derive(Debug, Default)]
pub(crate) struct DefDefaultsCache {
    dense: Vec<Option<CachedDefDefaults>>,
    sparse: BTreeMap<u32, CachedDefDefaults>,
}

impl DefDefaultsCache {
    const DENSE_LIMIT: usize = 1024;

    #[inline]
    fn get(&self, def_id: omnia_doc::PartDefId) -> Option<&CachedDefDefaults> {
        let idx = def_id.0 as usize;
        if idx < Self::DENSE_LIMIT {
            self.dense.get(idx).and_then(Option::as_ref)
        } else {
            self.sparse.get(&def_id.0)
        }
    }

    fn insert(&mut self, def_id: omnia_doc::PartDefId, value: CachedDefDefaults) {
        let idx = def_id.0 as usize;
        if idx < Self::DENSE_LIMIT {
            if idx >= self.dense.len() {
                self.dense.resize(idx + 1, None);
            }
            self.dense[idx] = Some(value);
        } else {
            self.sparse.insert(def_id.0, value);
        }
    }
}

/// Expands one component part, reusing cached default-parameter expansions per `PartDefId` when
/// the part has no per-part overrides (`SB2`).
pub(crate) fn expand_component_part_cached(
    doc: &Doc,
    bindings: &Bindings<'_>,
    part: PartId,
    def_id: omnia_doc::PartDefId,
    def: &EmbeddedPartDef,
    terminal_nodes: &[NodeId],
    cache: &mut DefDefaultsCache,
) -> Result<PartExpansion, LowerError> {
    let has_overrides = doc.part_params(part).is_some_and(|p| !p.is_empty());
    if !has_overrides {
        if let Some(cached) = cache.get(def_id)
            && let Some(expanded) = cached.instantiate(def, part, bindings, terminal_nodes)?
        {
            return Ok(expanded);
        }
        let expansion = expand_component_part(doc, bindings, part, def, terminal_nodes);
        match &expansion {
            Ok(exp) => cache.insert(def_id, CachedDefDefaults::from_expansion(def, exp)),
            Err(_) => cache.insert(def_id, CachedDefDefaults::Fallthrough),
        }
        return expansion;
    }
    expand_component_part(doc, bindings, part, def, terminal_nodes)
}

/// Expands one component part strictly from its embedded definition, terminal order (`PD5`),
/// resolved typed parameters (`PK12`), and solver node mapping (`XD3`).
pub(crate) fn expand_component_part(
    doc: &Doc,
    bindings: &Bindings<'_>,
    part: PartId,
    def: &EmbeddedPartDef,
    terminal_nodes: &[NodeId],
) -> Result<PartExpansion, LowerError> {
    match &def.sim {
        EmbeddedSimBinding::None => Ok(PartExpansion {
            devices: SmallVec::new(),
            used_implicit_supply: false,
        }),
        EmbeddedSimBinding::Primitive { kind, .. } => {
            expand_primitive(doc, part, *kind, terminal_nodes)
        }
        EmbeddedSimBinding::Model {
            spice_prefix,
            entry,
            terminals,
            spice,
            ..
        } => {
            let model_name = resolve_model_entry(doc, part, def, entry)?;
            let mut devices: SmallVec<[(u32, ExpandedDevice); 3]> = SmallVec::new();
            devices.push((
                0,
                ExpandedDevice::ModelInstance {
                    spice_prefix: spice_prefix.to_ascii_uppercase(),
                    nodes: terminal_nodes.to_vec(),
                    model_name,
                    spice_deck: Arc::clone(spice),
                },
            ));
            let used_implicit_supply = apply_supply_contract(
                def,
                part,
                bindings,
                terminals,
                terminal_nodes,
                &mut devices,
            )?;
            Ok(PartExpansion {
                devices,
                used_implicit_supply,
            })
        }
        EmbeddedSimBinding::Subckt {
            entry,
            terminals,
            spice,
            ..
        } => {
            let subckt_name = resolve_model_entry(doc, part, def, entry)?;
            let mut devices: SmallVec<[(u32, ExpandedDevice); 3]> = SmallVec::new();
            devices.push((
                0,
                ExpandedDevice::SubcktInstance {
                    nodes: terminal_nodes.to_vec(),
                    subckt_name,
                    spice_deck: Arc::clone(spice),
                },
            ));
            let used_implicit_supply = apply_supply_contract(
                def,
                part,
                bindings,
                terminals,
                terminal_nodes,
                &mut devices,
            )?;
            Ok(PartExpansion {
                devices,
                used_implicit_supply,
            })
        }
    }
}

fn apply_supply_contract(
    def: &EmbeddedPartDef,
    part: PartId,
    bindings: &Bindings<'_>,
    terminals: &[u16],
    terminal_nodes: &[NodeId],
    out_devices: &mut SmallVec<[(u32, ExpandedDevice); 3]>,
) -> Result<bool, LowerError> {
    let Some(status) = classify_supply_status(def, part, bindings)? else {
        return Ok(false);
    };
    let supply = def
        .sim
        .supply()
        .expect("classify_supply_status returned Some only when supply is Some");

    match status {
        SupplyStatus::Connected => Ok(false),
        SupplyStatus::Partial {
            pos_connected,
            neg_connected,
        } => Err(LowerError::PartialSupply {
            part,
            pos_connected,
            neg_connected,
        }),
        SupplyStatus::Missing => Err(LowerError::MissingSupply { part }),
        SupplyStatus::ImplicitFallback { pos_v, neg_v } => {
            let pos_idx = terminals
                .iter()
                .position(|&p| p == supply.pos)
                .ok_or_else(|| LowerError::InvalidDefinition {
                    part,
                    reason: "positive supply pin not in binding terminal list".into(),
                })?;
            let neg_idx = terminals
                .iter()
                .position(|&p| p == supply.neg)
                .ok_or_else(|| LowerError::InvalidDefinition {
                    part,
                    reason: "negative supply pin not in binding terminal list".into(),
                })?;
            let pos_node = terminal_nodes[pos_idx];
            let neg_node = terminal_nodes[neg_idx];

            // Drive the unconnected single-pin supply nets directly against NodeId::GROUND so
            // no synthetic orphan NodeId without a NetId is ever introduced (SINV12).
            out_devices.push((
                1,
                ExpandedDevice::VSource {
                    pos: pos_node,
                    neg: NodeId::GROUND,
                    spec: SourceSpec::pure_dc(pos_v),
                    synthetic_role: Some(SyntheticSourceRole::ImplicitSupplyPos),
                },
            ));
            out_devices.push((
                2,
                ExpandedDevice::VSource {
                    pos: neg_node,
                    neg: NodeId::GROUND,
                    spec: SourceSpec::pure_dc(neg_v),
                    synthetic_role: Some(SyntheticSourceRole::ImplicitSupplyNeg),
                },
            ));
            Ok(true)
        }
    }
}

fn expand_primitive(
    doc: &Doc,
    part: PartId,
    kind: PrimitiveKind,
    nodes: &[NodeId],
) -> Result<PartExpansion, LowerError> {
    let expected = kind.arity();
    if nodes.len() != expected {
        return Err(LowerError::InvalidDefinition {
            part,
            reason: format!(
                "primitive {kind:?} requires {expected} terminals, got {}",
                nodes.len()
            ),
        });
    }

    let devices: SmallVec<[(u32, ExpandedDevice); 3]> = match kind {
        PrimitiveKind::Ground | PrimitiveKind::Rail => SmallVec::new(),
        PrimitiveKind::Resistor => {
            let resistance = required_positive_real(doc, part, "resistance")?;
            let tc1 = optional_override_or_nonzero_real(doc, part, "tc1")?;
            smallvec![(
                0,
                ExpandedDevice::Resistor {
                    pos: nodes[0],
                    neg: nodes[1],
                    resistance,
                    tc1,
                    name_suffix: None,
                },
            )]
        }
        PrimitiveKind::Capacitor => {
            let capacitance = required_positive_real(doc, part, "capacitance")?;
            let ic = optional_override_or_nonzero_real(doc, part, "ic")?;
            smallvec![(
                0,
                ExpandedDevice::Capacitor {
                    pos: nodes[0],
                    neg: nodes[1],
                    capacitance,
                    ic,
                },
            )]
        }
        PrimitiveKind::Inductor => {
            let inductance = required_positive_real(doc, part, "inductance")?;
            let ic = optional_override_or_nonzero_real(doc, part, "ic")?;
            smallvec![(
                0,
                ExpandedDevice::Inductor {
                    pos: nodes[0],
                    neg: nodes[1],
                    inductance,
                    ic,
                },
            )]
        }
        PrimitiveKind::Potentiometer => {
            // SD3: lowered to two series resistors (1 - alpha)R and alpha*R meeting at terminal 2
            // (the wiper pin), strictly in embedded terminal order [a, b, wiper].
            let total_r = required_positive_real(doc, part, "resistance")?;
            let wiper = required_real(doc, part, "wiper")?;
            let alpha = wiper.get();
            if !(0.0..=1.0).contains(&alpha) {
                return Err(LowerError::InvalidParameter {
                    part,
                    param: "wiper".into(),
                    reason: format!("wiper ratio must lie in 0..=1, got {alpha}"),
                });
            }
            let r = total_r.get();
            let min_leg = 1e-6_f64.min(r * 1e-3).max(f64::MIN_POSITIVE);
            let r_upper = if alpha == 1.0 {
                min_leg
            } else {
                ((1.0 - alpha) * r).max(min_leg)
            };
            let r_lower = if alpha == 0.0 {
                min_leg
            } else {
                (alpha * r).max(min_leg)
            };
            let r_upper = FiniteF64::new(r_upper).map_err(|_| LowerError::InvalidParameter {
                part,
                param: "resistance".into(),
                reason: "potentiometer upper leg is non-finite".into(),
            })?;
            let r_lower = FiniteF64::new(r_lower).map_err(|_| LowerError::InvalidParameter {
                part,
                param: "resistance".into(),
                reason: "potentiometer lower leg is non-finite".into(),
            })?;
            smallvec![
                (
                    0,
                    ExpandedDevice::Resistor {
                        pos: nodes[0],
                        neg: nodes[2],
                        resistance: r_upper,
                        tc1: None,
                        name_suffix: Some("a"),
                    },
                ),
                (
                    1,
                    ExpandedDevice::Resistor {
                        pos: nodes[2],
                        neg: nodes[1],
                        resistance: r_lower,
                        tc1: None,
                        name_suffix: Some("b"),
                    },
                ),
            ]
        }
        PrimitiveKind::VSource => {
            let spec = resolve_source_spec(doc, part)?;
            smallvec![(
                0,
                ExpandedDevice::VSource {
                    pos: nodes[0],
                    neg: nodes[1],
                    spec,
                    synthetic_role: None,
                },
            )]
        }
        PrimitiveKind::ISource => {
            let spec = resolve_source_spec(doc, part)?;
            smallvec![(
                0,
                ExpandedDevice::ISource {
                    pos: nodes[0],
                    neg: nodes[1],
                    spec,
                },
            )]
        }
        PrimitiveKind::Vcvs => {
            let gain = required_real(doc, part, "gain")?;
            smallvec![(
                0,
                ExpandedDevice::Vcvs {
                    out_pos: nodes[0],
                    out_neg: nodes[1],
                    in_pos: nodes[2],
                    in_neg: nodes[3],
                    gain,
                },
            )]
        }
        PrimitiveKind::Vccs => {
            let gm = match optional_real(doc, part, "gm")? {
                Some(v) => v,
                None => required_real(doc, part, "gain")?,
            };
            smallvec![(
                0,
                ExpandedDevice::Vccs {
                    out_pos: nodes[0],
                    out_neg: nodes[1],
                    in_pos: nodes[2],
                    in_neg: nodes[3],
                    gm,
                },
            )]
        }
        PrimitiveKind::Cccs => {
            let gain = required_real(doc, part, "gain")?;
            let zero = FiniteF64::new(0.0).expect("0.0 is finite");
            smallvec![
                (
                    0,
                    ExpandedDevice::VSource {
                        pos: nodes[2],
                        neg: nodes[3],
                        spec: SourceSpec::pure_dc(zero),
                        synthetic_role: Some(SyntheticSourceRole::CurrentSense),
                    },
                ),
                (
                    1,
                    ExpandedDevice::Cccs {
                        out_pos: nodes[0],
                        out_neg: nodes[1],
                        gain,
                    },
                ),
            ]
        }
        PrimitiveKind::Ccvs => {
            let rm = match optional_real(doc, part, "rm")? {
                Some(v) => v,
                None => match optional_real(doc, part, "transresistance")? {
                    Some(v) => v,
                    None => required_real(doc, part, "gain")?,
                },
            };
            let zero = FiniteF64::new(0.0).expect("0.0 is finite");
            smallvec![
                (
                    0,
                    ExpandedDevice::VSource {
                        pos: nodes[2],
                        neg: nodes[3],
                        spec: SourceSpec::pure_dc(zero),
                        synthetic_role: Some(SyntheticSourceRole::CurrentSense),
                    },
                ),
                (
                    1,
                    ExpandedDevice::Ccvs {
                        out_pos: nodes[0],
                        out_neg: nodes[1],
                        rm,
                    },
                ),
            ]
        }
        PrimitiveKind::Switch => {
            let ron = optional_real(doc, part, "ron")?
                .unwrap_or_else(|| FiniteF64::new(1.0).expect("1.0 is finite"));
            let roff = optional_real(doc, part, "roff")?
                .unwrap_or_else(|| FiniteF64::new(1e9).expect("1e9 is finite"));
            let vt = optional_real(doc, part, "vt")?
                .unwrap_or_else(|| FiniteF64::new(0.5).expect("0.5 is finite"));
            let vh = optional_real(doc, part, "vh")?
                .unwrap_or_else(|| FiniteF64::new(0.0).expect("0.0 is finite"));
            if ron.get() <= 0.0 {
                return Err(LowerError::InvalidParameter {
                    part,
                    param: "ron".into(),
                    reason: "switch on-resistance must be positive".into(),
                });
            }
            if roff.get() <= 0.0 {
                return Err(LowerError::InvalidParameter {
                    part,
                    param: "roff".into(),
                    reason: "switch off-resistance must be positive".into(),
                });
            }
            smallvec![(
                0,
                ExpandedDevice::Switch {
                    sw_pos: nodes[0],
                    sw_neg: nodes[1],
                    ctrl_pos: nodes[2],
                    ctrl_neg: nodes[3],
                    params: SwitchParams { ron, roff, vt, vh },
                },
            )]
        }
    };

    Ok(PartExpansion {
        devices,
        used_implicit_supply: false,
    })
}

/// Resolves the model/subckt entry name strictly from the embedded binding and optional `PK12`
/// `model` enum parameter — never from `Part::value` (`SD3`, `XD3`).
fn resolve_model_entry(
    doc: &Doc,
    part: PartId,
    def: &EmbeddedPartDef,
    default_entry: &Arc<str>,
) -> Result<Arc<str>, LowerError> {
    if def.param("model").is_some() {
        match doc.resolved_param(part, "model") {
            Some(ParamValue::Enum(selected)) => Ok(Arc::clone(selected)),
            Some(other) => Err(LowerError::InvalidParameter {
                part,
                param: "model".into(),
                reason: format!("expected enum parameter, got {}", other.kind_name()),
            }),
            None => Err(LowerError::MissingParameter {
                part,
                param: "model".into(),
            }),
        }
    } else {
        Ok(Arc::clone(default_entry))
    }
}

fn resolve_source_spec(doc: &Doc, part: PartId) -> Result<SourceSpec, LowerError> {
    let zero = FiniteF64::new(0.0).expect("0.0 is finite");
    let waveform_kind = match doc.resolved_param(part, "waveform") {
        None => "dc",
        Some(ParamValue::Enum(variant)) => variant.as_ref(),
        Some(other) => {
            return Err(LowerError::InvalidParameter {
                part,
                param: "waveform".into(),
                reason: format!("expected enum parameter, got {}", other.kind_name()),
            });
        }
    };

    let ac_mag = optional_real(doc, part, "ac_mag")?.unwrap_or(zero);
    if ac_mag.get() < 0.0 {
        return Err(LowerError::InvalidParameter {
            part,
            param: "ac_mag".into(),
            reason: "AC magnitude must be non-negative".into(),
        });
    }
    let ac_phase = optional_real(doc, part, "ac_phase")?.unwrap_or(zero);
    let ac_overridden = doc
        .part_params(part)
        .is_some_and(|p| p.contains_key("ac_mag") || p.contains_key("ac_phase"));
    let ac = if ac_mag.get() != 0.0 || ac_phase.get() != 0.0 || ac_overridden {
        Some(SourceAc {
            mag: ac_mag,
            phase_deg: ac_phase,
        })
    } else {
        None
    };

    match waveform_kind {
        "dc" => {
            let dc = optional_real(doc, part, "dc")?.unwrap_or(zero);
            Ok(SourceSpec {
                dc: Some(dc),
                ac,
                waveform: SourceWaveform::Dc(dc),
            })
        }
        "sin" => {
            let dc = optional_override_or_nonzero_real(doc, part, "dc")?;
            let offset = optional_real(doc, part, "offset")?.unwrap_or(zero);
            let ampl = optional_real(doc, part, "ampl")?.unwrap_or(zero);
            let freq = optional_real(doc, part, "freq")?.unwrap_or(zero);
            let delay = optional_real(doc, part, "delay")?.unwrap_or(zero);
            if freq.get() < 0.0 {
                return Err(LowerError::InvalidParameter {
                    part,
                    param: "freq".into(),
                    reason: "sine frequency must be non-negative".into(),
                });
            }
            if delay.get() < 0.0 {
                return Err(LowerError::InvalidParameter {
                    part,
                    param: "delay".into(),
                    reason: "sine delay must be non-negative".into(),
                });
            }
            Ok(SourceSpec {
                dc,
                ac,
                waveform: SourceWaveform::Sin {
                    offset,
                    ampl,
                    freq,
                    delay,
                },
            })
        }
        "pulse" => {
            let dc = optional_override_or_nonzero_real(doc, part, "dc")?;
            let v1 = optional_real(doc, part, "v1")?.unwrap_or(zero);
            let v2 = optional_real(doc, part, "v2")?.unwrap_or(zero);
            let delay = optional_real(doc, part, "delay")?.unwrap_or(zero);
            let rise = optional_real(doc, part, "rise")?.unwrap_or(zero);
            let fall = optional_real(doc, part, "fall")?.unwrap_or(zero);
            let width = optional_real(doc, part, "width")?.unwrap_or(zero);
            let period = required_real(doc, part, "period")?;
            // S1.2 defensive diagnostic for previously embedded pulse sources (S1.1 review F3):
            // refuse non-positive explicit PULSE periods before emitting decks.
            if period.get() <= 0.0 {
                return Err(LowerError::InvalidPulsePeriod {
                    part,
                    period: period.get(),
                });
            }
            for (name, val) in [
                ("delay", delay),
                ("rise", rise),
                ("fall", fall),
                ("width", width),
            ] {
                if val.get() < 0.0 {
                    return Err(LowerError::InvalidParameter {
                        part,
                        param: name.into(),
                        reason: format!("pulse {name} must be non-negative"),
                    });
                }
            }
            Ok(SourceSpec {
                dc,
                ac,
                waveform: SourceWaveform::Pulse {
                    v1,
                    v2,
                    delay,
                    rise,
                    fall,
                    width,
                    period,
                },
            })
        }
        other => Err(LowerError::InvalidParameter {
            part,
            param: "waveform".into(),
            reason: format!("unsupported source waveform {other:?}"),
        }),
    }
}

pub(crate) fn required_real(
    doc: &Doc,
    part: PartId,
    name: &'static str,
) -> Result<FiniteF64, LowerError> {
    optional_real(doc, part, name)?.ok_or_else(|| LowerError::MissingParameter {
        part,
        param: name.into(),
    })
}

fn required_positive_real(
    doc: &Doc,
    part: PartId,
    name: &'static str,
) -> Result<FiniteF64, LowerError> {
    let value = required_real(doc, part, name)?;
    if value.get() <= 0.0 {
        return Err(LowerError::InvalidParameter {
            part,
            param: name.into(),
            reason: format!(
                "parameter `{name}` must be strictly positive, got {}",
                value.get()
            ),
        });
    }
    Ok(value)
}

fn optional_real(
    doc: &Doc,
    part: PartId,
    name: &'static str,
) -> Result<Option<FiniteF64>, LowerError> {
    match doc.resolved_param(part, name) {
        None => Ok(None),
        Some(ParamValue::Real { value, .. }) => Ok(Some(*value)),
        Some(other) => Err(LowerError::InvalidParameter {
            part,
            param: name.into(),
            reason: format!("expected real parameter, got {}", other.kind_name()),
        }),
    }
}

fn optional_override_or_nonzero_real(
    doc: &Doc,
    part: PartId,
    name: &'static str,
) -> Result<Option<FiniteF64>, LowerError> {
    let Some(value) = optional_real(doc, part, name)? else {
        return Ok(None);
    };
    let overridden = doc
        .part_params(part)
        .is_some_and(|params| params.contains_key(name));
    if overridden || value.get() != 0.0 {
        Ok(Some(value))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omnia_doc::PartDefId;

    #[test]
    fn def_defaults_cache_handles_sparse_high_ids_without_dense_blowup() {
        let mut cache = DefDefaultsCache::default();
        let low = PartDefId(7);
        let high = PartDefId(1_000_000);
        let r = FiniteF64::new(10_000.0).expect("finite");
        cache.insert(
            low,
            CachedDefDefaults::Resistor {
                resistance: r,
                tc1: None,
            },
        );
        cache.insert(
            high,
            CachedDefDefaults::Resistor {
                resistance: r,
                tc1: None,
            },
        );
        assert!(matches!(
            cache.get(low),
            Some(CachedDefDefaults::Resistor { .. })
        ));
        assert!(matches!(
            cache.get(high),
            Some(CachedDefDefaults::Resistor { .. })
        ));
        assert!(cache.dense.len() <= 8);
        assert_eq!(cache.sparse.len(), 1);
    }
}
