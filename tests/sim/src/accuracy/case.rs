//! Typed accuracy case contracts, strict catalog validation, and tamper-evident reviewed anchors
//! (`EA0.2`, `EAD1`, `EAD2`, `EAD4`, `EAK1`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use num_complex::Complex64;
use omnia_doc::{ParamKind, PinRole};
use omnia_parts::Catalog;
use serde::{Deserialize, Serialize};

use crate::accuracy::{
    AccuracyTrace, AnalysisMethod, BudgetRegistry, CaseFamily, ClaimKind, ContentDigest,
    DigestError, PrecisionBound, ReferenceProvenance, SiUnit, SolverProfile, TraceSet,
    canonicalize_f64, is_valid_id_slug, sha256_canonical_json,
};

/// Current schema version for [`AccuracyCase`] and [`ReviewedAnchor`] documents.
pub const CASE_SCHEMA_VERSION: u32 = 1;

// ---------------------------------------------------------------------------------------------
// Case types
// ---------------------------------------------------------------------------------------------

/// One declared schematic net (`EAD2` §1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetDecl {
    pub id: String,
    pub is_ground: bool,
}

/// Physical terminal connection of one part pin to a declared net.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalConnection {
    pub pin_number: String,
    pub pin_name: String,
    pub net: String,
}

/// Typed parameter value preserving original prefixed spelling separately from canonical SI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ParamSpec {
    Real {
        canonical_si: f64,
        unit: SiUnit,
        raw_spelling: String,
    },
    Enum {
        value: String,
    },
    Int {
        value: i64,
    },
    Bool {
        value: bool,
    },
}

/// Named parameter assignment on a [`CasePart`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseParam {
    pub name: String,
    pub spec: ParamSpec,
}

/// One component instance specified independently of lowering internals (`EAD2` §1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CasePart {
    pub designator: String,
    pub catalog_key: String,
    #[serde(default)]
    pub model_revision: Option<String>,
    pub terminals: Vec<TerminalConnection>,
    #[serde(default)]
    pub intentionally_unconnected_pins: Vec<String>,
    #[serde(default)]
    pub params: Vec<CaseParam>,
}

/// Explicit initial condition in canonical SI units (`EAD2` §1, `EATC2`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InitialCondition {
    DeviceVoltage {
        designator: String,
        positive_pin: String,
        negative_pin: String,
        value: f64,
        unit: SiUnit,
    },
    DeviceCurrent {
        designator: String,
        from_pin: String,
        to_pin: String,
        value: f64,
        unit: SiUnit,
    },
    NodeVoltage {
        net: String,
        value: f64,
        unit: SiUnit,
    },
}

/// AC sweep scale declared in a case manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseAcSweep {
    Dec,
    Oct,
    Lin,
}

/// Named observation interval around a switching edge or event (`EAINV3`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventWindow {
    pub name: String,
    pub start_s: f64,
    pub stop_s: f64,
    pub unit: SiUnit,
}

/// Analysis specification carried on an [`AccuracyCase`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CaseAnalysis {
    Op,
    Dc {
        source_designator: String,
        start: f64,
        stop: f64,
        step: f64,
        unit: SiUnit,
    },
    Ac {
        sweep: CaseAcSweep,
        points: u32,
        f_start_hz: f64,
        f_stop_hz: f64,
        unit: SiUnit,
    },
    Tran {
        step_s: f64,
        stop_s: f64,
        start_s: f64,
        #[serde(default)]
        max_step_s: Option<f64>,
        uic: bool,
        unit: SiUnit,
        #[serde(default)]
        event_windows: Vec<EventWindow>,
    },
}

/// Sign convention for a terminal current probe (`EAD2`, `EATC1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CurrentDirection {
    /// Positive current enters the part at the named pin (passive sign convention).
    IntoPin,
    /// Positive current leaves the part at the named pin.
    OutOfPin,
}

/// Solver-independent physical probe target (`EAD2` §1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PhysicalProbeTarget {
    TerminalPairVoltage {
        pos_part: String,
        pos_pin: String,
        neg_part: String,
        neg_pin: String,
    },
    NetPairVoltage {
        pos_net: String,
        neg_net: String,
    },
    TerminalCurrent {
        part: String,
        pin: String,
        direction: CurrentDirection,
    },
    DevicePower {
        part: String,
    },
    TransferRatio {
        numerator_probe: String,
        denominator_probe: String,
    },
}

/// Named observation channel on an [`AccuracyCase`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseProbe {
    pub id: String,
    pub unit: SiUnit,
    pub target: PhysicalProbeTarget,
    #[serde(default)]
    pub requires_aux_zero_volt_sensor: bool,
}

/// Expected solver-stage error category for negative test cases (`EATC6`, `SD13`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpectedSolverErrorKind {
    SingularMatrix,
    NonConvergence,
    TimestepTooSmall,
    InvalidRequest,
}

/// Expected execution outcome of an [`AccuracyCase`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExpectedOutcome {
    Converged,
    ExpectedErcError { codes: Vec<String> },
    ExpectedSolverError { error_kind: ExpectedSolverErrorKind },
}

/// Binds one `(method, profile)` slice of an [`AccuracyCase`] to a frozen budget id.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetBinding {
    pub method: AnalysisMethod,
    pub profile: SolverProfile,
    pub budget_id: String,
}

/// Frozen, versioned electrical accuracy verification case (`EAD2` §1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccuracyCase {
    pub schema_version: u32,
    pub id: String,
    pub family: CaseFamily,
    pub title: String,
    pub source_derivation: String,
    pub temperature_c: f64,
    pub profiles: Vec<SolverProfile>,
    pub applicable_claims: BTreeSet<ClaimKind>,
    pub budget_bindings: Vec<BudgetBinding>,
    pub nets: Vec<NetDecl>,
    pub parts: Vec<CasePart>,
    #[serde(default)]
    pub initial_conditions: Vec<InitialCondition>,
    pub analysis: CaseAnalysis,
    pub probes: Vec<CaseProbe>,
    pub expected_outcome: ExpectedOutcome,
}

// ---------------------------------------------------------------------------------------------
// Case validation errors
// ---------------------------------------------------------------------------------------------

/// Strict validation errors for [`AccuracyCase`].
#[derive(Debug, Clone, PartialEq)]
pub enum CaseValidationError {
    UnsupportedSchemaVersion(u32),
    InvalidId(String),
    EmptyField(&'static str),
    InvalidTemperature(f64),
    DuplicateId {
        kind: &'static str,
        id: String,
    },
    DuplicateProfile(SolverProfile),
    InvalidGroundCount {
        expected: usize,
        found: usize,
    },
    EmptyCollection(&'static str),
    InvalidValue {
        context: String,
        reason: String,
    },
    IncompatibleUnit {
        context: String,
        expected: String,
        got: SiUnit,
    },
    UnmappedTerminal {
        context: String,
        detail: String,
    },
    UnknownCatalogPart {
        designator: String,
        catalog_key: String,
        reason: String,
    },
    UnknownParameter {
        designator: String,
        param: String,
    },
    ParameterTypeMismatch {
        designator: String,
        param: String,
        reason: String,
    },
    MissingModelRevision {
        designator: String,
        catalog_key: String,
    },
    ModelRevisionMismatch {
        designator: String,
        expected: String,
        got: String,
    },
    UnknownBudget {
        method: AnalysisMethod,
        budget_id: String,
    },
    BudgetMethodMismatch {
        budget_id: String,
        expected: AnalysisMethod,
        got: AnalysisMethod,
    },
    BudgetProfileMismatch {
        budget_id: String,
        expected: SolverProfile,
        got: SolverProfile,
    },
    Digest(DigestError),
}

impl fmt::Display for CaseValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedSchemaVersion(v) => {
                write!(
                    f,
                    "unsupported case schema_version {v} (expected {CASE_SCHEMA_VERSION})"
                )
            }
            Self::InvalidId(id) => write!(f, "invalid case id {id:?}"),
            Self::EmptyField(field) => write!(f, "case field {field} must not be empty"),
            Self::InvalidTemperature(t) => {
                write!(
                    f,
                    "invalid case temperature_c {t}: must be finite and > -273.15"
                )
            }
            Self::DuplicateId { kind, id } => write!(f, "duplicate {kind} id {id:?}"),
            Self::DuplicateProfile(p) => write!(f, "duplicate solver profile {p:?}"),
            Self::InvalidGroundCount { expected, found } => {
                write!(f, "case requires {expected} ground net(s), found {found}")
            }
            Self::EmptyCollection(name) => write!(f, "case collection {name} must not be empty"),
            Self::InvalidValue { context, reason } => write!(f, "invalid {context}: {reason}"),
            Self::IncompatibleUnit {
                context,
                expected,
                got,
            } => write!(
                f,
                "incompatible unit for {context}: expected {expected}, got {got}"
            ),
            Self::UnmappedTerminal { context, detail } => {
                write!(f, "unmapped terminal in {context}: {detail}")
            }
            Self::UnknownCatalogPart {
                designator,
                catalog_key,
                reason,
            } => write!(
                f,
                "part {designator} catalog key {catalog_key:?} could not be resolved: {reason}"
            ),
            Self::UnknownParameter { designator, param } => {
                write!(f, "part {designator} declares unknown parameter {param:?}")
            }
            Self::ParameterTypeMismatch {
                designator,
                param,
                reason,
            } => write!(
                f,
                "part {designator} parameter {param:?} mismatch: {reason}"
            ),
            Self::MissingModelRevision {
                designator,
                catalog_key,
            } => write!(
                f,
                "model/subckt part {designator} ({catalog_key}) must pin model_revision"
            ),
            Self::ModelRevisionMismatch {
                designator,
                expected,
                got,
            } => write!(
                f,
                "part {designator} model_revision {got:?} does not match catalog hash {expected:?}"
            ),
            Self::UnknownBudget { method, budget_id } => write!(
                f,
                "case binds method {method:?} to unknown budget id {budget_id:?}"
            ),
            Self::BudgetMethodMismatch {
                budget_id,
                expected,
                got,
            } => write!(
                f,
                "budget {budget_id:?} is for method {got:?}, expected {expected:?}"
            ),
            Self::BudgetProfileMismatch {
                budget_id,
                expected,
                got,
            } => write!(
                f,
                "budget {budget_id:?} is for profile {got:?}, expected {expected:?}"
            ),
            Self::Digest(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl std::error::Error for CaseValidationError {}

impl From<DigestError> for CaseValidationError {
    fn from(value: DigestError) -> Self {
        Self::Digest(value)
    }
}

// ---------------------------------------------------------------------------------------------
// Case validation & hashing
// ---------------------------------------------------------------------------------------------

impl AccuracyCase {
    /// Performs strict structural, unit, duplicate-id, and internal terminal validation.
    pub fn validate(&self) -> Result<(), CaseValidationError> {
        if self.schema_version != CASE_SCHEMA_VERSION {
            return Err(CaseValidationError::UnsupportedSchemaVersion(
                self.schema_version,
            ));
        }
        if !is_valid_id_slug(&self.id) {
            return Err(CaseValidationError::InvalidId(self.id.clone()));
        }
        if self.title.trim().is_empty() {
            return Err(CaseValidationError::EmptyField("title"));
        }
        if self.source_derivation.trim().is_empty() {
            return Err(CaseValidationError::EmptyField("source_derivation"));
        }
        if !self.temperature_c.is_finite() || self.temperature_c <= -273.15 {
            return Err(CaseValidationError::InvalidTemperature(self.temperature_c));
        }
        if self.profiles.is_empty() {
            return Err(CaseValidationError::EmptyCollection("profiles"));
        }
        let mut seen_profiles = BTreeSet::new();
        for &profile in &self.profiles {
            if !seen_profiles.insert(profile) {
                return Err(CaseValidationError::DuplicateProfile(profile));
            }
        }
        if self.applicable_claims.is_empty() {
            return Err(CaseValidationError::EmptyCollection("applicable_claims"));
        }
        if self.budget_bindings.is_empty() {
            return Err(CaseValidationError::EmptyCollection("budget_bindings"));
        }
        let mut seen_bindings = BTreeSet::new();
        let mut bound_profiles = BTreeSet::new();
        for binding in &self.budget_bindings {
            if !is_valid_id_slug(&binding.budget_id) {
                return Err(CaseValidationError::InvalidValue {
                    context: format!(
                        "budget_bindings[{:?}, {:?}]",
                        binding.method, binding.profile
                    ),
                    reason: format!("invalid budget id {:?}", binding.budget_id),
                });
            }
            if !seen_profiles.contains(&binding.profile) {
                return Err(CaseValidationError::InvalidValue {
                    context: format!(
                        "budget_bindings[{:?}, {:?}]",
                        binding.method, binding.profile
                    ),
                    reason: format!(
                        "binding profile {:?} is not declared in case.profiles",
                        binding.profile
                    ),
                });
            }
            if !seen_bindings.insert((binding.method, binding.profile)) {
                return Err(CaseValidationError::DuplicateId {
                    kind: "budget_binding",
                    id: format!("{:?}:{:?}", binding.method, binding.profile),
                });
            }
            bound_profiles.insert(binding.profile);
        }
        for &profile in &self.profiles {
            if !bound_profiles.contains(&profile) {
                return Err(CaseValidationError::InvalidValue {
                    context: "budget_bindings".to_owned(),
                    reason: format!("profile {profile:?} has no budget binding"),
                });
            }
        }
        if self.nets.is_empty() {
            return Err(CaseValidationError::EmptyCollection("nets"));
        }
        let mut net_map: BTreeMap<String, bool> = BTreeMap::new();
        let mut ground_count = 0usize;
        for net in &self.nets {
            if net.id.trim().is_empty() {
                return Err(CaseValidationError::EmptyField("nets[].id"));
            }
            let key = net.id.to_ascii_lowercase();
            if net_map.insert(key, net.is_ground).is_some() {
                return Err(CaseValidationError::DuplicateId {
                    kind: "net",
                    id: net.id.clone(),
                });
            }
            if net.is_ground {
                ground_count += 1;
            }
        }
        let is_expected_erc = matches!(
            self.expected_outcome,
            ExpectedOutcome::ExpectedErcError { .. }
        );
        if !is_expected_erc && ground_count != 1 {
            return Err(CaseValidationError::InvalidGroundCount {
                expected: 1,
                found: ground_count,
            });
        }
        if self.parts.is_empty() {
            return Err(CaseValidationError::EmptyCollection("parts"));
        }
        let mut part_pins: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for part in &self.parts {
            if part.designator.trim().is_empty() {
                return Err(CaseValidationError::EmptyField("parts[].designator"));
            }
            if part.catalog_key.trim().is_empty() {
                return Err(CaseValidationError::EmptyField("parts[].catalog_key"));
            }
            let part_key = part.designator.to_ascii_lowercase();
            if part_pins.contains_key(&part_key) {
                return Err(CaseValidationError::DuplicateId {
                    kind: "part",
                    id: part.designator.clone(),
                });
            }
            if part.terminals.is_empty() {
                return Err(CaseValidationError::UnmappedTerminal {
                    context: format!("part {}", part.designator),
                    detail: "terminals list is empty".to_owned(),
                });
            }
            if !is_expected_erc && !part.intentionally_unconnected_pins.is_empty() {
                return Err(CaseValidationError::UnmappedTerminal {
                    context: format!("part {}", part.designator),
                    detail: "intentionally_unconnected_pins is only permitted on expected_erc_error cases".to_owned(),
                });
            }
            let mut pin_numbers = BTreeSet::new();
            let mut pin_names = BTreeSet::new();
            for term in &part.terminals {
                if term.pin_number.trim().is_empty() || term.pin_name.trim().is_empty() {
                    return Err(CaseValidationError::EmptyField("parts[].terminals[]"));
                }
                if !pin_numbers.insert(term.pin_number.clone()) {
                    return Err(CaseValidationError::DuplicateId {
                        kind: "pin_number",
                        id: format!("{}:{}", part.designator, term.pin_number),
                    });
                }
                if !pin_names.insert(term.pin_name.to_ascii_lowercase()) {
                    return Err(CaseValidationError::DuplicateId {
                        kind: "pin_name",
                        id: format!("{}:{}", part.designator, term.pin_name),
                    });
                }
                if !net_map.contains_key(&term.net.to_ascii_lowercase()) {
                    return Err(CaseValidationError::UnmappedTerminal {
                        context: format!("part {} pin {}", part.designator, term.pin_number),
                        detail: format!("references undeclared net {:?}", term.net),
                    });
                }
            }
            let mut param_names = BTreeSet::new();
            for param in &part.params {
                if param.name.trim().is_empty() {
                    return Err(CaseValidationError::EmptyField("parts[].params[].name"));
                }
                if !param_names.insert(param.name.clone()) {
                    return Err(CaseValidationError::DuplicateId {
                        kind: "param",
                        id: format!("{}:{}", part.designator, param.name),
                    });
                }
                match &param.spec {
                    ParamSpec::Real {
                        canonical_si,
                        raw_spelling,
                        ..
                    } => {
                        if !canonical_si.is_finite() {
                            return Err(CaseValidationError::InvalidValue {
                                context: format!("part {} param {}", part.designator, param.name),
                                reason: format!("canonical_si must be finite, got {canonical_si}"),
                            });
                        }
                        if raw_spelling.trim().is_empty() {
                            return Err(CaseValidationError::EmptyField(
                                "parts[].params[].raw_spelling",
                            ));
                        }
                    }
                    ParamSpec::Enum { value } => {
                        if value.trim().is_empty() {
                            return Err(CaseValidationError::EmptyField("parts[].params[].value"));
                        }
                    }
                    ParamSpec::Int { .. } | ParamSpec::Bool { .. } => {}
                }
            }
            part_pins.insert(part_key, pin_numbers);
        }

        // Validate initial conditions.
        for (idx, ic) in self.initial_conditions.iter().enumerate() {
            match ic {
                InitialCondition::DeviceVoltage {
                    designator,
                    positive_pin,
                    negative_pin,
                    value,
                    unit,
                } => {
                    if *unit != SiUnit::Volt {
                        return Err(CaseValidationError::IncompatibleUnit {
                            context: format!("initial_conditions[{idx}]"),
                            expected: "V".to_owned(),
                            got: *unit,
                        });
                    }
                    if !value.is_finite() {
                        return Err(CaseValidationError::InvalidValue {
                            context: format!("initial_conditions[{idx}]"),
                            reason: format!("value must be finite, got {value}"),
                        });
                    }
                    require_part_pin(&part_pins, designator, positive_pin, "initial_condition+")?;
                    require_part_pin(&part_pins, designator, negative_pin, "initial_condition-")?;
                }
                InitialCondition::DeviceCurrent {
                    designator,
                    from_pin,
                    to_pin,
                    value,
                    unit,
                } => {
                    if *unit != SiUnit::Ampere {
                        return Err(CaseValidationError::IncompatibleUnit {
                            context: format!("initial_conditions[{idx}]"),
                            expected: "A".to_owned(),
                            got: *unit,
                        });
                    }
                    if !value.is_finite() {
                        return Err(CaseValidationError::InvalidValue {
                            context: format!("initial_conditions[{idx}]"),
                            reason: format!("value must be finite, got {value}"),
                        });
                    }
                    require_part_pin(&part_pins, designator, from_pin, "initial_condition_from")?;
                    require_part_pin(&part_pins, designator, to_pin, "initial_condition_to")?;
                }
                InitialCondition::NodeVoltage { net, value, unit } => {
                    if *unit != SiUnit::Volt {
                        return Err(CaseValidationError::IncompatibleUnit {
                            context: format!("initial_conditions[{idx}]"),
                            expected: "V".to_owned(),
                            got: *unit,
                        });
                    }
                    if !value.is_finite() {
                        return Err(CaseValidationError::InvalidValue {
                            context: format!("initial_conditions[{idx}]"),
                            reason: format!("value must be finite, got {value}"),
                        });
                    }
                    if !net_map.contains_key(&net.to_ascii_lowercase()) {
                        return Err(CaseValidationError::UnmappedTerminal {
                            context: format!("initial_conditions[{idx}]"),
                            detail: format!("references undeclared net {net:?}"),
                        });
                    }
                }
            }
        }

        // Validate analysis.
        match &self.analysis {
            CaseAnalysis::Op => {}
            CaseAnalysis::Dc {
                source_designator,
                start,
                stop,
                step,
                unit,
            } => {
                if !matches!(*unit, SiUnit::Volt | SiUnit::Ampere) {
                    return Err(CaseValidationError::IncompatibleUnit {
                        context: "analysis.dc".to_owned(),
                        expected: "V or A".to_owned(),
                        got: *unit,
                    });
                }
                if !part_pins.contains_key(&source_designator.to_ascii_lowercase()) {
                    return Err(CaseValidationError::UnmappedTerminal {
                        context: "analysis.dc".to_owned(),
                        detail: format!("references undeclared source part {source_designator:?}"),
                    });
                }
                if !start.is_finite() || !stop.is_finite() || !step.is_finite() || *step == 0.0 {
                    return Err(CaseValidationError::InvalidValue {
                        context: "analysis.dc".to_owned(),
                        reason: "start/stop/step must be finite and step != 0".to_owned(),
                    });
                }
                let span = stop - start;
                if span != 0.0 && span.signum() != step.signum() {
                    return Err(CaseValidationError::InvalidValue {
                        context: "analysis.dc".to_owned(),
                        reason: format!(
                            "step sign ({step}) does not move from start ({start}) to stop ({stop})"
                        ),
                    });
                }
            }
            CaseAnalysis::Ac {
                points,
                f_start_hz,
                f_stop_hz,
                unit,
                ..
            } => {
                if *unit != SiUnit::Hertz {
                    return Err(CaseValidationError::IncompatibleUnit {
                        context: "analysis.ac".to_owned(),
                        expected: "Hz".to_owned(),
                        got: *unit,
                    });
                }
                if *points == 0
                    || !f_start_hz.is_finite()
                    || !f_stop_hz.is_finite()
                    || *f_start_hz <= 0.0
                    || *f_stop_hz < *f_start_hz
                {
                    return Err(CaseValidationError::InvalidValue {
                        context: "analysis.ac".to_owned(),
                        reason: "require points >= 1 and 0 < f_start_hz <= f_stop_hz".to_owned(),
                    });
                }
            }
            CaseAnalysis::Tran {
                step_s,
                stop_s,
                start_s,
                max_step_s,
                unit,
                event_windows,
                ..
            } => {
                if *unit != SiUnit::Second {
                    return Err(CaseValidationError::IncompatibleUnit {
                        context: "analysis.tran".to_owned(),
                        expected: "s".to_owned(),
                        got: *unit,
                    });
                }
                if !step_s.is_finite()
                    || *step_s <= 0.0
                    || !start_s.is_finite()
                    || !stop_s.is_finite()
                    || *start_s < 0.0
                    || *stop_s <= *start_s
                {
                    return Err(CaseValidationError::InvalidValue {
                        context: "analysis.tran".to_owned(),
                        reason: "require step_s > 0 and 0 <= start_s < stop_s".to_owned(),
                    });
                }
                if let Some(hmax) = max_step_s
                    && (!hmax.is_finite() || *hmax <= 0.0)
                {
                    return Err(CaseValidationError::InvalidValue {
                        context: "analysis.tran.max_step_s".to_owned(),
                        reason: format!("max_step_s must be finite and > 0, got {hmax}"),
                    });
                }
                let mut window_names = BTreeSet::new();
                for w in event_windows {
                    if !is_valid_id_slug(&w.name) {
                        return Err(CaseValidationError::InvalidValue {
                            context: "analysis.tran.event_windows".to_owned(),
                            reason: format!("invalid event window name {:?}", w.name),
                        });
                    }
                    if !window_names.insert(w.name.clone()) {
                        return Err(CaseValidationError::DuplicateId {
                            kind: "event_window",
                            id: w.name.clone(),
                        });
                    }
                    if w.unit != SiUnit::Second {
                        return Err(CaseValidationError::IncompatibleUnit {
                            context: format!("event_window {}", w.name),
                            expected: "s".to_owned(),
                            got: w.unit,
                        });
                    }
                    if !w.start_s.is_finite()
                        || !w.stop_s.is_finite()
                        || w.start_s < *start_s
                        || w.stop_s > *stop_s
                        || w.stop_s <= w.start_s
                    {
                        return Err(CaseValidationError::InvalidValue {
                            context: format!("event_window {}", w.name),
                            reason: "event window must satisfy analysis start_s <= w.start_s < w.stop_s <= analysis stop_s".to_owned(),
                        });
                    }
                }
            }
        }

        // Validate probes (pass 1: ids & direct references).
        if self.probes.is_empty() {
            return Err(CaseValidationError::EmptyCollection("probes"));
        }
        let mut probe_ids = BTreeSet::new();
        for probe in &self.probes {
            if !is_valid_id_slug(&probe.id) {
                return Err(CaseValidationError::InvalidValue {
                    context: "probes[].id".to_owned(),
                    reason: format!("invalid probe id {:?}", probe.id),
                });
            }
            if !probe_ids.insert(probe.id.clone()) {
                return Err(CaseValidationError::DuplicateId {
                    kind: "probe",
                    id: probe.id.clone(),
                });
            }
            match &probe.target {
                PhysicalProbeTarget::TerminalPairVoltage {
                    pos_part,
                    pos_pin,
                    neg_part,
                    neg_pin,
                } => {
                    if probe.unit != SiUnit::Volt {
                        return Err(CaseValidationError::IncompatibleUnit {
                            context: format!("probe {}", probe.id),
                            expected: "V".to_owned(),
                            got: probe.unit,
                        });
                    }
                    require_part_pin(&part_pins, pos_part, pos_pin, &probe.id)?;
                    require_part_pin(&part_pins, neg_part, neg_pin, &probe.id)?;
                }
                PhysicalProbeTarget::NetPairVoltage { pos_net, neg_net } => {
                    if probe.unit != SiUnit::Volt {
                        return Err(CaseValidationError::IncompatibleUnit {
                            context: format!("probe {}", probe.id),
                            expected: "V".to_owned(),
                            got: probe.unit,
                        });
                    }
                    if !net_map.contains_key(&pos_net.to_ascii_lowercase()) {
                        return Err(CaseValidationError::UnmappedTerminal {
                            context: format!("probe {}", probe.id),
                            detail: format!("pos_net {pos_net:?} is not declared"),
                        });
                    }
                    if !net_map.contains_key(&neg_net.to_ascii_lowercase()) {
                        return Err(CaseValidationError::UnmappedTerminal {
                            context: format!("probe {}", probe.id),
                            detail: format!("neg_net {neg_net:?} is not declared"),
                        });
                    }
                }
                PhysicalProbeTarget::TerminalCurrent { part, pin, .. } => {
                    if probe.unit != SiUnit::Ampere {
                        return Err(CaseValidationError::IncompatibleUnit {
                            context: format!("probe {}", probe.id),
                            expected: "A".to_owned(),
                            got: probe.unit,
                        });
                    }
                    require_part_pin(&part_pins, part, pin, &probe.id)?;
                }
                PhysicalProbeTarget::DevicePower { part } => {
                    if probe.unit != SiUnit::Watt {
                        return Err(CaseValidationError::IncompatibleUnit {
                            context: format!("probe {}", probe.id),
                            expected: "W".to_owned(),
                            got: probe.unit,
                        });
                    }
                    if !part_pins.contains_key(&part.to_ascii_lowercase()) {
                        return Err(CaseValidationError::UnmappedTerminal {
                            context: format!("probe {}", probe.id),
                            detail: format!("references undeclared part {part:?}"),
                        });
                    }
                }
                PhysicalProbeTarget::TransferRatio { .. } => {
                    if !matches!(
                        probe.unit,
                        SiUnit::Dimensionless | SiUnit::Decibel | SiUnit::Degree
                    ) {
                        return Err(CaseValidationError::IncompatibleUnit {
                            context: format!("probe {}", probe.id),
                            expected: "1, dB, or deg".to_owned(),
                            got: probe.unit,
                        });
                    }
                }
            }
        }
        // Pass 2: transfer-ratio cross-probe references.
        for probe in &self.probes {
            if let PhysicalProbeTarget::TransferRatio {
                numerator_probe,
                denominator_probe,
            } = &probe.target
            {
                if numerator_probe == &probe.id || denominator_probe == &probe.id {
                    return Err(CaseValidationError::InvalidValue {
                        context: format!("probe {}", probe.id),
                        reason: "transfer_ratio cannot reference itself".to_owned(),
                    });
                }
                if !probe_ids.contains(numerator_probe) {
                    return Err(CaseValidationError::UnmappedTerminal {
                        context: format!("probe {}", probe.id),
                        detail: format!("numerator_probe {numerator_probe:?} does not exist"),
                    });
                }
                if !probe_ids.contains(denominator_probe) {
                    return Err(CaseValidationError::UnmappedTerminal {
                        context: format!("probe {}", probe.id),
                        detail: format!("denominator_probe {denominator_probe:?} does not exist"),
                    });
                }
            }
        }

        if let ExpectedOutcome::ExpectedErcError { codes } = &self.expected_outcome
            && codes.is_empty()
        {
            return Err(CaseValidationError::EmptyCollection(
                "expected_outcome.codes",
            ));
        }

        Ok(())
    }

    /// Validates this case against a concrete [`Catalog`], verifying every catalog pin is mapped
    /// with matching `(pin_number, pin_name)`, parameter names/kinds match, and model/subckt
    /// parts pin `model_revision`.
    pub fn validate_against_catalog(&self, catalog: &Catalog) -> Result<(), CaseValidationError> {
        self.validate()?;
        let is_expected_erc = matches!(
            self.expected_outcome,
            ExpectedOutcome::ExpectedErcError { .. }
        );

        for part in &self.parts {
            let def = catalog.resolve(&part.catalog_key).map_err(|err| {
                CaseValidationError::UnknownCatalogPart {
                    designator: part.designator.clone(),
                    catalog_key: part.catalog_key.clone(),
                    reason: err.to_string(),
                }
            })?;
            let embedded = &def.embedded;

            // Collect implicit supply pin indices (permitted to be omitted).
            let mut implicit_indices = BTreeSet::new();
            if let Some(supply) = embedded.sim.supply()
                && supply.implicit.is_some()
            {
                implicit_indices.insert(supply.pos as usize);
                implicit_indices.insert(supply.neg as usize);
            }

            let mut catalog_pins_by_num: BTreeMap<&str, (&str, PinRole, bool)> = BTreeMap::new();
            for (idx, pin) in embedded.pins.iter().enumerate() {
                let is_implicit = implicit_indices.contains(&idx);
                catalog_pins_by_num.insert(
                    pin.number.as_ref(),
                    (pin.name.as_ref(), pin.role, is_implicit),
                );
            }

            let mut mapped_numbers = BTreeSet::new();
            for term in &part.terminals {
                let Some(&(expected_name, _, _)) =
                    catalog_pins_by_num.get(term.pin_number.as_str())
                else {
                    return Err(CaseValidationError::UnmappedTerminal {
                        context: format!("part {} ({})", part.designator, part.catalog_key),
                        detail: format!("unknown catalog pin number {:?}", term.pin_number),
                    });
                };
                if !expected_name.eq_ignore_ascii_case(&term.pin_name) {
                    return Err(CaseValidationError::UnmappedTerminal {
                        context: format!("part {} ({})", part.designator, part.catalog_key),
                        detail: format!(
                            "pin {} name mismatch: catalog expects {:?}, case specifies {:?}",
                            term.pin_number, expected_name, term.pin_name
                        ),
                    });
                }
                mapped_numbers.insert(term.pin_number.as_str());
            }

            let intentional: BTreeSet<&str> = part
                .intentionally_unconnected_pins
                .iter()
                .map(String::as_str)
                .collect();
            for &pin_num in &intentional {
                if !catalog_pins_by_num.contains_key(pin_num) {
                    return Err(CaseValidationError::UnmappedTerminal {
                        context: format!("part {} ({})", part.designator, part.catalog_key),
                        detail: format!(
                            "intentionally_unconnected_pins references unknown pin {pin_num:?}"
                        ),
                    });
                }
            }

            for (&pin_num, &(_, role, is_implicit)) in &catalog_pins_by_num {
                if role == PinRole::NoConnect || is_implicit {
                    continue;
                }
                if !mapped_numbers.contains(pin_num)
                    && !(is_expected_erc && intentional.contains(pin_num))
                {
                    return Err(CaseValidationError::UnmappedTerminal {
                        context: format!("part {} ({})", part.designator, part.catalog_key),
                        detail: format!(
                            "required catalog pin {pin_num:?} is not mapped to any net"
                        ),
                    });
                }
            }

            // Validate parameter names and kinds.
            for param in &part.params {
                let Some(def_param) = embedded
                    .params
                    .iter()
                    .find(|p| p.name.as_ref() == param.name.as_str())
                else {
                    return Err(CaseValidationError::UnknownParameter {
                        designator: part.designator.clone(),
                        param: param.name.clone(),
                    });
                };
                match (&param.spec, &def_param.kind) {
                    (
                        ParamSpec::Real { unit, .. },
                        ParamKind::Real {
                            unit: Some(def_unit),
                            ..
                        },
                    ) => {
                        if def_unit.as_ref() != unit.as_str() {
                            return Err(CaseValidationError::ParameterTypeMismatch {
                                designator: part.designator.clone(),
                                param: param.name.clone(),
                                reason: format!(
                                    "unit mismatch: catalog expects {:?}, case specifies {}",
                                    def_unit, unit
                                ),
                            });
                        }
                    }
                    (ParamSpec::Real { .. }, ParamKind::Real { unit: None, .. }) => {}
                    (ParamSpec::Enum { value }, ParamKind::Enum(variants)) => {
                        if !variants.iter().any(|v| v.as_ref() == value.as_str()) {
                            return Err(CaseValidationError::ParameterTypeMismatch {
                                designator: part.designator.clone(),
                                param: param.name.clone(),
                                reason: format!("enum value {value:?} not in catalog variants"),
                            });
                        }
                    }
                    (ParamSpec::Int { .. }, ParamKind::Int { .. }) => {}
                    (ParamSpec::Bool { .. }, ParamKind::Bool) => {}
                    (spec, kind) => {
                        return Err(CaseValidationError::ParameterTypeMismatch {
                            designator: part.designator.clone(),
                            param: param.name.clone(),
                            reason: format!("incompatible spec {spec:?} for catalog kind {kind:?}"),
                        });
                    }
                }
            }

            // Validate model revision for model/subckt parts.
            if embedded.sim.spice().is_some() {
                let Some(rev) = part.model_revision.as_deref().map(str::trim) else {
                    return Err(CaseValidationError::MissingModelRevision {
                        designator: part.designator.clone(),
                        catalog_key: part.catalog_key.clone(),
                    });
                };
                if rev.is_empty() {
                    return Err(CaseValidationError::MissingModelRevision {
                        designator: part.designator.clone(),
                        catalog_key: part.catalog_key.clone(),
                    });
                }
                if rev.len() == 64 && rev.bytes().all(|b| b.is_ascii_hexdigit()) {
                    let expected_hex = crate::accuracy::encode_hex_lower(&def.content_hash.0);
                    if !rev.eq_ignore_ascii_case(&expected_hex) {
                        return Err(CaseValidationError::ModelRevisionMismatch {
                            designator: part.designator.clone(),
                            expected: expected_hex,
                            got: rev.to_owned(),
                        });
                    }
                }
            }
        }
        Ok(())
    }

    /// Checks every bound budget id exists in `budgets` and matches its [`AnalysisMethod`] and
    /// [`SolverProfile`].
    pub fn validate_with_budgets(
        &self,
        budgets: &BudgetRegistry,
    ) -> Result<(), CaseValidationError> {
        self.validate()?;
        for binding in &self.budget_bindings {
            let entry = budgets.get(&binding.budget_id).ok_or_else(|| {
                CaseValidationError::UnknownBudget {
                    method: binding.method,
                    budget_id: binding.budget_id.clone(),
                }
            })?;
            if entry.method != binding.method {
                return Err(CaseValidationError::BudgetMethodMismatch {
                    budget_id: binding.budget_id.clone(),
                    expected: binding.method,
                    got: entry.method,
                });
            }
            if entry.profile != binding.profile {
                return Err(CaseValidationError::BudgetProfileMismatch {
                    budget_id: binding.budget_id.clone(),
                    expected: binding.profile,
                    got: entry.profile,
                });
            }
        }
        Ok(())
    }

    /// Computes the canonical SHA-256 digest after validating and normalizing `-0.0` floats.
    pub fn canonical_digest(&self) -> Result<ContentDigest, CaseValidationError> {
        self.validate()?;
        let mut canonical = self.clone();
        canonical.temperature_c = canonicalize_f64(canonical.temperature_c)?;
        for part in &mut canonical.parts {
            for param in &mut part.params {
                if let ParamSpec::Real { canonical_si, .. } = &mut param.spec {
                    *canonical_si = canonicalize_f64(*canonical_si)?;
                }
            }
        }
        for ic in &mut canonical.initial_conditions {
            match ic {
                InitialCondition::DeviceVoltage { value, .. }
                | InitialCondition::DeviceCurrent { value, .. }
                | InitialCondition::NodeVoltage { value, .. } => {
                    *value = canonicalize_f64(*value)?;
                }
            }
        }
        match &mut canonical.analysis {
            CaseAnalysis::Op => {}
            CaseAnalysis::Dc {
                start, stop, step, ..
            } => {
                *start = canonicalize_f64(*start)?;
                *stop = canonicalize_f64(*stop)?;
                *step = canonicalize_f64(*step)?;
            }
            CaseAnalysis::Ac {
                f_start_hz,
                f_stop_hz,
                ..
            } => {
                *f_start_hz = canonicalize_f64(*f_start_hz)?;
                *f_stop_hz = canonicalize_f64(*f_stop_hz)?;
            }
            CaseAnalysis::Tran {
                step_s,
                stop_s,
                start_s,
                max_step_s,
                event_windows,
                ..
            } => {
                *step_s = canonicalize_f64(*step_s)?;
                *stop_s = canonicalize_f64(*stop_s)?;
                *start_s = canonicalize_f64(*start_s)?;
                if let Some(hmax) = max_step_s {
                    *hmax = canonicalize_f64(*hmax)?;
                }
                for w in event_windows {
                    w.start_s = canonicalize_f64(w.start_s)?;
                    w.stop_s = canonicalize_f64(w.stop_s)?;
                }
            }
        }
        Ok(sha256_canonical_json("omnia-accuracy:case:v1", &canonical)?)
    }
}

fn require_part_pin(
    part_pins: &BTreeMap<String, BTreeSet<String>>,
    designator: &str,
    pin: &str,
    context: &str,
) -> Result<(), CaseValidationError> {
    let key = designator.to_ascii_lowercase();
    let Some(pins) = part_pins.get(&key) else {
        return Err(CaseValidationError::UnmappedTerminal {
            context: context.to_owned(),
            detail: format!("references undeclared part {designator:?}"),
        });
    };
    if !pins.contains(pin) {
        return Err(CaseValidationError::UnmappedTerminal {
            context: context.to_owned(),
            detail: format!("part {designator:?} has no mapped pin {pin:?}"),
        });
    }
    Ok(())
}

/// Validates every case in a slice and rejects duplicate case IDs.
pub fn validate_case_collection(cases: &[AccuracyCase]) -> Result<(), CaseValidationError> {
    let mut seen = BTreeSet::new();
    for case in cases {
        case.validate()?;
        if !seen.insert(case.id.clone()) {
            return Err(CaseValidationError::DuplicateId {
                kind: "case",
                id: case.id.clone(),
            });
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Reviewed literal anchors & tamper detection (EAD2 §3, EAD4)
// ---------------------------------------------------------------------------------------------

/// One frozen input constraint recorded inside a [`ReviewedAnchor`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AnchorInput {
    PartParam {
        designator: String,
        param: String,
        canonical_si: f64,
        unit: SiUnit,
    },
    TerminalConnection {
        designator: String,
        pin_number: String,
        net: String,
    },
    InitialCondition {
        designator: Option<String>,
        net: Option<String>,
        value: f64,
        unit: SiUnit,
    },
    TemperatureC {
        value: f64,
        unit: SiUnit,
    },
    AnalysisBoundary {
        name: String,
        value: f64,
        unit: SiUnit,
    },
}

/// Expected signed literal value inside an [`AnchorPoint`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AnchorValue {
    Real { value: f64, unit: SiUnit },
    Complex { re: f64, im: f64, unit: SiUnit },
    Error { outcome: ExpectedOutcome },
}

/// One reviewed literal check point (`EAD2` §3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnchorPoint {
    pub probe_id: String,
    pub axis_point: f64,
    pub axis_unit: SiUnit,
    pub expected: AnchorValue,
    pub rounding_bound: f64,
    pub rounding_unit: SiUnit,
}

/// Independently reviewed literal anchor sealed by SHA-256 (`EAD2` §3, `EAD4`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewedAnchor {
    pub schema_version: u32,
    pub anchor_id: String,
    pub case_id: String,
    pub provenance: ReferenceProvenance,
    #[serde(default)]
    pub expected_case_digest: Option<ContentDigest>,
    pub frozen_inputs: Vec<AnchorInput>,
    pub points: Vec<AnchorPoint>,
    pub sealed_digest: ContentDigest,
}

/// Errors produced by [`ReviewedAnchor`] sealing and verification.
#[derive(Debug, Clone, PartialEq)]
pub enum AnchorError {
    UnsupportedSchemaVersion(u32),
    InvalidAnchor(String),
    TamperedSeal {
        anchor_id: String,
        expected: ContentDigest,
        actual: ContentDigest,
    },
    CaseIdMismatch {
        anchor_case: String,
        actual_case: String,
    },
    CaseDigestMismatch {
        expected: ContentDigest,
        actual: ContentDigest,
    },
    InputMismatch {
        detail: String,
    },
    ReferenceMismatch {
        probe_id: String,
        axis_point: f64,
        detail: String,
    },
    BundleMutated {
        field: &'static str,
        expected: String,
        actual: String,
    },
    CaseValidation(CaseValidationError),
    Digest(DigestError),
}

impl fmt::Display for AnchorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedSchemaVersion(v) => write!(
                f,
                "unsupported anchor schema_version {v} (expected {CASE_SCHEMA_VERSION})"
            ),
            Self::InvalidAnchor(reason) => write!(f, "invalid reviewed anchor: {reason}"),
            Self::TamperedSeal {
                anchor_id,
                expected,
                actual,
            } => write!(
                f,
                "reviewed anchor {anchor_id:?} seal mismatch: expected {expected}, computed {actual}"
            ),
            Self::CaseIdMismatch {
                anchor_case,
                actual_case,
            } => write!(
                f,
                "anchor targets case {anchor_case:?}, got case {actual_case:?}"
            ),
            Self::CaseDigestMismatch { expected, actual } => write!(
                f,
                "case digest mismatch against anchor: expected {expected}, got {actual}"
            ),
            Self::InputMismatch { detail } => write!(f, "anchor input mismatch: {detail}"),
            Self::ReferenceMismatch {
                probe_id,
                axis_point,
                detail,
            } => write!(
                f,
                "reference mismatch against anchor for probe {probe_id:?} at {axis_point}: {detail}"
            ),
            Self::BundleMutated {
                field,
                expected,
                actual,
            } => write!(
                f,
                "frozen EAD4 bundle field {field} mutated: expected {expected}, got {actual}"
            ),
            Self::CaseValidation(err) => fmt::Display::fmt(err, f),
            Self::Digest(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl std::error::Error for AnchorError {}

impl From<CaseValidationError> for AnchorError {
    fn from(value: CaseValidationError) -> Self {
        Self::CaseValidation(value)
    }
}

impl From<DigestError> for AnchorError {
    fn from(value: DigestError) -> Self {
        Self::Digest(value)
    }
}

#[derive(Serialize)]
struct AnchorSealPayload<'a> {
    schema_version: u32,
    anchor_id: &'a str,
    case_id: &'a str,
    provenance: &'a ReferenceProvenance,
    expected_case_digest: &'a Option<ContentDigest>,
    frozen_inputs: &'a [AnchorInput],
    points: &'a [AnchorPoint],
}

impl ReviewedAnchor {
    /// Validates every field and computes the canonical seal over everything except `sealed_digest`.
    pub fn compute_seal(&self) -> Result<ContentDigest, AnchorError> {
        if self.schema_version != CASE_SCHEMA_VERSION {
            return Err(AnchorError::UnsupportedSchemaVersion(self.schema_version));
        }
        if !is_valid_id_slug(&self.anchor_id) {
            return Err(AnchorError::InvalidAnchor(format!(
                "invalid anchor_id {:?}",
                self.anchor_id
            )));
        }
        if !is_valid_id_slug(&self.case_id) {
            return Err(AnchorError::InvalidAnchor(format!(
                "invalid case_id {:?}",
                self.case_id
            )));
        }
        self.provenance
            .validate()
            .map_err(|err| AnchorError::InvalidAnchor(err.to_string()))?;
        if self.frozen_inputs.is_empty() {
            return Err(AnchorError::InvalidAnchor(
                "frozen_inputs must not be empty".to_owned(),
            ));
        }
        if self.points.is_empty() {
            return Err(AnchorError::InvalidAnchor(
                "points must not be empty".to_owned(),
            ));
        }

        let mut canonical_inputs = Vec::with_capacity(self.frozen_inputs.len());
        for input in &self.frozen_inputs {
            let mut item = input.clone();
            match &mut item {
                AnchorInput::PartParam {
                    designator,
                    param,
                    canonical_si,
                    ..
                } => {
                    if designator.trim().is_empty() || param.trim().is_empty() {
                        return Err(AnchorError::InvalidAnchor(
                            "anchor part_param designator/param must not be empty".to_owned(),
                        ));
                    }
                    *canonical_si = canonicalize_f64(*canonical_si)?;
                }
                AnchorInput::TerminalConnection {
                    designator,
                    pin_number,
                    net,
                } => {
                    if designator.trim().is_empty()
                        || pin_number.trim().is_empty()
                        || net.trim().is_empty()
                    {
                        return Err(AnchorError::InvalidAnchor(
                            "anchor terminal_connection fields must not be empty".to_owned(),
                        ));
                    }
                }
                AnchorInput::InitialCondition {
                    designator,
                    net,
                    value,
                    unit,
                } => {
                    if designator.is_none() && net.is_none() {
                        return Err(AnchorError::InvalidAnchor(
                            "anchor initial_condition requires designator or net".to_owned(),
                        ));
                    }
                    if !matches!(*unit, SiUnit::Volt | SiUnit::Ampere) {
                        return Err(AnchorError::InvalidAnchor(format!(
                            "anchor initial_condition requires V or A, got {unit}"
                        )));
                    }
                    *value = canonicalize_f64(*value)?;
                }
                AnchorInput::TemperatureC { value, unit } => {
                    if *unit != SiUnit::Celsius {
                        return Err(AnchorError::InvalidAnchor(format!(
                            "anchor temperature_c requires degC, got {unit}"
                        )));
                    }
                    *value = canonicalize_f64(*value)?;
                }
                AnchorInput::AnalysisBoundary { name, value, .. } => {
                    if name.trim().is_empty() {
                        return Err(AnchorError::InvalidAnchor(
                            "anchor analysis_boundary name must not be empty".to_owned(),
                        ));
                    }
                    *value = canonicalize_f64(*value)?;
                }
            }
            canonical_inputs.push(item);
        }

        let mut seen_points = BTreeSet::new();
        let mut canonical_points = Vec::with_capacity(self.points.len());
        for pt in &self.points {
            if !is_valid_id_slug(&pt.probe_id) {
                return Err(AnchorError::InvalidAnchor(format!(
                    "invalid anchor point probe_id {:?}",
                    pt.probe_id
                )));
            }
            let axis_point = canonicalize_f64(pt.axis_point)?;
            let rounding_bound = canonicalize_f64(pt.rounding_bound)?;
            if rounding_bound < 0.0 {
                return Err(AnchorError::InvalidAnchor(format!(
                    "anchor rounding_bound must be >= 0, got {rounding_bound}"
                )));
            }
            let expected = match &pt.expected {
                AnchorValue::Real { value, unit } => {
                    if pt.rounding_unit != *unit {
                        return Err(AnchorError::InvalidAnchor(format!(
                            "anchor rounding_unit {} does not match expected unit {}",
                            pt.rounding_unit, unit
                        )));
                    }
                    AnchorValue::Real {
                        value: canonicalize_f64(*value)?,
                        unit: *unit,
                    }
                }
                AnchorValue::Complex { re, im, unit } => {
                    if pt.rounding_unit != *unit {
                        return Err(AnchorError::InvalidAnchor(format!(
                            "anchor rounding_unit {} does not match expected unit {}",
                            pt.rounding_unit, unit
                        )));
                    }
                    AnchorValue::Complex {
                        re: canonicalize_f64(*re)?,
                        im: canonicalize_f64(*im)?,
                        unit: *unit,
                    }
                }
                AnchorValue::Error { outcome } => AnchorValue::Error {
                    outcome: outcome.clone(),
                },
            };
            if !seen_points.insert((pt.probe_id.clone(), axis_point.to_bits())) {
                return Err(AnchorError::InvalidAnchor(format!(
                    "duplicate anchor point ({}, {axis_point})",
                    pt.probe_id
                )));
            }
            canonical_points.push(AnchorPoint {
                probe_id: pt.probe_id.clone(),
                axis_point,
                axis_unit: pt.axis_unit,
                expected,
                rounding_bound,
                rounding_unit: pt.rounding_unit,
            });
        }

        let payload = AnchorSealPayload {
            schema_version: self.schema_version,
            anchor_id: &self.anchor_id,
            case_id: &self.case_id,
            provenance: &self.provenance,
            expected_case_digest: &self.expected_case_digest,
            frozen_inputs: &canonical_inputs,
            points: &canonical_points,
        };
        Ok(sha256_canonical_json("omnia-accuracy:anchor:v1", &payload)?)
    }

    /// Computes and stores `sealed_digest`.
    pub fn seal(&mut self) -> Result<(), AnchorError> {
        self.sealed_digest = self.compute_seal()?;
        Ok(())
    }

    /// Recomputes and verifies `sealed_digest`, rejecting any alteration (`EAD2` §3).
    pub fn verify_seal(&self) -> Result<(), AnchorError> {
        let computed = self.compute_seal()?;
        if computed != self.sealed_digest {
            return Err(AnchorError::TamperedSeal {
                anchor_id: self.anchor_id.clone(),
                expected: self.sealed_digest.clone(),
                actual: computed,
            });
        }
        Ok(())
    }
}

/// Verifies both the anchor's seal and every frozen input / probe contract against `case`.
pub fn verify_case_against_anchor(
    case: &AccuracyCase,
    anchor: &ReviewedAnchor,
) -> Result<(), AnchorError> {
    case.validate()?;
    anchor.verify_seal()?;
    if case.id != anchor.case_id {
        return Err(AnchorError::CaseIdMismatch {
            anchor_case: anchor.case_id.clone(),
            actual_case: case.id.clone(),
        });
    }
    let case_digest = case.canonical_digest()?;
    if let Some(expected_digest) = &anchor.expected_case_digest
        && &case_digest != expected_digest
    {
        return Err(AnchorError::CaseDigestMismatch {
            expected: expected_digest.clone(),
            actual: case_digest,
        });
    }

    for input in &anchor.frozen_inputs {
        match input {
            AnchorInput::PartParam {
                designator,
                param,
                canonical_si,
                unit,
            } => {
                let Some(part) = case
                    .parts
                    .iter()
                    .find(|p| p.designator.eq_ignore_ascii_case(designator))
                else {
                    return Err(AnchorError::InputMismatch {
                        detail: format!("missing part {designator:?}"),
                    });
                };
                let Some(case_param) = part.params.iter().find(|p| p.name == *param) else {
                    return Err(AnchorError::InputMismatch {
                        detail: format!("part {designator} missing parameter {param:?}"),
                    });
                };
                match &case_param.spec {
                    ParamSpec::Real {
                        canonical_si: got,
                        unit: got_unit,
                        ..
                    } => {
                        if got_unit != unit {
                            return Err(AnchorError::InputMismatch {
                                detail: format!(
                                    "part {designator}.{param} unit mismatch: anchor {unit}, case {got_unit}"
                                ),
                            });
                        }
                        if *got != *canonical_si {
                            return Err(AnchorError::InputMismatch {
                                detail: format!(
                                    "part {designator}.{param} value mismatch: anchor {canonical_si} {unit}, case {got} {got_unit}"
                                ),
                            });
                        }
                    }
                    other => {
                        return Err(AnchorError::InputMismatch {
                            detail: format!(
                                "part {designator}.{param} expected real SI param, found {other:?}"
                            ),
                        });
                    }
                }
            }
            AnchorInput::TerminalConnection {
                designator,
                pin_number,
                net,
            } => {
                let Some(part) = case
                    .parts
                    .iter()
                    .find(|p| p.designator.eq_ignore_ascii_case(designator))
                else {
                    return Err(AnchorError::InputMismatch {
                        detail: format!("missing part {designator:?}"),
                    });
                };
                let Some(term) = part.terminals.iter().find(|t| t.pin_number == *pin_number) else {
                    return Err(AnchorError::InputMismatch {
                        detail: format!("part {designator} missing pin {pin_number:?}"),
                    });
                };
                if !term.net.eq_ignore_ascii_case(net) {
                    return Err(AnchorError::InputMismatch {
                        detail: format!(
                            "part {designator} pin {pin_number} net mismatch: anchor {net:?}, case {:?}",
                            term.net
                        ),
                    });
                }
            }
            AnchorInput::InitialCondition {
                designator,
                net,
                value,
                unit,
            } => {
                let matched = case.initial_conditions.iter().any(|ic| match ic {
                    InitialCondition::DeviceVoltage {
                        designator: d,
                        value: v,
                        unit: u,
                        ..
                    }
                    | InitialCondition::DeviceCurrent {
                        designator: d,
                        value: v,
                        unit: u,
                        ..
                    } => {
                        designator
                            .as_deref()
                            .is_some_and(|exp| exp.eq_ignore_ascii_case(d))
                            && net.is_none()
                            && u == unit
                            && *v == *value
                    }
                    InitialCondition::NodeVoltage {
                        net: n,
                        value: v,
                        unit: u,
                    } => {
                        designator.is_none()
                            && net
                                .as_deref()
                                .is_some_and(|exp| exp.eq_ignore_ascii_case(n))
                            && u == unit
                            && *v == *value
                    }
                });
                if !matched {
                    return Err(AnchorError::InputMismatch {
                        detail: format!(
                            "initial condition (designator={designator:?}, net={net:?}, {value} {unit}) not found verbatim in case"
                        ),
                    });
                }
            }
            AnchorInput::TemperatureC { value, .. } => {
                if case.temperature_c != *value {
                    return Err(AnchorError::InputMismatch {
                        detail: format!(
                            "temperature_c mismatch: anchor {value} degC, case {} degC",
                            case.temperature_c
                        ),
                    });
                }
            }
            AnchorInput::AnalysisBoundary { name, value, unit } => {
                let matched = match (&case.analysis, name.as_str()) {
                    (
                        CaseAnalysis::Tran {
                            start_s, unit: u, ..
                        },
                        "start_s",
                    ) => u == unit && *start_s == *value,
                    (
                        CaseAnalysis::Tran {
                            stop_s, unit: u, ..
                        },
                        "stop_s",
                    ) => u == unit && *stop_s == *value,
                    (
                        CaseAnalysis::Tran {
                            step_s, unit: u, ..
                        },
                        "step_s",
                    ) => u == unit && *step_s == *value,
                    (CaseAnalysis::Tran { uic, .. }, "uic") => {
                        *unit == SiUnit::Dimensionless
                            && ((*uic && *value == 1.0) || (!*uic && *value == 0.0))
                    }
                    (CaseAnalysis::Dc { start, unit: u, .. }, "start") => {
                        u == unit && *start == *value
                    }
                    (CaseAnalysis::Dc { stop, unit: u, .. }, "stop") => {
                        u == unit && *stop == *value
                    }
                    (
                        CaseAnalysis::Ac {
                            f_start_hz,
                            unit: u,
                            ..
                        },
                        "f_start_hz",
                    ) => u == unit && *f_start_hz == *value,
                    (
                        CaseAnalysis::Ac {
                            f_stop_hz, unit: u, ..
                        },
                        "f_stop_hz",
                    ) => u == unit && *f_stop_hz == *value,
                    _ => false,
                };
                if !matched {
                    return Err(AnchorError::InputMismatch {
                        detail: format!(
                            "analysis boundary {name:?} = {value} {unit} does not match case analysis"
                        ),
                    });
                }
            }
        }
    }

    for pt in &anchor.points {
        let Some(probe) = case.probes.iter().find(|p| p.id == pt.probe_id) else {
            return Err(AnchorError::InputMismatch {
                detail: format!("anchor point references unknown probe {:?}", pt.probe_id),
            });
        };
        match &pt.expected {
            AnchorValue::Real { unit, .. } | AnchorValue::Complex { unit, .. } => {
                if probe.unit != *unit {
                    return Err(AnchorError::InputMismatch {
                        detail: format!(
                            "anchor probe {:?} unit mismatch: anchor {unit}, case {}",
                            pt.probe_id, probe.unit
                        ),
                    });
                }
            }
            AnchorValue::Error { outcome } => {
                if &case.expected_outcome != outcome {
                    return Err(AnchorError::InputMismatch {
                        detail: format!(
                            "anchor expected outcome {outcome:?} != case {:?}",
                            case.expected_outcome
                        ),
                    });
                }
            }
        }
        let axis_ok = match &case.analysis {
            CaseAnalysis::Op => pt.axis_unit == SiUnit::Dimensionless,
            CaseAnalysis::Dc { unit, .. } => pt.axis_unit == *unit,
            CaseAnalysis::Ac { .. } => pt.axis_unit == SiUnit::Hertz,
            CaseAnalysis::Tran { .. } => pt.axis_unit == SiUnit::Second,
        };
        if !axis_ok {
            return Err(AnchorError::InputMismatch {
                detail: format!(
                    "anchor probe {:?} axis unit {} incompatible with case analysis",
                    pt.probe_id, pt.axis_unit
                ),
            });
        }
    }
    Ok(())
}

/// Checks a generated reference [`TraceSet`] against a sealed [`ReviewedAnchor`] before any
/// solver run (`EAD2` §3).
pub fn verify_reference_against_anchor(
    traces: &TraceSet,
    ref_precisions: &[PrecisionBound],
    anchor: &ReviewedAnchor,
) -> Result<(), AnchorError> {
    anchor.verify_seal()?;
    let mut precision_by_unit = BTreeMap::new();
    for bound in ref_precisions {
        bound
            .validate()
            .map_err(|err| AnchorError::InvalidAnchor(err.to_string()))?;
        if precision_by_unit.insert(bound.unit, bound).is_some() {
            return Err(AnchorError::InvalidAnchor(format!(
                "duplicate reference precision bound for unit {}",
                bound.unit
            )));
        }
    }

    for pt in &anchor.points {
        if matches!(pt.expected, AnchorValue::Error { .. }) {
            continue;
        }
        let Some(trace) = traces.get(&pt.probe_id) else {
            return Err(AnchorError::ReferenceMismatch {
                probe_id: pt.probe_id.clone(),
                axis_point: pt.axis_point,
                detail: "probe trace missing from reference set".to_owned(),
            });
        };
        let axis_eps = 1e-12 * pt.axis_point.abs().max(1.0);
        match (&pt.expected, trace) {
            (AnchorValue::Real { value, unit }, AccuracyTrace::Real(real_trace)) => {
                if real_trace.unit != *unit {
                    return Err(AnchorError::ReferenceMismatch {
                        probe_id: pt.probe_id.clone(),
                        axis_point: pt.axis_point,
                        detail: format!("unit mismatch: anchor {unit}, trace {}", real_trace.unit),
                    });
                }
                let Some(ref_precision) = precision_by_unit.get(unit) else {
                    return Err(AnchorError::ReferenceMismatch {
                        probe_id: pt.probe_id.clone(),
                        axis_point: pt.axis_point,
                        detail: format!("missing reference precision bound for anchor unit {unit}"),
                    });
                };
                let Some(sample) = real_trace
                    .samples
                    .iter()
                    .find(|s| (s.axis - pt.axis_point).abs() <= axis_eps)
                else {
                    return Err(AnchorError::ReferenceMismatch {
                        probe_id: pt.probe_id.clone(),
                        axis_point: pt.axis_point,
                        detail: "axis point not present in reference trace".to_owned(),
                    });
                };
                if !sample.value.is_finite() {
                    return Err(AnchorError::ReferenceMismatch {
                        probe_id: pt.probe_id.clone(),
                        axis_point: pt.axis_point,
                        detail: format!("non-finite reference value {}", sample.value),
                    });
                }
                let diff = (sample.value - *value).abs();
                let limit = pt.rounding_bound + ref_precision.max_error_at(*value);
                let ok = if limit == 0.0 {
                    sample.value == *value
                } else {
                    diff <= limit
                };
                if !ok {
                    return Err(AnchorError::ReferenceMismatch {
                        probe_id: pt.probe_id.clone(),
                        axis_point: pt.axis_point,
                        detail: format!(
                            "reference value {} differs from anchor {} by {diff} (limit {limit})",
                            sample.value, value
                        ),
                    });
                }
            }
            (AnchorValue::Complex { re, im, unit }, AccuracyTrace::ComplexAc(ac_trace)) => {
                if ac_trace.unit != *unit {
                    return Err(AnchorError::ReferenceMismatch {
                        probe_id: pt.probe_id.clone(),
                        axis_point: pt.axis_point,
                        detail: format!("unit mismatch: anchor {unit}, trace {}", ac_trace.unit),
                    });
                }
                let Some(ref_precision) = precision_by_unit.get(unit) else {
                    return Err(AnchorError::ReferenceMismatch {
                        probe_id: pt.probe_id.clone(),
                        axis_point: pt.axis_point,
                        detail: format!("missing reference precision bound for anchor unit {unit}"),
                    });
                };
                let Some(sample) = ac_trace
                    .points
                    .iter()
                    .find(|p| (p.hz - pt.axis_point).abs() <= axis_eps)
                else {
                    return Err(AnchorError::ReferenceMismatch {
                        probe_id: pt.probe_id.clone(),
                        axis_point: pt.axis_point,
                        detail: "frequency point not present in AC reference trace".to_owned(),
                    });
                };
                let expected_c = Complex64::new(*re, *im);
                let actual_c = sample.as_complex64();
                let diff = (actual_c - expected_c).norm();
                let limit = pt.rounding_bound + ref_precision.max_error_at(expected_c.norm());
                let ok = if limit == 0.0 {
                    actual_c == expected_c
                } else {
                    diff <= limit
                };
                if !ok {
                    return Err(AnchorError::ReferenceMismatch {
                        probe_id: pt.probe_id.clone(),
                        axis_point: pt.axis_point,
                        detail: format!(
                            "complex reference {actual_c} differs from anchor {expected_c} by {diff} (limit {limit})"
                        ),
                    });
                }
            }
            (AnchorValue::Error { .. }, _) => unreachable!("handled above"),
            (expected, got) => {
                return Err(AnchorError::ReferenceMismatch {
                    probe_id: pt.probe_id.clone(),
                    axis_point: pt.axis_point,
                    detail: format!(
                        "trace kind mismatch between anchor {expected:?} and trace {got:?}"
                    ),
                });
            }
        }
    }
    Ok(())
}

/// Digest snapshot freezing case, anchor, reference, and budgets before mutation injection (`EAD4`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrozenCaseBundle {
    pub case_digest: ContentDigest,
    pub anchor_digest: ContentDigest,
    pub reference_digest: ContentDigest,
    pub budget_digests: BTreeMap<String, ContentDigest>,
}

impl FrozenCaseBundle {
    pub fn freeze(
        case: &AccuracyCase,
        anchor: &ReviewedAnchor,
        reference: &TraceSet,
        budgets: &BudgetRegistry,
    ) -> Result<Self, AnchorError> {
        let case_digest = case.canonical_digest()?;
        anchor.verify_seal()?;
        let reference_digest = reference.canonical_digest()?;
        Ok(Self {
            case_digest,
            anchor_digest: anchor.sealed_digest.clone(),
            reference_digest,
            budget_digests: budgets.file_digests.clone(),
        })
    }

    pub fn verify_unchanged(
        &self,
        case: &AccuracyCase,
        anchor: &ReviewedAnchor,
        reference: &TraceSet,
        budgets: &BudgetRegistry,
    ) -> Result<(), AnchorError> {
        let actual_case = case.canonical_digest()?;
        if actual_case != self.case_digest {
            return Err(AnchorError::BundleMutated {
                field: "case_digest",
                expected: self.case_digest.to_string(),
                actual: actual_case.to_string(),
            });
        }
        anchor.verify_seal()?;
        if anchor.sealed_digest != self.anchor_digest {
            return Err(AnchorError::BundleMutated {
                field: "anchor_digest",
                expected: self.anchor_digest.to_string(),
                actual: anchor.sealed_digest.to_string(),
            });
        }
        let actual_ref = reference.canonical_digest()?;
        if actual_ref != self.reference_digest {
            return Err(AnchorError::BundleMutated {
                field: "reference_digest",
                expected: self.reference_digest.to_string(),
                actual: actual_ref.to_string(),
            });
        }
        if budgets.file_digests != self.budget_digests {
            return Err(AnchorError::BundleMutated {
                field: "budget_digests",
                expected: format!("{:?}", self.budget_digests),
                actual: format!("{:?}", budgets.file_digests),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::accuracy::{
        AxisKind, EvidenceTier, RealSample, RealTrace, ReferenceOrigin, sha256_domain_bytes,
    };

    fn root_budgets() -> BudgetRegistry {
        let path = crate::workspace_root().join("tests/sim/fixtures/accuracy/budgets.toml");
        BudgetRegistry::from_file(&path).expect("budgets.toml loads")
    }

    fn eatc1_case_and_anchor() -> (AccuracyCase, ReviewedAnchor, TraceSet) {
        let case = AccuracyCase {
            schema_version: CASE_SCHEMA_VERSION,
            id: "eatc1-divider".to_owned(),
            family: CaseFamily::Eatc1,
            title: "6 V divider 1k/2k".to_owned(),
            source_derivation: "Exact rational nodal analysis: Vmid = 6 * 2/(1+2) = 4 V".to_owned(),
            temperature_c: 27.0,
            profiles: vec![SolverProfile::Differential, SolverProfile::Interactive],
            applicable_claims: [
                ClaimKind::CircuitIdentity,
                ClaimKind::NumericalAccuracy,
                ClaimKind::Parity,
            ]
            .into_iter()
            .collect(),
            budget_bindings: vec![
                BudgetBinding {
                    method: AnalysisMethod::Op,
                    profile: SolverProfile::Differential,
                    budget_id: "eatc1.op.voltage.differential".to_owned(),
                },
                BudgetBinding {
                    method: AnalysisMethod::Op,
                    profile: SolverProfile::Interactive,
                    budget_id: "eatc1.op.voltage.interactive".to_owned(),
                },
            ],
            nets: vec![
                NetDecl {
                    id: "gnd".to_owned(),
                    is_ground: true,
                },
                NetDecl {
                    id: "vin".to_owned(),
                    is_ground: false,
                },
                NetDecl {
                    id: "vmid".to_owned(),
                    is_ground: false,
                },
            ],
            parts: vec![
                CasePart {
                    designator: "V1".to_owned(),
                    catalog_key: "omnia:vsource-dc".to_owned(),
                    model_revision: None,
                    terminals: vec![
                        TerminalConnection {
                            pin_number: "1".to_owned(),
                            pin_name: "+".to_owned(),
                            net: "vin".to_owned(),
                        },
                        TerminalConnection {
                            pin_number: "2".to_owned(),
                            pin_name: "-".to_owned(),
                            net: "gnd".to_owned(),
                        },
                    ],
                    intentionally_unconnected_pins: Vec::new(),
                    params: vec![CaseParam {
                        name: "dc".to_owned(),
                        spec: ParamSpec::Real {
                            canonical_si: 6.0,
                            unit: SiUnit::Volt,
                            raw_spelling: "6".to_owned(),
                        },
                    }],
                },
                CasePart {
                    designator: "R1".to_owned(),
                    catalog_key: "omnia:resistor".to_owned(),
                    model_revision: None,
                    terminals: vec![
                        TerminalConnection {
                            pin_number: "1".to_owned(),
                            pin_name: "a".to_owned(),
                            net: "vin".to_owned(),
                        },
                        TerminalConnection {
                            pin_number: "2".to_owned(),
                            pin_name: "b".to_owned(),
                            net: "vmid".to_owned(),
                        },
                    ],
                    intentionally_unconnected_pins: Vec::new(),
                    params: vec![CaseParam {
                        name: "resistance".to_owned(),
                        spec: ParamSpec::Real {
                            canonical_si: 1000.0,
                            unit: SiUnit::Ohm,
                            raw_spelling: "1k".to_owned(),
                        },
                    }],
                },
                CasePart {
                    designator: "R2".to_owned(),
                    catalog_key: "omnia:resistor".to_owned(),
                    model_revision: None,
                    terminals: vec![
                        TerminalConnection {
                            pin_number: "1".to_owned(),
                            pin_name: "a".to_owned(),
                            net: "vmid".to_owned(),
                        },
                        TerminalConnection {
                            pin_number: "2".to_owned(),
                            pin_name: "b".to_owned(),
                            net: "gnd".to_owned(),
                        },
                    ],
                    intentionally_unconnected_pins: Vec::new(),
                    params: vec![CaseParam {
                        name: "resistance".to_owned(),
                        spec: ParamSpec::Real {
                            canonical_si: 2000.0,
                            unit: SiUnit::Ohm,
                            raw_spelling: "2k".to_owned(),
                        },
                    }],
                },
            ],
            initial_conditions: Vec::new(),
            analysis: CaseAnalysis::Op,
            probes: vec![
                CaseProbe {
                    id: "vmid_v".to_owned(),
                    unit: SiUnit::Volt,
                    target: PhysicalProbeTarget::NetPairVoltage {
                        pos_net: "vmid".to_owned(),
                        neg_net: "gnd".to_owned(),
                    },
                    requires_aux_zero_volt_sensor: false,
                },
                CaseProbe {
                    id: "i_load".to_owned(),
                    unit: SiUnit::Ampere,
                    target: PhysicalProbeTarget::TerminalCurrent {
                        part: "R2".to_owned(),
                        pin: "1".to_owned(),
                        direction: CurrentDirection::IntoPin,
                    },
                    requires_aux_zero_volt_sensor: true,
                },
                CaseProbe {
                    id: "i_v1_pos".to_owned(),
                    unit: SiUnit::Ampere,
                    target: PhysicalProbeTarget::TerminalCurrent {
                        part: "V1".to_owned(),
                        pin: "1".to_owned(),
                        direction: CurrentDirection::IntoPin,
                    },
                    requires_aux_zero_volt_sensor: false,
                },
                CaseProbe {
                    id: "p_v1".to_owned(),
                    unit: SiUnit::Watt,
                    target: PhysicalProbeTarget::DevicePower {
                        part: "V1".to_owned(),
                    },
                    requires_aux_zero_volt_sensor: false,
                },
            ],
            expected_outcome: ExpectedOutcome::Converged,
        };
        let digest = case.canonical_digest().expect("eatc1 digest");
        let mut anchor = ReviewedAnchor {
            schema_version: CASE_SCHEMA_VERSION,
            anchor_id: "eatc1-divider-anchor".to_owned(),
            case_id: case.id.clone(),
            provenance: ReferenceProvenance {
                tier: EvidenceTier::A,
                origin: ReferenceOrigin::HandCalculation,
                derivation: "6 V * 2k / (1k + 2k) = 4 V exact".to_owned(),
                citation: None,
                source_digest: None,
                model_revision: None,
                precision: PrecisionBound {
                    unit: SiUnit::Volt,
                    abs_bound: 0.0,
                    rel_bound: 0.0,
                    justification: "exact rational result".to_owned(),
                },
                independent_of_production: true,
            },
            expected_case_digest: Some(digest),
            frozen_inputs: vec![
                AnchorInput::PartParam {
                    designator: "V1".to_owned(),
                    param: "dc".to_owned(),
                    canonical_si: 6.0,
                    unit: SiUnit::Volt,
                },
                AnchorInput::PartParam {
                    designator: "R1".to_owned(),
                    param: "resistance".to_owned(),
                    canonical_si: 1000.0,
                    unit: SiUnit::Ohm,
                },
                AnchorInput::PartParam {
                    designator: "R2".to_owned(),
                    param: "resistance".to_owned(),
                    canonical_si: 2000.0,
                    unit: SiUnit::Ohm,
                },
                AnchorInput::TemperatureC {
                    value: 27.0,
                    unit: SiUnit::Celsius,
                },
            ],
            points: vec![
                AnchorPoint {
                    probe_id: "vmid_v".to_owned(),
                    axis_point: 0.0,
                    axis_unit: SiUnit::Dimensionless,
                    expected: AnchorValue::Real {
                        value: 4.0,
                        unit: SiUnit::Volt,
                    },
                    rounding_bound: 0.0,
                    rounding_unit: SiUnit::Volt,
                },
                AnchorPoint {
                    probe_id: "i_load".to_owned(),
                    axis_point: 0.0,
                    axis_unit: SiUnit::Dimensionless,
                    expected: AnchorValue::Real {
                        value: 2e-3,
                        unit: SiUnit::Ampere,
                    },
                    rounding_bound: 0.0,
                    rounding_unit: SiUnit::Ampere,
                },
                AnchorPoint {
                    probe_id: "i_v1_pos".to_owned(),
                    axis_point: 0.0,
                    axis_unit: SiUnit::Dimensionless,
                    expected: AnchorValue::Real {
                        value: -2e-3,
                        unit: SiUnit::Ampere,
                    },
                    rounding_bound: 0.0,
                    rounding_unit: SiUnit::Ampere,
                },
                AnchorPoint {
                    probe_id: "p_v1".to_owned(),
                    axis_point: 0.0,
                    axis_unit: SiUnit::Dimensionless,
                    expected: AnchorValue::Real {
                        value: -12e-3,
                        unit: SiUnit::Watt,
                    },
                    rounding_bound: 0.0,
                    rounding_unit: SiUnit::Watt,
                },
            ],
            sealed_digest: sha256_domain_bytes("placeholder", b"0"),
        };
        anchor.seal().expect("seal eatc1 anchor");

        let mut traces = TraceSet::new();
        for (signal_id, unit, value) in [
            ("vmid_v", SiUnit::Volt, 4.0),
            ("i_load", SiUnit::Ampere, 2e-3),
            ("i_v1_pos", SiUnit::Ampere, -2e-3),
            ("p_v1", SiUnit::Watt, -12e-3),
        ] {
            traces
                .insert(AccuracyTrace::Real(RealTrace {
                    signal_id: signal_id.to_owned(),
                    unit,
                    axis: AxisKind::OperatingPoint,
                    samples: vec![RealSample { axis: 0.0, value }],
                }))
                .unwrap();
        }
        (case, anchor, traces)
    }

    fn eatc2_case_and_anchor() -> (AccuracyCase, ReviewedAnchor, TraceSet) {
        let case = AccuracyCase {
            schema_version: CASE_SCHEMA_VERSION,
            id: "eatc2-rc-step".to_owned(),
            family: CaseFamily::Eatc2,
            title: "5 V RC step 1k/1uF UIC".to_owned(),
            source_derivation: "5*(1 - exp(-t/1ms)), IC=0 V, UIC=true".to_owned(),
            temperature_c: 27.0,
            profiles: vec![SolverProfile::Differential, SolverProfile::Interactive],
            applicable_claims: [
                ClaimKind::CircuitIdentity,
                ClaimKind::NumericalAccuracy,
                ClaimKind::Parity,
            ]
            .into_iter()
            .collect(),
            budget_bindings: vec![
                BudgetBinding {
                    method: AnalysisMethod::Tran,
                    profile: SolverProfile::Differential,
                    budget_id: "eatc2.tran.voltage.differential".to_owned(),
                },
                BudgetBinding {
                    method: AnalysisMethod::Tran,
                    profile: SolverProfile::Interactive,
                    budget_id: "eatc2.tran.voltage.interactive".to_owned(),
                },
            ],
            nets: vec![
                NetDecl {
                    id: "gnd".to_owned(),
                    is_ground: true,
                },
                NetDecl {
                    id: "vin".to_owned(),
                    is_ground: false,
                },
                NetDecl {
                    id: "vcap".to_owned(),
                    is_ground: false,
                },
            ],
            parts: vec![
                CasePart {
                    designator: "V1".to_owned(),
                    catalog_key: "omnia:vsource-dc".to_owned(),
                    model_revision: None,
                    terminals: vec![
                        TerminalConnection {
                            pin_number: "1".to_owned(),
                            pin_name: "+".to_owned(),
                            net: "vin".to_owned(),
                        },
                        TerminalConnection {
                            pin_number: "2".to_owned(),
                            pin_name: "-".to_owned(),
                            net: "gnd".to_owned(),
                        },
                    ],
                    intentionally_unconnected_pins: Vec::new(),
                    params: vec![CaseParam {
                        name: "dc".to_owned(),
                        spec: ParamSpec::Real {
                            canonical_si: 5.0,
                            unit: SiUnit::Volt,
                            raw_spelling: "5".to_owned(),
                        },
                    }],
                },
                CasePart {
                    designator: "R1".to_owned(),
                    catalog_key: "omnia:resistor".to_owned(),
                    model_revision: None,
                    terminals: vec![
                        TerminalConnection {
                            pin_number: "1".to_owned(),
                            pin_name: "a".to_owned(),
                            net: "vin".to_owned(),
                        },
                        TerminalConnection {
                            pin_number: "2".to_owned(),
                            pin_name: "b".to_owned(),
                            net: "vcap".to_owned(),
                        },
                    ],
                    intentionally_unconnected_pins: Vec::new(),
                    params: vec![CaseParam {
                        name: "resistance".to_owned(),
                        spec: ParamSpec::Real {
                            canonical_si: 1000.0,
                            unit: SiUnit::Ohm,
                            raw_spelling: "1k".to_owned(),
                        },
                    }],
                },
                CasePart {
                    designator: "C1".to_owned(),
                    catalog_key: "omnia:capacitor".to_owned(),
                    model_revision: None,
                    terminals: vec![
                        TerminalConnection {
                            pin_number: "1".to_owned(),
                            pin_name: "a".to_owned(),
                            net: "vcap".to_owned(),
                        },
                        TerminalConnection {
                            pin_number: "2".to_owned(),
                            pin_name: "b".to_owned(),
                            net: "gnd".to_owned(),
                        },
                    ],
                    intentionally_unconnected_pins: Vec::new(),
                    params: vec![
                        CaseParam {
                            name: "capacitance".to_owned(),
                            spec: ParamSpec::Real {
                                canonical_si: 1e-6,
                                unit: SiUnit::Farad,
                                raw_spelling: "1u".to_owned(),
                            },
                        },
                        CaseParam {
                            name: "ic".to_owned(),
                            spec: ParamSpec::Real {
                                canonical_si: 0.0,
                                unit: SiUnit::Volt,
                                raw_spelling: "0".to_owned(),
                            },
                        },
                    ],
                },
            ],
            initial_conditions: vec![InitialCondition::DeviceVoltage {
                designator: "C1".to_owned(),
                positive_pin: "1".to_owned(),
                negative_pin: "2".to_owned(),
                value: 0.0,
                unit: SiUnit::Volt,
            }],
            analysis: CaseAnalysis::Tran {
                step_s: 1e-5,
                stop_s: 5e-3,
                start_s: 0.0,
                max_step_s: Some(1e-5),
                uic: true,
                unit: SiUnit::Second,
                event_windows: Vec::new(),
            },
            probes: vec![CaseProbe {
                id: "vcap_v".to_owned(),
                unit: SiUnit::Volt,
                target: PhysicalProbeTarget::TerminalPairVoltage {
                    pos_part: "C1".to_owned(),
                    pos_pin: "1".to_owned(),
                    neg_part: "C1".to_owned(),
                    neg_pin: "2".to_owned(),
                },
                requires_aux_zero_volt_sensor: false,
            }],
            expected_outcome: ExpectedOutcome::Converged,
        };
        let digest = case.canonical_digest().expect("eatc2 digest");
        let mut anchor = ReviewedAnchor {
            schema_version: CASE_SCHEMA_VERSION,
            anchor_id: "eatc2-rc-1ms-anchor".to_owned(),
            case_id: case.id.clone(),
            provenance: ReferenceProvenance {
                tier: EvidenceTier::A,
                origin: ReferenceOrigin::AnalyticClosedForm,
                derivation: "v(1 ms) = 5*(1 - e^-1) = 3.160602794 V".to_owned(),
                citation: None,
                source_digest: None,
                model_revision: None,
                precision: PrecisionBound {
                    unit: SiUnit::Volt,
                    abs_bound: 5e-10,
                    rel_bound: 0.0,
                    justification: "0.5 nV anchor rounding bound".to_owned(),
                },
                independent_of_production: true,
            },
            expected_case_digest: Some(digest),
            frozen_inputs: vec![
                AnchorInput::PartParam {
                    designator: "C1".to_owned(),
                    param: "capacitance".to_owned(),
                    canonical_si: 1e-6,
                    unit: SiUnit::Farad,
                },
                AnchorInput::InitialCondition {
                    designator: Some("C1".to_owned()),
                    net: None,
                    value: 0.0,
                    unit: SiUnit::Volt,
                },
                AnchorInput::AnalysisBoundary {
                    name: "uic".to_owned(),
                    value: 1.0,
                    unit: SiUnit::Dimensionless,
                },
            ],
            points: vec![AnchorPoint {
                probe_id: "vcap_v".to_owned(),
                axis_point: 1e-3,
                axis_unit: SiUnit::Second,
                expected: AnchorValue::Real {
                    value: 3.160_602_794,
                    unit: SiUnit::Volt,
                },
                rounding_bound: 5e-10,
                rounding_unit: SiUnit::Volt,
            }],
            sealed_digest: sha256_domain_bytes("placeholder", b"0"),
        };
        anchor.seal().expect("seal eatc2 anchor");

        let mut traces = TraceSet::new();
        traces
            .insert(AccuracyTrace::Real(RealTrace {
                signal_id: "vcap_v".to_owned(),
                unit: SiUnit::Volt,
                axis: AxisKind::Time {
                    unit: SiUnit::Second,
                },
                samples: vec![
                    RealSample {
                        axis: 0.0,
                        value: 0.0,
                    },
                    RealSample {
                        axis: 1e-3,
                        value: 5.0 * (1.0 - (-1.0f64).exp()),
                    },
                    RealSample {
                        axis: 5e-3,
                        value: 5.0 * (1.0 - (-5.0f64).exp()),
                    },
                ],
            }))
            .unwrap();
        (case, anchor, traces)
    }

    #[test]
    fn curated_eatc1_and_eatc2_pass_catalog_budgets_and_anchor_checks() {
        let catalog = Catalog::builtin();
        let budgets = root_budgets();

        let (eatc1_case, eatc1_anchor, eatc1_traces) = eatc1_case_and_anchor();
        let eatc1_precisions = [
            eatc1_anchor.provenance.precision.clone(),
            PrecisionBound {
                unit: SiUnit::Ampere,
                abs_bound: 0.0,
                rel_bound: 0.0,
                justification: "exact rational current".to_owned(),
            },
            PrecisionBound {
                unit: SiUnit::Watt,
                abs_bound: 0.0,
                rel_bound: 0.0,
                justification: "exact rational power".to_owned(),
            },
        ];
        eatc1_case
            .validate_against_catalog(&catalog)
            .expect("eatc1 catalog validation passes");
        eatc1_case
            .validate_with_budgets(&budgets)
            .expect("eatc1 budget validation passes");
        eatc1_anchor.verify_seal().expect("eatc1 seal passes");
        verify_case_against_anchor(&eatc1_case, &eatc1_anchor).expect("eatc1 case matches anchor");
        verify_reference_against_anchor(&eatc1_traces, &eatc1_precisions, &eatc1_anchor)
            .expect("eatc1 reference matches anchor");

        let (eatc2_case, eatc2_anchor, eatc2_traces) = eatc2_case_and_anchor();
        eatc2_case
            .validate_against_catalog(&catalog)
            .expect("eatc2 catalog validation passes");
        eatc2_case
            .validate_with_budgets(&budgets)
            .expect("eatc2 budget validation passes");
        eatc2_anchor.verify_seal().expect("eatc2 seal passes");
        verify_case_against_anchor(&eatc2_case, &eatc2_anchor).expect("eatc2 case matches anchor");
        verify_reference_against_anchor(
            &eatc2_traces,
            std::slice::from_ref(&eatc2_anchor.provenance.precision),
            &eatc2_anchor,
        )
        .expect("eatc2 reference matches anchor");

        // Expected-error anchors verify without requiring traces.
        let mut err_anchor = eatc1_anchor;
        err_anchor.anchor_id = "eatc6-expected-error".to_owned();
        err_anchor.points = vec![AnchorPoint {
            probe_id: "vmid_v".to_owned(),
            axis_point: 0.0,
            axis_unit: SiUnit::Dimensionless,
            expected: AnchorValue::Error {
                outcome: ExpectedOutcome::ExpectedSolverError {
                    error_kind: ExpectedSolverErrorKind::SingularMatrix,
                },
            },
            rounding_bound: 0.0,
            rounding_unit: SiUnit::Dimensionless,
        }];
        err_anchor.seal().unwrap();
        verify_reference_against_anchor(&TraceSet::new(), &[], &err_anchor)
            .expect("expected-error anchor should succeed with empty TraceSet");
    }

    #[test]
    fn altered_anchor_case_or_reference_is_rejected() {
        let budgets = root_budgets();
        let (case, anchor, traces) = eatc2_case_and_anchor();
        let frozen = FrozenCaseBundle::freeze(&case, &anchor, &traces, &budgets).expect("freeze");
        frozen
            .verify_unchanged(&case, &anchor, &traces, &budgets)
            .expect("unchanged bundle passes");

        // Tampering with an anchor input breaks the seal.
        let mut tampered_input = anchor.clone();
        if let AnchorInput::PartParam { canonical_si, .. } = &mut tampered_input.frozen_inputs[0] {
            *canonical_si = 1e-3;
        }
        assert!(matches!(
            tampered_input.verify_seal(),
            Err(AnchorError::TamperedSeal { .. })
        ));

        // Tampering with an anchor result breaks the seal.
        let mut tampered_result = anchor.clone();
        if let AnchorValue::Real { value, .. } = &mut tampered_result.points[0].expected {
            *value = -3.160_602_794;
        }
        assert!(matches!(
            tampered_result.verify_seal(),
            Err(AnchorError::TamperedSeal { .. })
        ));

        // Mutating the case from 1 uF to 1 mF fails anchor and frozen-bundle checks.
        let mut mutated_case = case.clone();
        mutated_case.parts[2].params[0].spec = ParamSpec::Real {
            canonical_si: 1e-3,
            unit: SiUnit::Farad,
            raw_spelling: "1m".to_owned(),
        };
        assert!(matches!(
            verify_case_against_anchor(&mutated_case, &anchor),
            Err(AnchorError::CaseDigestMismatch { .. })
        ));
        assert!(matches!(
            frozen.verify_unchanged(&mutated_case, &anchor, &traces, &budgets),
            Err(AnchorError::BundleMutated {
                field: "case_digest",
                ..
            })
        ));

        // Even without expected_case_digest, frozen_inputs rejects the 1 mF mutation.
        let mut no_digest_anchor = anchor.clone();
        no_digest_anchor.expected_case_digest = None;
        no_digest_anchor.seal().unwrap();
        assert!(matches!(
            verify_case_against_anchor(&mutated_case, &no_digest_anchor),
            Err(AnchorError::InputMismatch { .. })
        ));

        // Mutating the reference trace fails anchor and frozen-bundle checks.
        let mut bad_traces = traces.clone();
        if let Some(AccuracyTrace::Real(rt)) = bad_traces.traces.get_mut("vcap_v") {
            rt.samples[1].value = 3.161;
        }
        assert!(matches!(
            verify_reference_against_anchor(
                &bad_traces,
                std::slice::from_ref(&anchor.provenance.precision),
                &anchor
            ),
            Err(AnchorError::ReferenceMismatch { .. })
        ));
        assert!(matches!(
            frozen.verify_unchanged(&case, &anchor, &bad_traces, &budgets),
            Err(AnchorError::BundleMutated {
                field: "reference_digest",
                ..
            })
        ));
    }

    #[test]
    fn case_validation_rejects_duplicates_unmapped_terminals_and_bad_models() {
        let catalog = Catalog::builtin();
        let (base, _, _) = eatc1_case_and_anchor();

        // Duplicate case IDs in a collection.
        assert!(matches!(
            validate_case_collection(&[base.clone(), base.clone()]),
            Err(CaseValidationError::DuplicateId { kind: "case", .. })
        ));

        // Case-insensitive duplicate net id.
        let mut dup_net = base.clone();
        dup_net.nets.push(NetDecl {
            id: "VIN".to_owned(),
            is_ground: false,
        });
        assert!(matches!(
            dup_net.validate(),
            Err(CaseValidationError::DuplicateId { kind: "net", .. })
        ));

        // Case-insensitive duplicate designator.
        let mut dup_part = base.clone();
        let mut r_clone = dup_part.parts[1].clone();
        r_clone.designator = "r1".to_owned();
        dup_part.parts.push(r_clone);
        assert!(matches!(
            dup_part.validate(),
            Err(CaseValidationError::DuplicateId { kind: "part", .. })
        ));

        // Duplicate profile.
        let mut dup_prof = base.clone();
        dup_prof.profiles.push(SolverProfile::Differential);
        assert!(matches!(
            dup_prof.validate(),
            Err(CaseValidationError::DuplicateProfile(_))
        ));

        // Duplicate probe id.
        let mut dup_probe = base.clone();
        let p_clone = dup_probe.probes[0].clone();
        dup_probe.probes.push(p_clone);
        assert!(matches!(
            dup_probe.validate(),
            Err(CaseValidationError::DuplicateId { kind: "probe", .. })
        ));

        // Unmapped net on terminal.
        let mut bad_net = base.clone();
        bad_net.parts[1].terminals[0].net = "floating".to_owned();
        assert!(matches!(
            bad_net.validate(),
            Err(CaseValidationError::UnmappedTerminal { .. })
        ));

        // Missing catalog pin on validate_against_catalog.
        let mut missing_pin = base.clone();
        missing_pin.parts[1].terminals.pop();
        assert!(matches!(
            missing_pin.validate_against_catalog(&catalog),
            Err(CaseValidationError::UnmappedTerminal { .. })
        ));

        // Swapped pin name against catalog.
        let mut bad_pin_name = base.clone();
        bad_pin_name.parts[1].terminals[0].pin_name = "b".to_owned();
        bad_pin_name.parts[1].terminals[1].pin_name = "a".to_owned();
        assert!(matches!(
            bad_pin_name.validate_against_catalog(&catalog),
            Err(CaseValidationError::UnmappedTerminal { .. })
        ));

        // Budget profile mismatch rejected by validate_with_budgets.
        let mut wrong_profile = base.clone();
        wrong_profile.budget_bindings[1].budget_id = "eatc1.op.voltage.differential".to_owned();
        assert!(matches!(
            wrong_profile.validate_with_budgets(&root_budgets()),
            Err(CaseValidationError::BudgetProfileMismatch { .. })
        ));

        // Semiconductor part without model_revision fails catalog validation.
        let mut diode_case = base;
        diode_case.parts.push(CasePart {
            designator: "D1".to_owned(),
            catalog_key: "omnia:diode-signal".to_owned(),
            model_revision: None,
            terminals: vec![
                TerminalConnection {
                    pin_number: "1".to_owned(),
                    pin_name: "a".to_owned(),
                    net: "vmid".to_owned(),
                },
                TerminalConnection {
                    pin_number: "2".to_owned(),
                    pin_name: "k".to_owned(),
                    net: "gnd".to_owned(),
                },
            ],
            intentionally_unconnected_pins: Vec::new(),
            params: Vec::new(),
        });
        assert!(matches!(
            diode_case.validate_against_catalog(&catalog),
            Err(CaseValidationError::MissingModelRevision { .. })
        ));
    }

    proptest! {
        #[test]
        fn case_canonical_digest_normalizes_negative_zero_and_roundtrips(r in 1.0f64..1e6f64) {
            let (mut case, _, _) = eatc1_case_and_anchor();
            case.parts[1].params[0].spec = ParamSpec::Real {
                canonical_si: r,
                unit: SiUnit::Ohm,
                raw_spelling: "R".to_owned(),
            };
            case.initial_conditions.push(InitialCondition::NodeVoltage {
                net: "vmid".to_owned(),
                value: -0.0,
                unit: SiUnit::Volt,
            });
            let d_neg = case.canonical_digest().unwrap();

            case.initial_conditions[0] = InitialCondition::NodeVoltage {
                net: "vmid".to_owned(),
                value: 0.0,
                unit: SiUnit::Volt,
            };
            let d_pos = case.canonical_digest().unwrap();
            prop_assert_eq!(d_neg.clone(), d_pos);

            let json = serde_json::to_string(&case).unwrap();
            let roundtripped: AccuracyCase = serde_json::from_str(&json).unwrap();
            prop_assert_eq!(roundtripped.canonical_digest().unwrap(), d_neg);
        }
    }
}
